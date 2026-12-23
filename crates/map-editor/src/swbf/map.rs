//! A map of Battlefront: everything its worlds place, its grounds and its sky.

use std::{
    collections::{HashMap, HashSet},
    f32::consts::TAU,
    sync::Arc,
};

use crate::{
    Res,
    guest::Outline,
    matrix::{IDENTITY, Matrix, Vec3, apply, position_of},
    zipper::{
        geo::{At, Instance, Kind},
        package::{Model, ModelKind},
        points::{self, Point},
    },
};

use super::{
    Swbf,
    terrain::Terrain,
    world::{self, Path, Record, World},
};

/// How far the sky is when no ground says how large the map is.
const FAR: f32 = 1500.;

pub struct Thing {
    /// Its name, or its class and number, and a number more when others have the same.
    pub id: String,
    /// The map's part it is in.
    world: String,
    pub record: Record,
    model: Option<String>,
}

pub struct Spot {
    pub name: String,
    /// A command post, else where vehicles start.
    pub is_post: bool,
    team: u8,
    pub thing: usize,
}

pub struct Map {
    pub file: usize,
    /// The name of its file.
    pub archive: String,
    pub things: Vec<Thing>,
    pub grounds: Vec<(Model, Arc<Terrain>)>,
    /// Models of the sky, which the game draws small round the camera, and how much larger they are here.
    skies: Vec<(String, f32)>,
    pub spots: Vec<Spot>,
    regions: Vec<Record>,
    paths: Vec<Path>,
}

fn is_post(r: &Record) -> bool {
    let class = r.class.to_lowercase();
    ["controlzone", "commandpost"]
        .iter()
        .any(|n| class.contains(n))
        || r.value("CaptureRegion").is_some()
}

/// A name that is not taken, with a number when it is.
fn free(name: &str, taken: &mut HashSet<String>, join: &str, first: usize) -> String {
    let more = (first..).map(|n| format!("{name}{join}{n}"));
    let mut all = std::iter::once(name.to_owned()).chain(more);
    all.find(|n| taken.insert(n.to_lowercase()))
        .expect("a name is free")
}

impl Map {
    pub fn new(of: &Swbf, file: usize) -> Res<Self> {
        let archive = of.files[file].name.clone();
        let mut out = Self {
            file,
            archive: archive.clone(),
            things: Vec::new(),
            grounds: Vec::new(),
            skies: Vec::new(),
            spots: Vec::new(),
            regions: Vec::new(),
            paths: Vec::new(),
        };
        let mut ids = HashSet::new();
        let mut draws: HashMap<String, Option<String>> = HashMap::new();
        for spot in of.index.worlds.iter().filter(|w| w.0 == file) {
            let w = of.look(*spot, |p| Ok(World::parse(p)))?;
            if let Some(name) = w.terrain {
                out.ground(of, &name)?;
            }
            for (n, record) in w.things.into_iter().enumerate() {
                let id = match record.name.as_str() {
                    "" => format!("{}#{n}", record.class),
                    name => name.to_owned(),
                };
                let model = draws.entry(record.class.clone()).or_insert_with(|| {
                    let i = of.drawn_by(&record.class, file)?;
                    Some(of.index.models[i].name.clone())
                });
                out.things.push(Thing {
                    // What is after a colon is which thing a change is of.
                    id: free(&id, &mut ids, "~", 1),
                    world: w.name.clone(),
                    model: model.clone(),
                    record,
                });
            }
            out.regions.extend(w.regions);
        }
        for spot in of.index.paths.iter().filter(|p| p.0 == file) {
            out.paths.extend(of.look(*spot, |p| Ok(world::paths(p)))?);
        }
        out.find_spots();

        let placed: HashSet<&String> = out.things.iter().filter_map(|t| t.model.as_ref()).collect();
        let skies = of.index.models.iter().zip(&of.index.spots);
        let skies = skies.filter(|(m, s)| {
            s.0.0 == file && m.kind == ModelKind::Sky && !placed.contains(&m.name)
        });
        let reach = out.grounds.iter().map(|g| g.1.reach()).reduce(f32::max);
        // Past the corners of the map.
        let reach = reach.map_or(FAR, |r| r * 1.6);
        let skies = skies.filter_map(|(m, _)| {
            let mesh = of.draw(m.index).ok()?;
            let all = mesh.iter().flat_map(|c| &c.positions);
            let own = all.fold(0f32, |r, p| r.max(p[0].abs()).max(p[2].abs()));
            let by = if own > 0. { reach / own } else { 1. };
            Some((m.name.clone(), by))
        });
        out.skies = skies.collect();
        Ok(out)
    }

    fn ground(&mut self, of: &Swbf, name: &str) -> Res<()> {
        let all = || {
            let name = name.to_lowercase();
            of.index.terrains.iter().filter(move |t| t.0 == name)
        };
        let own = all().find(|t| t.1.0 == self.file);
        let full = format!("terrain {name}");
        let Some((_, spot)) = own.or_else(|| all().next()) else {
            return Ok(());
        };
        if self.grounds.iter().any(|g| g.0.name == full) {
            return Ok(());
        }
        let terrain = of.look(*spot, Terrain::parse)?;
        let model = Model {
            archive: self.archive.clone(),
            // After every model in the list.
            index: of.index.models.len() + self.grounds.len(),
            namespace: self.archive.clone(),
            name: full,
            size: 0,
            visuals: 1,
            kind: ModelKind::World,
        };
        self.grounds.push((model, Arc::new(terrain)));
        Ok(())
    }

    /// The command posts, by the names people know them by, then where vehicles start, by whose they are.
    fn find_spots(&mut self) {
        let mut taken = HashSet::new();
        let mut out = Vec::new();
        for posts in [true, false] {
            for (thing, t) in self.things.iter().enumerate() {
                let r = &t.record;
                let is_one = if posts {
                    is_post(r)
                } else {
                    r.class.to_lowercase().contains("vehicle_spawn")
                };
                if !is_one {
                    continue;
                }
                let name = if posts {
                    let own = r.value("Label").unwrap_or(&r.name);
                    (if own.is_empty() { "command post" } else { own }).to_owned()
                } else {
                    let of = r.value("ControlZone").unwrap_or(&r.name);
                    format!("vehicles {of}").trim().to_owned()
                };
                out.push(Spot {
                    name: free(&name, &mut taken, " ", 2),
                    is_post: posts,
                    team: r.value("Team").and_then(|t| t.parse().ok()).unwrap_or(0),
                    thing,
                });
            }
        }
        self.spots = out;
    }

    /// What edits call a thing.
    pub fn key(&self, id: &str) -> String {
        format!("{}:{id}", self.archive)
    }

    pub fn instances(&self, matrix: &dyn Fn(&Thing) -> Matrix) -> Vec<Instance> {
        let mut out: Vec<Instance> = Vec::new();
        let mut add = |kind, model: &str, name: &str, path, matrix, fixed| {
            out.push(Instance {
                kind,
                model: model.to_owned(),
                name: name.to_owned(),
                path,
                matrix,
                at: At::Placed(out.len()),
                resolved: true,
                fixed,
            });
        };
        for (m, _) in &self.grounds {
            let path = format!("/{}", m.name);
            add(Kind::Model, &m.name, &m.name, path, IDENTITY, true);
        }
        for t in &self.things {
            if let Some(model) = &t.model {
                let path = format!("/{}/{}/{}", t.world, t.record.class, t.id);
                add(Kind::Reference, model, &t.id, path, matrix(t), false);
            }
        }
        for (name, by) in &self.skies {
            let mut m = IDENTITY;
            (m[0], m[5], m[10]) = (*by, *by, *by);
            add(Kind::Sky, name, name, format!("/sky/{name}"), m, true);
        }
        out
    }

    pub fn points(&self, matrix: &dyn Fn(&Thing) -> Matrix) -> Vec<Point> {
        let of = |s: &Spot| {
            let kind = if s.is_post {
                points::Kind::Start
            } else {
                points::Kind::Other
            };
            let at = position_of(&matrix(&self.things[s.thing]));
            Point::at(&s.name, s.team, kind, [0; 2], at)
        };
        self.spots.iter().map(of).collect()
    }

    pub fn outlines(&self) -> Vec<Outline> {
        // What the posts say of paths and regions by their names.
        let posts = self.spots.iter().filter(|s| s.is_post);
        let posts: Vec<_> = posts
            .map(|s| (s.name.as_str(), &self.things[s.thing].record))
            .collect();
        let whose = |value: &str, name: &str| {
            let is = |r: &Record| r.value(value).is_some_and(|v| v.eq_ignore_ascii_case(name));
            posts.iter().find(|p| is(p.1)).map(|p| p.0)
        };
        let about = |what: &str, post: Option<&str>| {
            post.map_or_else(|| what.to_owned(), |p| format!("{what} of {p}"))
        };
        let mut out = Vec::new();
        for p in &self.paths {
            let starts = whose("SpawnPath", &p.name);
            let (what, color) = match starts {
                _ if p.is_edge => ("The edge of the map", [0xFF, 0x50, 0x40]),
                Some(_) => ("Where people start", [0x46, 0xD1, 0x58]),
                None => ("A path", [0x3E, 0x8B, 0xFF]),
            };
            let mut line: Vec<Vec3> = p.points.iter().map(|p| [p[0], p[1] + 0.3, p[2]]).collect();
            if p.is_edge && line.len() > 2 {
                line.push(line[0]);
            }
            out.push(Outline {
                name: p.name.clone(),
                about: about(what, starts),
                is_region: false,
                color,
                lines: vec![line],
            });
        }
        for r in &self.regions {
            let name = r.name.to_lowercase();
            // Where a sound is heard, which can be most of the map.
            if ["soundstream", "soundspace"]
                .iter()
                .any(|n| name.starts_with(n))
            {
                continue;
            }
            let (capture, control) = (
                whose("CaptureRegion", &r.name),
                whose("ControlRegion", &r.name),
            );
            let (what, color) = match () {
                _ if capture.is_some() || control.is_none() && name.contains("capture") => {
                    ("Where to stand to take it", [0xFF, 0xD2, 0x3E])
                }
                _ if control.is_some() || name.contains("control") => {
                    ("What is held with it", [0xFF, 0x8A, 0x2A])
                }
                _ => ("A region", [0x4F, 0xD6, 0xE0]),
            };
            let place = |line: Vec<Vec3>| line.iter().map(|p| apply(&r.matrix, *p)).collect();
            out.push(Outline {
                name: r.name.clone(),
                about: about(what, capture.or(control)),
                is_region: true,
                color,
                lines: shape(&r.class.to_lowercase(), r.size)
                    .into_iter()
                    .map(place)
                    .collect(),
            });
        }
        out
    }
}

/// The lines of a region: a sphere, a cylinder or a box, with half of how large it is each way.
fn shape(kind: &str, size: Vec3) -> Vec<Vec<Vec3>> {
    let [x, y, z] = size.map(|s| s.max(0.05));
    let around = |f: &dyn Fn(f32, f32) -> Vec3| {
        let at = |i: usize| (i as f32 / 32. * TAU).sin_cos();
        (0..=32).map(|i| f(at(i).1, at(i).0)).collect()
    };
    match kind {
        "sphere" => vec![
            around(&|c, s| [c * x, s * x, 0.]),
            around(&|c, s| [c * x, 0., s * x]),
            around(&|c, s| [0., c * x, s * x]),
        ],
        "cylinder" => {
            let mut out = vec![
                around(&|c, s| [c * x, -y, s * z]),
                around(&|c, s| [c * x, y, s * z]),
            ];
            let sides = [[x, 0.], [-x, 0.], [0., z], [0., -z]];
            out.extend(sides.map(|[x, z]| vec![[x, -y, z], [x, y, z]]));
            out
        }
        _ => {
            let ring = |y: f32| vec![[-x, y, -z], [x, y, -z], [x, y, z], [-x, y, z], [-x, y, -z]];
            let mut out = vec![ring(-y), ring(y)];
            let corners = [[-x, -z], [x, -z], [x, z], [-x, z]];
            out.extend(corners.map(|[x, z]| vec![[x, -y, z], [x, y, z]]));
            out
        }
    }
}
