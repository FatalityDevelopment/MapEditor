//! The characters of a map where they start: each actor at its start, facing as it does there, with its clip for
//! standing, its gear and its weapon.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use serde_json::Value;

use crate::{
    matrix::{Matrix, compose},
    scene::{Mesh, Scene},
    stage::{Piece, standing, standing_as},
    zipper::{
        effects,
        mission::{self, Shared},
        motion::Library,
        package::{File, Package},
        points::Point,
    },
};

/// What a character is drawn from, each from its feet.
pub type Pieces = Arc<Vec<(Piece, Arc<Mesh>, Matrix)>>;

/// Who stands at a point of the map.
#[derive(Clone)]
pub struct Figure {
    pub actor: String,
    /// The point, as its place among the scene's points.
    pub point: usize,
    /// Where it stands from the point, and the way it faces.
    pub place: Matrix,
    pub pieces: Pieces,
}

/// The characters of a map at their starts, and the kinds they were made from, to be taken again.
#[derive(Clone, Default)]
pub struct Crowd {
    pub figures: Vec<Figure>,
    kinds: HashMap<String, Option<Pieces>>,
    /// The archives the kinds were made from.
    from: Vec<Arc<[u8]>>,
}

/// A squad mate that starts farther than this from the player stands with them instead, as the game has it.
const SQUAD: f32 = 150.;
/// Where squad mates stand round the player: to the right, and forward.
const SLOTS: [(f32, f32); 6] = [
    (7., -4.),
    (-7., -4.),
    (0., -9.),
    (7., -13.),
    (-7., -13.),
    (0., -18.),
];

impl Crowd {
    /// `tables` is what `mission::tables` says.
    pub fn of(p: &Package, tables: &Value, scene: &Scene, before: Option<&Crowd>) -> Self {
        // An edit of the map itself or of its tables leaves the characters as they are.
        let own = [
            p.map_file().ok().map(|f| &f.name),
            p.aimaps().ok().map(|f| &f.name),
        ];
        let looks = |f: &&Arc<File>| f.name != mission::READER && !own.contains(&Some(&f.name));
        let from: Vec<_> = p
            .files()
            .iter()
            .filter(looks)
            .map(|f| f.data.clone())
            .collect();
        let same = |b: &&Crowd| {
            b.from.len() == from.len() && b.from.iter().zip(&from).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        let mut out = Crowd {
            kinds: before
                .filter(same)
                .map(|b| b.kinds.clone())
                .unwrap_or_default(),
            from,
            figures: Vec::new(),
        };
        let starts = starts(tables, &scene.points, is_multiplayer(p));
        if starts.iter().any(|s| !out.kinds.contains_key(&s.kind)) {
            let (shared, library) = (Shared::of(p), Library::of(p));
            let all = effects::of(p).unwrap_or_default();
            let actors = tables["actors"].as_array();
            for s in &starts {
                out.kinds.entry(s.kind.clone()).or_insert_with(|| {
                    if p.guest.is_some() {
                        // Their tables say the models themselves.
                        let mut all = actors?.iter().map(|a| &a["character"]);
                        let c = all.find(|c| c["character"] == s.kind.as_str())?;
                        return standing_as(p, &library, scene, c).map(Arc::new);
                    }
                    standing(p, &shared, &library, &all, scene, &s.kind).map(Arc::new)
                });
            }
        }
        for s in starts {
            if let Some(Some(pieces)) = out.kinds.get(&s.kind) {
                out.figures.push(Figure {
                    actor: s.actor,
                    point: s.point,
                    place: s.place,
                    pieces: pieces.clone(),
                });
            }
        }
        out
    }
}

/// Whether people play the map against each other: `mp` and a number.
fn is_multiplayer(p: &Package) -> bool {
    if let Some(g) = &p.guest {
        let place = g.place().unwrap_or_default();
        return g
            .places()
            .iter()
            .any(|m| m.id == place && m.about == "Online");
    }
    let name = p.map_file().map(|f| f.namespace.clone());
    let rest = name
        .ok()
        .and_then(|n| n.strip_prefix("mp").map(str::to_owned));
    rest.is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
}

struct Start {
    actor: String,
    kind: String,
    point: usize,
    place: Matrix,
}

/// Who stands where: each actor at the first of its starts that the map has and nobody has taken.
fn starts(tables: &Value, points: &[Point], multiplayer: bool) -> Vec<Start> {
    let empty = Vec::new();
    let actors = tables["actors"].as_array().unwrap_or(&empty);
    let mut used = HashSet::new();
    let heading = |v: &Value| {
        let text = v.as_str().and_then(|t| t.trim().parse().ok());
        v.as_f64().or(text).unwrap_or(0.) as f32
    };
    let start = |a: &Value, used: &HashSet<usize>| {
        a["starts"].as_array()?.iter().find_map(|s| {
            let name = s["point"].as_str()?;
            let at = points
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(name))?;
            (!used.contains(&at)).then(|| (at, heading(&s["value"])))
        })
    };
    let kind = |a: &Value| a["character"]["character"].as_str().map(str::to_owned);
    let is_player = |a: &Value| {
        let name = a["name"].as_str();
        name.is_some_and(|n| n.eq_ignore_ascii_case("player"))
    };
    // People who play against each other start where the game puts them.
    let player = actors
        .iter()
        .find(|a| !multiplayer && is_player(a) && kind(a).is_some())
        .and_then(|a| start(a, &used));
    let mut slots = SLOTS.iter();
    let mut out = Vec::new();
    for a in actors {
        let Some(kind) = kind(a).filter(|_| !(multiplayer && is_player(a))) else {
            continue;
        };
        let mut at = match is_player(a) {
            true => player,
            false => start(a, &used),
        };
        let mut offset = [0.; 3];
        if let Some((there, facing)) = player.filter(|_| !is_player(a) && is_mate(a)) {
            let far = |i: usize| {
                let (a, b) = (&points[i], &points[there]);
                (a.x - b.x).hypot(a.z - b.z)
            };
            if at.is_none_or(|(i, _)| far(i) > SQUAD)
                && let Some((right, forward)) = slots.next()
            {
                // North, the way a heading of nothing faces, is -Z.
                let (s, c) = (facing * std::f32::consts::FRAC_PI_4).sin_cos();
                offset = [right * c + forward * s, 0., right * s - forward * c];
                at = Some((there, facing));
            }
        }
        let Some((point, facing)) = at else { continue };
        if offset == [0.; 3] {
            used.insert(point);
        }
        out.push(Start {
            actor: a["name"].as_str().unwrap_or(&kind).to_owned(),
            kind,
            point,
            place: compose(offset, -45. * facing, 1.),
        });
    }
    out
}

/// Whether an actor is of the player's squad.
fn is_mate(a: &Value) -> bool {
    let has = |v: &Value, what: &[&str]| {
        let v = v.as_str().unwrap_or_default().to_lowercase();
        what.iter().any(|w| v.contains(w))
    };
    let c = &a["character"];
    let seal = has(&c["model"], &["seal"])
        || has(
            &c["character"],
            &["seal", "jungle_a", "jungle_b", "jungle_c", "jungle_d"],
        );
    let teams = a["teams"].as_array();
    seal && teams.is_some_and(|t| t.iter().any(|t| t.as_f64() == Some(1.)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{fixture::Folder, matrix::position_of};

    #[test]
    fn a_squad_starts_together() {
        let dir = Folder::new("crowd");
        let p = Package::open(&dir.people()).unwrap();
        let points = Scene::build(&p, None).unwrap().points;
        let (a, b) = (&points[0].name, &points[1].name);
        let actor = |name: &str, kind: &str, point: &str, facing: u32, team: u32| {
            json!({
                "name": name, "character": { "character": kind }, "teams": [team],
                "starts": [{ "point": point, "value": facing }],
            })
        };
        let t = json!({ "actors": [
            actor("Player", "seal_a", a, 2, 1), actor("mate", "seal_b", "nowhere", 0, 1),
            actor("guard", "guard", b, 0, 2), actor("late", "guard", b, 0, 2),
        ] });
        let all = starts(&t, &points, false);
        let who: Vec<_> = all.iter().map(|s| (s.actor.as_str(), s.point)).collect();
        assert_eq!(who, [("Player", 0), ("mate", 0), ("guard", 1)]);
        // They face east, so to the right is south and forward is +X.
        let at = position_of(&all[1].place);
        assert!(
            (at[0] + 4.).abs() < 1e-3 && (at[2] - 7.).abs() < 1e-3,
            "{at:?}"
        );
        let ahead = crate::matrix::apply(&all[0].place, [0., 0., -1.]);
        assert!((ahead[0] - 1.).abs() < 1e-3);
        assert_eq!(starts(&t, &points, true).len(), 1);
    }

    #[test]
    fn characters_are_made_once() {
        let dir = Folder::new("crowd-kept");
        let path = dir.people();
        dir.tables();
        let mut s = crate::session::Session::open(&path).unwrap();
        let of = |s: &crate::session::Session, before: Option<&Crowd>| {
            let scene = Scene::build(&s.package, None).unwrap();
            let tables = mission::tables(&s.package).unwrap();
            Crowd::of(&s.package, &tables, &scene, before)
        };
        let first = of(&s, None);
        let [one] = &first.figures[..] else {
            panic!("{}", first.figures.len())
        };
        assert_eq!(one.pieces.iter().filter(|p| p.0 == Piece::Body).count(), 1);
        assert!(one.pieces.iter().any(|p| p.0 == Piece::Weapon));
        let same = |a: &Crowd, b: &Crowd| Arc::ptr_eq(&a.figures[0].pieces, &b.figures[0].pieces);
        let op = json!({ "op": "movePoint", "name": "Alpha1", "position": [500, 0, 500] });
        s.edit(&op).unwrap();
        assert!(same(&of(&s, Some(&first)), &first));
        let op = json!({ "op": "renameAnimation", "name": "walk", "newName": "run" });
        s.edit(&op).unwrap();
        assert!(!same(&of(&s, Some(&first)), &first));
    }
}
