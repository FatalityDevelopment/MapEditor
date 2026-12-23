//! Fireteam Bravo 3 on the PSP, which has nothing of the other games' files. A level is a folder of `.ssg` files:
//! `NAME.ssg` has its models and `NAME_vram.ssg` most of its textures, `NAME_inst.ssg` says where the models are placed,
//! and `NAME_coll.ssg` where the sides start; `NAME_full.ssg` has the same again. Characters are in `common/characters`
//! beside the levels.

mod people;
#[cfg(any(test, feature = "fixture"))]
pub mod sample;
mod shapes;
pub mod ssg;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{f32, put},
    guest::{Guest, Listed, Place, Written, check_placement, instance_of, unknown},
    matrix::{IDENTITY, Matrix, position_of},
    ops::{placement, position, text},
    store,
    zipper::{
        character::Skeleton,
        edits::Changed,
        geo::{At, Instance, Kind},
        model::Chunk,
        package::{Model, ModelKind},
        points::{self, Point},
        texture::Texture,
    },
};

use people::People;
use ssg::{Entry, INSTANCE, MODEL, PLACE, Ssg, TEXTURE};

const GAME: &str = "SOCOM: Fireteam Bravo 3";

/// Something in a folder by its name, however it is written.
fn inside(dir: &Path, name: &str) -> Option<PathBuf> {
    let all = store::list(dir).ok()?;
    let found = all.into_iter().find(|i| i.name.eq_ignore_ascii_case(name));
    found.map(|i| dir.join(i.name))
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The levels at a path: a level's folder or a file in it, or the disc or a folder of it that has the levels.
fn levels_at(path: &Path) -> Vec<(String, PathBuf)> {
    let is_level = |dir: &Path| {
        let name = name_of(dir);
        let all = store::list(dir).unwrap_or_default();
        let has = |end: &str| {
            let file = format!("{name}{end}");
            all.iter().any(|i| i.name.eq_ignore_ascii_case(&file))
        };
        has(".ssg") && has("_inst.ssg")
    };
    let of = |dir: &Path| (name_of(dir), dir.to_owned());
    let ends = |e: &str| {
        path.extension()
            .is_some_and(|own| own.eq_ignore_ascii_case(e))
    };
    let dir = if store::is_file(path) && !ends("iso") {
        match path.parent() {
            Some(dir) if ends("ssg") && ssg::is_ssg(path) => dir,
            _ => return Vec::new(),
        }
    } else {
        path
    };
    if is_level(dir) {
        return vec![of(dir)];
    }
    let down = |names: &[&str]| {
        let start = Some(dir.to_owned());
        names.iter().fold(start, |d, n| inside(&d?, n))
    };
    let roots = [
        &[][..],
        &["levels"],
        &["USRDIR", "levels"],
        &["PSP_GAME", "USRDIR", "levels"],
    ];
    for root in roots.iter().filter_map(|r| down(r)) {
        let all = store::list(&root).unwrap_or_default().into_iter();
        let all = all.filter(|i| i.is_folder).map(|i| root.join(i.name));
        let mut all: Vec<_> = all.filter(|d| is_level(d)).map(|d| of(&d)).collect();
        if !all.is_empty() {
            all.sort_by_key(|l| l.0.to_lowercase());
            return all;
        }
    }
    Vec::new()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drawn {
    /// Where its instance is.
    Placed,
    /// Its vertices are where the level has them, and the instance is the same thing again elsewhere.
    Again,
    Sky,
    /// Not at all: its model is drawn where its vertices are, or it has none and is a marker.
    Not,
}

/// An entry of `NAME_inst.ssg`: a matrix, and at 0x50 the name of the model it draws.
struct Placed {
    /// Its name, and a number when others have the same.
    id: String,
    model: String,
    drawn: Drawn,
    at: usize,
    matrix: Matrix,
}

/// Where something of the game's modes is, in each file that says so.
struct Spot {
    name: String,
    kind: points::Kind,
    team: u8,
    matrix: Matrix,
    at: Vec<(&'static str, usize)>,
}

struct Level {
    name: String,
    dir: PathBuf,
    shapes: Ssg,
    /// Most of its textures.
    more: Option<Ssg>,
    models: Vec<Model>,
    /// Where a texture is, by its number and by its name.
    by_number: HashMap<u32, (bool, usize)>,
    by_name: HashMap<String, (bool, usize)>,
    placed: Vec<Placed>,
    /// The models that are drawn where their vertices are.
    still: Vec<(String, Kind)>,
    spots: Vec<Spot>,
}

/// The object a tile is of: `200Cargoship` and `[3]Cargoship` are of `Cargoship`.
fn tile_of(name: &str) -> Option<&str> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let rest = match name.strip_prefix('[') {
        Some(rest) => {
            rest.split_once(']')
                .filter(|(n, _)| !n.is_empty() && digits(n))?
                .1
        }
        None => name.get(3..).filter(|_| digits(&name[..3]))?,
    };
    (!rest.is_empty()).then_some(rest)
}

fn is_sky(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("skydome") || name.contains("parallax")
}

/// What a thing with a place is to the game's modes; most, such as doors, are nothing.
fn spot_kind(name: &str) -> Option<points::Kind> {
    let name = name.to_lowercase();
    let squads = ["alpha", "bravo", "charlie", "delta", "echo"];
    let side = squads.iter().find_map(|s| name.strip_prefix(s));
    let side = side.map(|s| s.strip_prefix('_').unwrap_or(s));
    let starts = side.is_some_and(|s| ["seal", "merc", "neutral"].iter().any(|n| s.starts_with(n)));
    match () {
        _ if name.contains("destroyed") => None,
        _ if starts => Some(points::Kind::Start),
        _ if ["checkpoint", "extractzone", "extractionzone"]
            .iter()
            .any(|n| name.contains(n))
            || name.starts_with("demo") && name.contains("target") =>
        {
            Some(points::Kind::Other)
        }
        _ => None,
    }
}

impl Level {
    fn path(&self, end: &str) -> PathBuf {
        let name = format!("{}{end}", self.name);
        inside(&self.dir, &name).unwrap_or_else(|| self.dir.join(name))
    }

    fn open(name: &str, dir: &Path) -> Res<Self> {
        let path = |end: &str| inside(dir, &format!("{name}{end}"));
        let need = |end: &str| path(end).ok_or(format!("{name} has no {name}{end}."));
        let shapes = Ssg::open(&need(".ssg")?)?;
        let more = path("_vram.ssg").map(|p| Ssg::open(&p)).transpose()?;
        let mut out = Self {
            name: name.to_owned(),
            dir: dir.to_owned(),
            shapes,
            more,
            models: Vec::new(),
            by_number: HashMap::new(),
            by_name: HashMap::new(),
            placed: Vec::new(),
            still: Vec::new(),
            spots: Vec::new(),
        };
        for (other, a) in [(false, Some(&out.shapes)), (true, out.more.as_ref())] {
            let all = a.into_iter().flat_map(|a| a.entries.iter().enumerate());
            for (i, e) in all.filter(|(_, e)| e.kind == TEXTURE && e.size >= 0x20) {
                let number = a.map_or(0, |a| a.u32(e.at));
                out.by_number.entry(number).or_insert((other, i));
                let name = e.name.to_lowercase();
                out.by_name.entry(name).or_insert((other, i));
            }
        }
        out.place(&Ssg::open(&need("_inst.ssg")?)?);
        if let Some(coll) = path("_coll.ssg") {
            let coll = Ssg::open(&coll)?;
            let full = path("_full.ssg").map(|p| ssg::list(&p)).transpose()?;
            out.spots = spots(&coll, &full.unwrap_or_default());
        }
        Ok(out)
    }

    /// Finds what of the models is drawn where, from the instances.
    fn place(&mut self, inst: &Ssg) {
        let entries = self.shapes.entries.iter().enumerate();
        let models: Vec<(usize, &str)> = entries
            .filter(|(_, e)| e.kind == MODEL)
            .map(|(i, e)| (i, e.name.as_str()))
            .collect();
        let known: HashMap<&str, usize> = models.iter().rev().map(|(i, n)| (*n, *i)).collect();
        let records = inst.of(INSTANCE).filter(|e| e.size > 0x50);
        let records: Vec<_> = records
            .filter_map(|e| Some((e, inst.matrix(e.at)?, inst.text(e.at + 0x50, e.at + e.size))))
            .collect();
        let placed: HashSet<&str> = records
            .iter()
            .filter_map(|(.., m)| known.get_key_value(m.as_str()).map(|(k, _)| *k))
            .collect();
        // Tiles of an object that nothing places have their vertices where the level has them, and so have the object's
        // other tiles, placed or not.
        let still: HashSet<&str> = models
            .iter()
            .filter(|(_, n)| !placed.contains(n))
            .filter_map(|(_, n)| tile_of(n))
            .collect();
        let kind = |name: &str| match () {
            _ if name.to_lowercase().ends_with("_lod") => ModelKind::Prop,
            _ if is_sky(name) => ModelKind::Sky,
            _ if !placed.contains(name) || tile_of(name).is_some_and(|t| still.contains(t)) => {
                ModelKind::World
            }
            _ => ModelKind::Prop,
        };
        // An instance of such a tile is one more of it only when it is at least the tile's width away.
        let again = |model: usize, m: &Matrix| {
            let all = shapes::chunks(&self.shapes, model, &|_| String::new(), None);
            let across = |k: usize| {
                let all = all.iter().flat_map(|c| &c.positions).map(|p| p[k]);
                let (min, max) = all.fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
                max - min
            };
            let far = position_of(m).iter().map(|v| v * v).sum::<f32>().sqrt();
            far > 1e-3 && far >= across(0).max(across(2))
        };
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (e, matrix, model) in &records {
            let n = seen.entry(e.name.to_lowercase()).or_insert(0);
            let id = match *n {
                0 => e.name.clone(),
                n => format!("{}~{n}", e.name),
            };
            *n += 1;
            let drawn = match known.get(model.as_str()) {
                None => Drawn::Not,
                Some(i) => match kind(model) {
                    ModelKind::Sky => Drawn::Sky,
                    ModelKind::World if again(*i, matrix) => Drawn::Again,
                    ModelKind::World => Drawn::Not,
                    _ => Drawn::Placed,
                },
            };
            self.placed.push(Placed {
                id,
                model: model.clone(),
                drawn,
                at: e.at,
                matrix: *matrix,
            });
        }
        for (i, name) in &models {
            let kind = kind(name);
            match kind {
                ModelKind::World => self.still.push(((*name).to_owned(), Kind::Model)),
                ModelKind::Sky if !placed.contains(name) => {
                    self.still.push(((*name).to_owned(), Kind::Sky));
                }
                _ => {}
            }
            self.models.push(Model {
                archive: self.name.clone(),
                index: *i,
                namespace: self.name.clone(),
                name: (*name).to_owned(),
                size: shapes::vertices(&self.shapes, *i),
                visuals: shapes::pieces(&self.shapes, *i).len(),
                kind,
            });
        }
    }

    fn entry(&self, (other, i): (bool, usize)) -> Option<(&Ssg, &Entry)> {
        let a = if other {
            self.more.as_ref()?
        } else {
            &self.shapes
        };
        Some((a, &a.entries[i]))
    }

    fn named(&self, number: u32) -> String {
        let known = self.by_number.get(&number).and_then(|p| self.entry(*p));
        known.map_or_else(|| numbered(number), |(_, e)| e.name.clone())
    }

    fn find(&self, name: &str) -> Option<(&Ssg, &Entry)> {
        let own = self.by_name.get(&name.to_lowercase());
        let own = own.or_else(|| self.by_number.get(&number_of(name)?));
        own.and_then(|p| self.entry(*p))
    }
}

/// What a texture is called when only its number is known.
fn numbered(number: u32) -> String {
    format!("ftb3_{number:08x}")
}

fn number_of(name: &str) -> Option<u32> {
    u32::from_str_radix(name.strip_prefix("ftb3_")?, 16).ok()
}

fn spots(coll: &Ssg, full: &[Entry]) -> Vec<Spot> {
    let of = |e: &Entry| {
        let kind = spot_kind(&e.name).filter(|_| e.size >= 0x80)?;
        let matrix = coll.matrix(e.at + 0x40).filter(|m| m[15] == 1.)?;
        let mut at = vec![("_coll.ssg", e.at + 0x40)];
        let mut copies = full.iter().filter(|c| c.kind == PLACE);
        let copy = copies.find(|c| c.name == e.name);
        at.extend(copy.map(|c| ("_full.ssg", c.at + 0x40)));
        let name = e.name.to_lowercase();
        Some(Spot {
            team: match () {
                _ if name.contains("seal") => 1,
                _ if name.contains("merc") => 2,
                _ => 0,
            },
            name: e.name.clone(),
            kind,
            matrix,
            at,
        })
    };
    coll.of(PLACE).filter_map(of).collect()
}

#[derive(Clone)]
pub struct Ftb3 {
    source: PathBuf,
    levels: Arc<Vec<(String, PathBuf)>>,
    now: usize,
    level: Arc<Level>,
    people: Arc<People>,
    /// The level's, then the characters.
    models: Arc<Vec<Model>>,
    /// The matrices that are changed, by the names edits have for them, of every level.
    edited: BTreeMap<String, Arc<[u8]>>,
}

fn to_bytes(m: &Matrix) -> Arc<[u8]> {
    m.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn from_bytes(d: &[u8]) -> Matrix {
    std::array::from_fn(|i| f32(d, 4 * i).unwrap_or(0.))
}

impl Ftb3 {
    /// The game at a path; none when it is not this one's.
    pub fn open(path: &Path) -> Res<Option<Self>> {
        let levels = levels_at(path);
        let Some((name, dir)) = levels.first() else {
            return Ok(None);
        };
        let source = if store::is_file(path) && levels.len() == 1 {
            dir.clone()
        } else {
            path.to_owned()
        };
        let root = dir.parent().and_then(Path::parent);
        let people = root.map(People::find).unwrap_or_default();
        let level = Level::open(name, dir)?;
        let mut out = Self {
            source,
            now: 0,
            level: Arc::new(level),
            people: Arc::new(people),
            models: Arc::default(),
            edited: BTreeMap::new(),
            levels: Arc::new(levels),
        };
        out.gather();
        Ok(Some(out))
    }

    fn gather(&mut self) {
        let level = self.level.models.iter().cloned();
        self.models = Arc::new(level.chain(self.people.models()).collect());
    }

    /// What edits call a matrix: the file it is in, and the name of what it places.
    fn key(&self, end: &str, name: &str) -> String {
        let level = &self.level.name;
        format!("{level}/{level}{end}:{name}")
    }

    fn matrix(&self, end: &str, name: &str, own: &Matrix) -> Matrix {
        let edited = self.edited.get(&self.key(end, name));
        edited.map_or(*own, |d| from_bytes(d))
    }

    /// Everything the level has in it, and for what can be moved its place among those the file has.
    fn things(&self) -> Vec<(Instance, Option<usize>)> {
        let thing = |kind, model: &str, name: &str, matrix, i: usize, moves: Option<usize>| {
            let layer = match kind {
                Kind::Sky => "sky",
                Kind::Model => "world",
                _ => "props",
            };
            let thing = Instance {
                kind,
                model: model.to_owned(),
                name: name.to_owned(),
                path: format!("/{layer}/{name}"),
                matrix,
                at: At::Placed(i),
                resolved: true,
                fixed: moves.is_none(),
            };
            (thing, moves)
        };
        let mut out = Vec::new();
        for (i, p) in self.level.placed.iter().enumerate() {
            let (kind, moves) = match p.drawn {
                Drawn::Not => continue,
                Drawn::Sky => (Kind::Sky, None),
                Drawn::Again => (Kind::Model, Some(i)),
                Drawn::Placed => (Kind::Reference, Some(i)),
            };
            let matrix = self.matrix("_inst.ssg", &p.id, &p.matrix);
            out.push(thing(kind, &p.model, &p.id, matrix, out.len(), moves));
        }
        for (name, kind) in &self.level.still {
            out.push(thing(*kind, name, name, IDENTITY, out.len(), None));
        }
        out
    }

    fn move_instance(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let (all, moves): (Vec<_>, Vec<_>) = self.things().into_iter().unzip();
        let (i, thing) = instance_of(&all, op)?;
        let p = moves[i].map(|i| &self.level.placed[i]).ok_or_else(|| {
            format!(
                "{} is where its vertices are, as the ground and most buildings, and cannot be moved.",
                thing.name
            )
        })?;
        let mut m = placement(op, &thing.matrix, false)?;
        [m[3], m[7], m[11], m[15]] = [0., 0., 0., 1.];
        check_placement(&m)?;
        let changed = vec![(self.key("_inst.ssg", &p.id), to_bytes(&m).to_vec())];
        Ok((format!("Move {}", p.id), changed, json!({})))
    }

    fn move_point(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let is_other = |key: &str| !op[key].is_null();
        if ["newName", "team", "kind"].into_iter().any(is_other) {
            return Err(format!("The points of {GAME} can only be moved."));
        }
        let name = text(op, "name")?;
        let mut all = self.level.spots.iter();
        let spot = all
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("There is no point {name} in {}.", self.level.name))?;
        let mut m = self.matrix("_coll.ssg", &spot.name, &spot.matrix);
        m[12..15].copy_from_slice(&position(op)?);
        let ends = spot.at.iter();
        let changed = ends.map(|(end, _)| (self.key(end, &spot.name), to_bytes(&m).to_vec()));
        let mut warnings = Vec::new();
        if spot.at.len() < 2 {
            warnings.push("The level's _full.ssg does not have it, and only _coll.ssg changes.");
        }
        Ok((
            format!("Move {}", spot.name),
            changed.collect(),
            json!({ "warnings": warnings }),
        ))
    }
}

impl Guest for Ftb3 {
    fn game(&self) -> &'static str {
        GAME
    }

    fn source(&self) -> Option<&Path> {
        Some(&self.source)
    }

    fn models(&self) -> &[Model] {
        &self.models
    }

    fn resolve(&self, name: &str) -> Option<&Model> {
        let mut all = self.models.iter();
        all.find(|m| m.name.eq_ignore_ascii_case(name))
    }

    fn mesh(&self, m: &Model) -> Res<Vec<Chunk>> {
        if m.archive == people::ARCHIVE {
            return self.people.mesh(&m.name);
        }
        let l = &self.level;
        if m.archive != l.name
            || l.shapes
                .entries
                .get(m.index)
                .is_none_or(|e| e.kind != MODEL)
        {
            return Err(format!("{} is not in {}.", m.name, l.name));
        }
        Ok(shapes::chunks(
            &l.shapes,
            m.index,
            &|n| self.level.named(n),
            None,
        ))
    }

    fn skeleton(&self, m: &Model) -> Option<Skeleton> {
        let is_one = m.archive == people::ARCHIVE;
        let own = is_one.then(|| self.people.skeleton().ok()).flatten();
        own.map(|s| (*s.0).clone())
    }

    fn textures(&self) -> Vec<Listed> {
        let l = &self.level;
        let archives = [(false, Some(&l.shapes)), (true, l.more.as_ref())];
        let mut out = Vec::new();
        for (other, a) in archives {
            let Some(a) = a else { continue };
            for (i, e) in a.entries.iter().enumerate() {
                // The second of a name is never drawn.
                if l.by_name.get(&e.name.to_lowercase()) == Some(&(other, i)) {
                    out.push(Listed {
                        name: e.name.clone(),
                        namespace: l.name.clone(),
                        archive: l.name.clone(),
                        header: shapes::header(a, e),
                    });
                }
            }
        }
        out
    }

    fn texture(&self, name: &str, _: Option<&str>) -> Res<Texture> {
        if let Some((person, own)) = name.split_once('/') {
            return self.people.texture(person, own);
        }
        let found = self.level.find(name);
        let (a, e) = found.ok_or_else(|| format!("{} has no texture {name}.", self.level.name))?;
        shapes::texture(a, e)
    }

    fn has_texture(&self, name: &str) -> bool {
        match name.split_once('/') {
            Some((person, own)) => self.people.texture(person, own).is_ok(),
            None => self.level.find(name).is_some(),
        }
    }

    /// Levels have textures of the same names.
    fn texture_stamp(&self) -> usize {
        self.now
    }

    fn instances(&self) -> Res<Vec<Instance>> {
        Ok(self.things().into_iter().map(|t| t.0).collect())
    }

    fn points(&self) -> Vec<Point> {
        let of = |s: &Spot| {
            let at = position_of(&self.matrix("_coll.ssg", &s.name, &s.matrix));
            Point::at(&s.name, s.team, s.kind, [0; 2], at)
        };
        self.level.spots.iter().map(of).collect()
    }

    fn places(&self) -> Vec<Place> {
        let about = |id: &str| {
            let id = id.to_lowercase();
            match () {
                _ if id.ends_with("_mis") || id.ends_with("_mis_old") => "Campaign",
                _ if id.ends_with("_multi") => "Online",
                _ if id.ends_with("_cust") => "Custom",
                _ => "Other",
            }
        };
        let all = self.levels.iter().map(|(id, _)| Place {
            about: about(id).to_owned(),
            id: id.clone(),
        });
        all.collect()
    }

    fn place(&self) -> Option<&str> {
        Some(&self.level.name)
    }

    fn go(&self, id: &str) -> Res<Arc<dyn Guest>> {
        let mut all = self.levels.iter();
        let now = all
            .position(|l| l.0.eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("There is no level {id} here."))?;
        let (name, dir) = &self.levels[now];
        let mut out = Self {
            now,
            level: Arc::new(Level::open(name, dir)?),
            ..self.clone()
        };
        out.gather();
        Ok(Arc::new(out))
    }

    fn count(&self) -> usize {
        self.levels.len()
    }

    fn file(&self, name: &str) -> Option<Arc<[u8]>> {
        if let Some(d) = self.edited.get(name) {
            return Some(d.clone());
        }
        let (file, thing) = name.split_once(':')?;
        let of = |end: &str| file == format!("{0}/{0}{end}", self.level.name);
        let own = if of("_inst.ssg") {
            let mut all = self.level.placed.iter();
            all.find(|p| p.id == thing).map(|p| &p.matrix)
        } else {
            let mut all = self.level.spots.iter();
            let spot = all.find(|s| s.name == thing);
            spot.filter(|s| s.at.iter().any(|(end, _)| of(end)))
                .map(|s| &s.matrix)
        };
        own.map(to_bytes)
    }

    fn with(&self, name: &str, data: Arc<[u8]>) -> Res<Arc<dyn Guest>> {
        // One of another level was changed when that was open.
        if data.len() != 64 || self.file(name).is_none() {
            return Err(format!("{name} cannot be changed so."));
        }
        let mut out = self.clone();
        out.edited.insert(name.to_owned(), data);
        Ok(Arc::new(out))
    }

    fn edit(&self, op: &Value) -> Res<(String, Changed, Value)> {
        match text(op, "op")? {
            "moveInstance" => self.move_instance(op),
            "movePoint" | "setPoint" => self.move_point(op),
            _ => Err(unknown(GAME, op, "moveInstance and movePoint")),
        }
    }

    fn save(&self, names: &[String]) -> Res<Vec<Written>> {
        let mut files: BTreeMap<&str, Vec<(&str, &[u8])>> = BTreeMap::new();
        for name in names {
            let gone = || format!("{name} is not changed.");
            let (file, thing) = name.split_once(':').ok_or_else(gone)?;
            let d = self.edited.get(name).ok_or_else(gone)?;
            files.entry(file).or_default().push((thing, d));
        }
        let mut out = Vec::new();
        for (file, all) in files {
            let id = file.split('/').next().unwrap_or_default();
            let level = if id == self.level.name {
                self.level.clone()
            } else {
                let mut levels = self.levels.iter();
                let own = levels.find(|l| l.0 == id);
                let (name, dir) = own.ok_or_else(|| format!("There is no level {id} here."))?;
                Arc::new(Level::open(name, dir)?)
            };
            let end = &file[id.len() * 2 + 1..];
            let source = level.path(end);
            let mut a = Ssg::open(&source)?;
            for (thing, d) in all {
                let at = if end == "_inst.ssg" {
                    let mut all = level.placed.iter();
                    all.find(|p| p.id == thing).map(|p| p.at)
                } else {
                    let spot = level.spots.iter().find(|s| s.name == thing);
                    spot.and_then(|s| Some(s.at.iter().find(|(e, _)| *e == end)?.1))
                };
                let at = at.filter(|at| at + d.len() <= a.data.len());
                let at = at.ok_or_else(|| format!("{thing} is no longer in {file}."))?;
                put(&mut a.data, at, d);
            }
            out.push(Written {
                source,
                place: file.to_owned(),
                data: a.to_bytes().into(),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture::Folder,
        scene::{Layer, Scene},
        session::Session,
        zipper::package::Package,
    };

    #[test]
    fn a_level_has_its_ground_things_and_starts() {
        let dir = Folder::new("ftb3");
        let disc = sample::write_disc(&dir);
        let mut s = Session::open(&disc).unwrap();
        assert_eq!(s.package.game(), GAME);
        assert!(!s.package.is_zdb);
        let status = s.status("x");
        assert_eq!(status["map"], "Cove_multi");
        assert_eq!(status["maps"][1]["about"], "Campaign");
        let all = s.package.instances().unwrap();
        let what: Vec<_> = all.iter().map(|i| (i.name.as_str(), i.fixed)).collect();
        let expected = [
            ("Crate", false),
            ("Crate~1", false),
            ("Tile2", false),
            ("100Ground_Ground", true),
            ("200Ground_Ground", true),
            ("Skydome_Sky", true),
        ];
        assert_eq!(what, expected);
        let scene = Scene::build(&s.package, None).unwrap();
        let count = |l: Layer| scene.items.iter().filter(|i| i.layer == l).count();
        assert_eq!(
            [Layer::Props, Layer::World, Layer::Sky].map(count),
            [2, 3, 1]
        );
        let crate_ = s.package.resolve("Crate_Crate").unwrap();
        let mesh = s.package.mesh(crate_).unwrap();
        assert_eq!(mesh[0].texture.as_deref(), Some("leaf"));
        assert_eq!(mesh[0].triangles.len(), 2);
        assert_eq!(mesh[0].positions[3], [4., 4., 0.]);
        assert_eq!(mesh[0].uvs[3], [1., 0.]);
        let leaf = s.package.texture("leaf", None).unwrap().0;
        assert!(leaf.transparent && leaf.header.blend);
        assert_eq!(
            (leaf.rgba[..4].to_vec(), leaf.rgba[16 * 4 + 3]),
            (vec![20, 180, 20, 255], 0)
        );
        assert_eq!(s.package.texture_list().len(), 2);
        let points = s.package.points();
        let of = |i: usize| (points[i].name.as_str(), points[i].team, points[i].x);
        assert_eq!(
            (of(0), of(1), points.len()),
            (("AlphaSealControl", 1, 7.), ("DemoTargetMerc", 2, 9.), 2)
        );

        s.go("dam_mis").unwrap();
        let ground = s.package.resolve("100Ground_Ground").unwrap();
        assert_eq!(s.package.mesh(ground).unwrap()[0].positions[1][0], 300.);
        // A file of a level opens that level alone.
        let file = disc.join("PSP_GAME/USRDIR/levels/Dam_mis/Dam_mis_vram.ssg");
        let alone = Package::open(&file).unwrap();
        assert_eq!(alone.guest.as_ref().unwrap().places().len(), 1);
        assert_eq!(alone.source, file.parent().unwrap());
    }

    #[test]
    fn a_character_is_its_parts_on_its_bones() {
        let dir = Folder::new("ftb3-people");
        let p = Package::open(&sample::write_disc(&dir)).unwrap();
        let mut all = p.models().iter().filter(|m| m.kind == ModelKind::Character);
        let m = all.next().unwrap();
        assert_eq!(
            (m.name.as_str(), m.visuals, all.next().is_none()),
            ("Sandman", 2, true)
        );
        let mesh = p.mesh(m).unwrap();
        assert_eq!(mesh.len(), 2);
        let skin = mesh[0].skin.as_ref().unwrap();
        let bones = &skin.skeleton.bones;
        assert_eq!(
            (bones[1].name.as_str(), bones[1].parent),
            ("spinelo", Some(0))
        );
        assert_eq!(position_of(&bones[1].local), [0., 0.5, 0.]);
        assert_eq!(skin.vertices[0].len(), 2);
        assert_eq!(
            (skin.vertices[0][0].weight, skin.vertices[2].len()),
            (0.75, 1)
        );
        // 8 times a quarter to each side.
        assert_eq!(mesh[0].positions[1], [2., 0., 0.]);
        let mut worlds: Vec<_> = bones.iter().map(|b| b.world).collect();
        assert_eq!(skin.pose(1, &worlds).0, [2., 0., 0.]);
        worlds[1][13] += 4.;
        assert_eq!(skin.pose(1, &worlds).0, [2., 1., 0.]);
        let name = mesh[1].texture.as_deref().unwrap();
        assert_eq!(name, "Sandman/cloth");
        assert!(p.has_texture(name) && p.texture(name, None).is_ok());
        assert!(p.texture("Sandman/none", None).is_err());
    }

    #[test]
    fn edits_of_every_level_are_undone_and_saved() {
        let dir = Folder::new("ftb3-edits");
        let disc = sample::write_disc(&dir);
        let mut s = Session::open(&disc).unwrap();
        s.edit(
            &json!({ "op": "moveInstance", "placedIndex": 1, "position": [1, 2, 3], "yaw": 90 }),
        )
        .unwrap();
        let op = json!({ "op": "movePoint", "name": "alphasealcontrol", "position": [4, 5, 6] });
        s.edit(&op).unwrap();
        for bad in [
            json!({ "op": "moveInstance", "placedIndex": 3, "position": [0, 0, 0] }),
            json!({ "op": "movePoint", "name": "Door01", "position": [0, 0, 0] }),
            json!({ "op": "setPoint", "name": "AlphaSealControl", "newName": "x" }),
            json!({ "op": "deleteInstance", "placedIndex": 0 }),
        ] {
            assert!(s.edit(&bad).is_err(), "{bad}");
        }
        s.go("Dam_mis").unwrap();
        s.edit(&json!({ "op": "moveInstance", "instance": "Crate", "scale": 2 }))
            .unwrap();
        assert_eq!(s.dirty().len(), 4);
        let to = dir.0.join("out");
        std::fs::create_dir_all(&to).unwrap();
        assert_eq!(s.save(Some(&to)).unwrap().len(), 4);
        assert!(to.join("Cove_multi").join("Cove_multi_full.ssg").is_file());
        assert_eq!(s.save(None).unwrap().len(), 4);

        let t = Session::open(&disc).unwrap();
        let all = t.package.instances().unwrap();
        assert_eq!(position_of(&all[1].matrix), [1., 2., 3.]);
        assert_eq!(position_of(&all[0].matrix), [10., 0., 5.]);
        assert_eq!(t.package.points()[0].x, 4.);
        let full = disc.join("PSP_GAME/USRDIR/levels/Cove_multi/Cove_multi_full.ssg");
        let full = Ssg::open(&full).unwrap();
        let place = full.of(PLACE).next().unwrap();
        assert_eq!(
            position_of(&full.matrix(place.at + 0x40).unwrap()),
            [4., 5., 6.]
        );

        // Undone from another level than some were made in.
        while s.undo().is_ok() {}
        s.save(None).unwrap();
        s.go("Cove_multi").unwrap();
        assert_eq!(s.package.points()[0].x, 7.);
        let t = Session::open(&disc).unwrap();
        assert_eq!(
            position_of(&t.package.instances().unwrap()[1].matrix),
            [-10., 0., 5.]
        );
    }
}
