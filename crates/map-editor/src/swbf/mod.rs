//! Star Wars: Battlefront on the PS2: its disc, or one `.LVL` file. The disc's `DATA/_LVL_PS2` has a file for each map
//! and for the people, vehicles and weapons of each side; a map draws from its own file first and from any other after
//! it. Files are large, so only the last few read are kept.

mod map;
mod model;
#[cfg(any(test, feature = "fixture"))]
pub mod sample;
mod terrain;
mod to_socom2;
pub mod ucfb;
mod world;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::put,
    convert::{
        Made,
        socom2::{Options, Templates},
    },
    guest::{Guest, Listed, Outline, Place, Written, check_placement, instance_of, unknown},
    matrix::Matrix,
    ops::{placement, position, text},
    scene::in_parallel,
    store,
    zipper::{
        character::Skeleton,
        edits::Changed,
        geo::Instance,
        model::Chunk,
        package::{Model, ModelKind},
        points::Point,
        texture::{Header, Texture},
    },
};

use map::Map;
use ucfb::Piece;
use world::Class;

const GAME: &str = "Star Wars: Battlefront";
const LEVELS: [&str; 2] = ["DATA", "_LVL_PS2"];
/// How many files' bytes are kept.
const KEPT: usize = 4;

/// Where something is: the file, and the place in it.
type Spot = (usize, usize);

struct File {
    /// Its place among the levels, as `TAT/TAT2.LVL`.
    name: String,
    path: PathBuf,
}

/// What is in one file.
#[derive(Default)]
struct Found {
    models: Vec<(String, ModelKind, usize, usize, model::Counted)>,
    skeletons: HashMap<String, usize>,
    textures: Vec<(String, usize, Res<Header>)>,
    worlds: Vec<usize>,
    paths: Vec<usize>,
    terrains: Vec<(String, usize)>,
    classes: Vec<Class>,
    geometry: Vec<(String, String)>,
}

#[derive(Default)]
struct Index {
    models: Vec<Model>,
    /// Where each model is, and its bones.
    spots: Vec<(Spot, Option<usize>)>,
    textures: Vec<(String, Spot, Res<Header>)>,
    worlds: Vec<Spot>,
    paths: Vec<Spot>,
    terrains: Vec<(String, Spot)>,
    /// By names in small letters.
    model_named: HashMap<String, Vec<usize>>,
    texture_named: HashMap<String, Vec<usize>>,
    classes: HashMap<String, Vec<(usize, Class)>>,
    geometry: HashMap<String, Vec<(usize, String)>>,
}

/// What a model is, as its name says: the side, what it is and which.
fn kind_of(name: &str, file: &str) -> ModelKind {
    let n = name.to_lowercase();
    let is_sky = || {
        let mut from = 0;
        while let Some(at) = n[from..].find("sky").map(|i| i + from) {
            let starts = at == 0 || n.as_bytes()[at - 1] == b'_';
            let building = ["way", "line", "light", "scraper"];
            if starts && !building.iter().any(|b| n[at + 3..].starts_with(b)) {
                return true;
            }
            from = at + 3;
        }
        false
    };
    match () {
        // What the player sees of themselves.
        _ if file.to_uppercase().starts_with("FPM/") => ModelKind::Prop,
        _ if n.contains("_weap_") || n.starts_with("weap_") => ModelKind::Weapon,
        _ if n.contains("_inf_") => ModelKind::Character,
        _ if is_sky() => ModelKind::Sky,
        _ => ModelKind::Prop,
    }
}

fn walk(p: &Piece, file: &str, out: &mut Found) {
    for c in p.children() {
        match c.tag {
            b"lvl_" => walk(&c, file, out),
            b"modl" => {
                if let Some(name) = c.text_of("NAME")
                    && !out.models.iter().any(|m| m.0.eq_ignore_ascii_case(&name))
                {
                    let kind = kind_of(&name, file);
                    let counted = model::counted(&c);
                    out.models.push((name, kind, c.at, c.body.len(), counted));
                }
            }
            b"skel" => {
                if let Some(name) = c.text_of("INFO") {
                    out.skeletons.entry(name.to_lowercase()).or_insert(c.at);
                }
            }
            b"tex_" => {
                if let Some(name) = c.text_of("NAME") {
                    out.textures.push((name, c.at, model::header(&c)));
                }
            }
            b"wrld" => out.worlds.push(c.at),
            b"PATH" => out.paths.push(c.at),
            b"tern" => {
                if let Some(name) = c.text_of("NAME").filter(|_| terrain::has_heights(&c)) {
                    out.terrains.push((name.to_lowercase(), c.at));
                }
            }
            b"entc" => out.classes.push(Class::parse(&c)),
            b"gmod" => out.geometry.extend(world::geometry(&c)),
            _ => {}
        }
    }
}

/// The files at a path: a `.LVL`, or those of the disc.
fn files_at(path: &Path) -> Vec<File> {
    let ends = |e: &str| {
        path.extension()
            .is_some_and(|own| own.eq_ignore_ascii_case(e))
    };
    if store::is_file(path) && !ends("iso") {
        let start = || store::read_part(path, 0, 8);
        if !ends("lvl") || !start().is_ok_and(|d| ucfb::is_level(&d)) {
            return Vec::new();
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return vec![File {
            name: name.to_uppercase(),
            path: path.to_owned(),
        }];
    }
    let inside = |dir: &Path, name: &str| {
        let all = store::list(dir).unwrap_or_default();
        let found = all.into_iter().find(|i| i.name.eq_ignore_ascii_case(name));
        found.map(|i| dir.join(i.name))
    };
    if inside(path, "SWBFRONT.ELF").is_none() {
        return Vec::new();
    }
    let root = LEVELS
        .iter()
        .try_fold(path.to_owned(), |dir, n| inside(&dir, n));
    let mut out = Vec::new();
    let mut folders: Vec<_> = root.into_iter().map(|r| (String::new(), r)).collect();
    while let Some((start, dir)) = folders.pop() {
        for i in store::list(&dir).unwrap_or_default() {
            let (name, path) = (format!("{start}{}", i.name), dir.join(&i.name));
            if i.is_folder {
                // Those are played from the disc, and are not levels.
                if !["SOUND", "MOVIES"].contains(&name.to_uppercase().as_str()) {
                    folders.push((format!("{name}/"), path));
                }
            } else if i.name.to_lowercase().ends_with(".lvl") {
                out.push(File { name, path });
            }
        }
    }
    out.sort_by_key(|f| f.name.to_uppercase());
    out
}

type Kept = Mutex<VecDeque<(usize, Arc<Vec<u8>>)>>;

#[derive(Clone)]
pub struct Swbf {
    files: Arc<Vec<File>>,
    kept: Arc<Kept>,
    index: Arc<Index>,
    /// The map that is looked at; none when there is none.
    map: Option<Arc<Map>>,
    /// The places that are changed, by the names edits have for them, of every map.
    edited: BTreeMap<String, Arc<[u8]>>,
}

impl Swbf {
    /// The game at a path; none when it is not this one's.
    pub fn open(path: &Path) -> Res<Option<Self>> {
        let files = files_at(path);
        if files.is_empty() {
            return Ok(None);
        }
        let mut out = Self {
            files: Arc::new(files),
            kept: Arc::default(),
            index: Arc::default(),
            map: None,
            edited: BTreeMap::new(),
        };
        let all: Vec<usize> = (0..out.files.len()).collect();
        let found = in_parallel(&all, |i| {
            let mut found = Found::default();
            // One of the disc's is a zip.
            if let Ok(d) = out.bytes(*i)
                && let Some(root) = Piece::root(&d)
            {
                walk(&root, &out.files[*i].name, &mut found);
            }
            found
        });
        out.index = Arc::new(Index::new(&out.files, found));
        if let Some((file, _)) = out.index.worlds.first() {
            out.map = Some(Arc::new(Map::new(&out, *file)?));
        }
        Ok(Some(out))
    }

    fn bytes(&self, file: usize) -> Res<Arc<Vec<u8>>> {
        let lock = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = lock().iter().find(|k| k.0 == file) {
            return Ok(known.1.clone());
        }
        let path = &self.files[file].path;
        let d = store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        let d = Arc::new(d);
        let mut kept = lock();
        kept.push_front((file, d.clone()));
        kept.truncate(KEPT);
        Ok(d)
    }

    /// Looks at the piece at a place.
    fn look<R>(&self, (file, at): Spot, f: impl FnOnce(&Piece) -> Res<R>) -> Res<R> {
        let d = self.bytes(file)?;
        let p = Piece::at(&d, at).ok_or("The file changed since it was opened.")?;
        f(&p)
    }

    /// A model by its name: a file's own first.
    fn find(&self, name: &str, file: Option<usize>) -> Option<usize> {
        let all = self.index.model_named.get(&name.to_lowercase())?;
        let own = all.iter().find(|i| Some(self.index.spots[**i].0.0) == file);
        own.or(all.first()).copied()
    }

    /// What a class of things draws, by the classes it is made from; a file's own first.
    fn drawn_by(&self, class: &str, file: usize) -> Option<usize> {
        fn own<T>(all: &[(usize, T)], file: usize) -> Option<&T> {
            let found = all.iter().find(|a| a.0 == file);
            found.or(all.first()).map(|a| &a.1)
        }
        let mut geometry = None;
        let mut now = class.to_owned();
        for _ in 0..6 {
            let Some(c) = self.index.classes.get(&now.to_lowercase()) else {
                break;
            };
            let c = own(c, file)?;
            geometry = c.geometry.clone();
            match &c.base {
                Some(base) if geometry.is_none() && !base.eq_ignore_ascii_case(&now) => {
                    now.clone_from(base);
                }
                _ => break,
            }
        }
        let geometry = geometry.unwrap_or_else(|| class.to_owned());
        let near = self.index.geometry.get(&geometry.to_lowercase());
        let near = near.and_then(|all| own(all, file));
        near.and_then(|n| self.find(n, Some(file)))
            .or_else(|| self.find(&geometry, Some(file)))
    }

    fn bones(&self, i: usize) -> Option<model::Bones> {
        let ((file, _), skel) = self.index.spots[i];
        self.look((file, skel?), |p| Ok(model::bones(p))).ok()?
    }

    fn draw(&self, i: usize) -> Res<Vec<Chunk>> {
        let follow = self.index.models[i].kind == ModelKind::Character;
        let bones = self.bones(i);
        self.look(self.index.spots[i].0, |p| {
            model::chunks(p, bones.as_ref(), follow)
        })
    }

    fn file_named(&self, name: &str) -> Option<usize> {
        let mut all = self.files.iter();
        all.position(|f| f.name.eq_ignore_ascii_case(name))
    }

    fn texture_at(&self, name: &str, prefer: Option<&str>) -> Option<usize> {
        let all = self.index.texture_named.get(&name.to_lowercase())?;
        let file = |i: &&usize| &self.files[self.index.textures[**i].1.0].name;
        let own = all
            .iter()
            .find(|i| prefer.is_some_and(|p| file(i).eq_ignore_ascii_case(p)));
        let shared = || {
            all.iter().find(|i| {
                let name = file(i).to_uppercase();
                name.starts_with("SIDE/") || name.starts_with("COMMON/")
            })
        };
        own.or_else(shared).or(all.first()).copied()
    }

    fn map(&self) -> Res<&Map> {
        let none = "There is no map in this file. Those of the maps have one, as TAT/TAT2.LVL.";
        self.map.as_deref().ok_or_else(|| none.into())
    }

    /// Where a thing of the map is now.
    fn matrix(&self, m: &Map, thing: &map::Thing) -> Matrix {
        let edited = self.edited.get(&m.key(&thing.id));
        edited.map_or(thing.record.matrix, |d| world::matrix(d))
    }

    fn changed(&self, thing: &map::Thing, m: &Matrix) -> Res<Changed> {
        check_placement(m)?;
        let long = |k: usize| (m[k].powi(2) + m[k + 1].powi(2) + m[k + 2].powi(2)).sqrt();
        if [0, 4, 8].into_iter().any(|k| (long(k) - 1.).abs() > 0.01) {
            return Err(format!(
                "The things of {GAME} have no scale: move or turn them."
            ));
        }
        Ok(vec![(self.map()?.key(&thing.id), world::to_bytes(m))])
    }
}

impl Index {
    fn new(files: &[File], found: Vec<Found>) -> Self {
        let mut out = Self::default();
        let small = |name: &str| name.to_lowercase();
        for (file, f) in found.into_iter().enumerate() {
            let archive = &files[file].name;
            for (name, kind, at, size, counted) in f.models {
                let named = out.model_named.entry(small(&name)).or_default();
                named.push(out.models.len());
                let skel = f.skeletons.get(&small(&name)).copied();
                out.spots.push(((file, at), skel));
                out.models.push(Model {
                    archive: archive.clone(),
                    index: out.models.len(),
                    namespace: archive.clone(),
                    name,
                    size,
                    visuals: counted.segments,
                    kind,
                });
            }
            for (name, at, header) in f.textures {
                let named = out.texture_named.entry(small(&name)).or_default();
                named.push(out.textures.len());
                out.textures.push((name, (file, at), header));
            }
            for c in f.classes {
                out.classes
                    .entry(small(&c.name))
                    .or_default()
                    .push((file, c));
            }
            for (name, model) in f.geometry {
                let all = out.geometry.entry(small(&name)).or_default();
                all.push((file, model));
            }
            out.worlds.extend(f.worlds.into_iter().map(|at| (file, at)));
            out.paths.extend(f.paths.into_iter().map(|at| (file, at)));
            let terrains = f.terrains.into_iter();
            out.terrains.extend(terrains.map(|(n, at)| (n, (file, at))));
        }
        out
    }
}

impl Guest for Swbf {
    fn game(&self) -> &'static str {
        GAME
    }

    fn short(&self) -> &'static str {
        "bf"
    }

    fn models(&self) -> &[Model] {
        &self.index.models
    }

    fn resolve(&self, name: &str) -> Option<&Model> {
        let map = self.map.as_ref();
        let ground = map.and_then(|m| m.grounds.iter().find(|g| g.0.name == name));
        ground.map(|g| &g.0).or_else(|| {
            let i = self.find(name, map.map(|m| m.file))?;
            Some(&self.index.models[i])
        })
    }

    fn mesh(&self, m: &Model) -> Res<Vec<Chunk>> {
        if m.index < self.index.models.len() {
            return self.draw(m.index);
        }
        let mut grounds = self.map()?.grounds.iter();
        let found = grounds.find(|g| g.0.index == m.index && g.0.archive == m.archive);
        let ground = found.ok_or_else(|| format!("{} is of another map.", m.name))?;
        Ok(ground.1.chunks())
    }

    fn skeleton(&self, m: &Model) -> Option<Skeleton> {
        let is_one = m.kind == ModelKind::Character && m.index < self.index.models.len();
        let bones = is_one.then(|| self.bones(m.index)).flatten()?;
        Some((*bones.skeleton).clone())
    }

    fn by_namespace(&self) -> bool {
        true
    }

    fn textures(&self) -> Vec<Listed> {
        let all = self.index.textures.iter().map(|(name, (file, _), header)| {
            let archive = self.files[*file].name.clone();
            Listed {
                name: name.clone(),
                namespace: archive.clone(),
                archive,
                header: header.clone(),
            }
        });
        all.collect()
    }

    fn texture(&self, name: &str, prefer: Option<&str>) -> Res<Texture> {
        let i = self.texture_at(name, prefer);
        let i = i.ok_or_else(|| format!("There is no texture {name}."))?;
        self.look(self.index.textures[i].1, model::texture)
    }

    fn has_texture(&self, name: &str) -> bool {
        self.index.texture_named.contains_key(&name.to_lowercase())
    }

    fn instances(&self) -> Res<Vec<Instance>> {
        let m = self.map()?;
        Ok(m.instances(&|t| self.matrix(m, t)))
    }

    fn points(&self) -> Vec<Point> {
        let Some(m) = &self.map else {
            return Vec::new();
        };
        m.points(&|t| self.matrix(m, t))
    }

    fn outlines(&self) -> Vec<Outline> {
        self.map.as_ref().map_or(Vec::new(), |m| m.outlines())
    }

    fn places(&self) -> Vec<Place> {
        let mut files: Vec<usize> = self.index.worlds.iter().map(|w| w.0).collect();
        files.dedup();
        let of = |f: usize| Place {
            id: self.files[f].name.clone(),
            about: "Map".into(),
        };
        files.into_iter().map(of).collect()
    }

    fn place(&self) -> Option<&str> {
        self.map.as_ref().map(|m| m.archive.as_str())
    }

    fn go(&self, id: &str) -> Res<Arc<dyn Guest>> {
        let id = id.replace('\\', "/");
        let file = self.file_named(&id);
        let file = file.filter(|f| self.index.worlds.iter().any(|w| w.0 == *f));
        let file = file.ok_or_else(|| format!("There is no map in {id}."))?;
        Ok(Arc::new(Self {
            map: Some(Arc::new(Map::new(self, file)?)),
            ..self.clone()
        }))
    }

    fn count(&self) -> usize {
        self.files.len()
    }

    fn file(&self, name: &str) -> Option<Arc<[u8]>> {
        if let Some(d) = self.edited.get(name) {
            return Some(d.clone());
        }
        let m = self.map.as_ref()?;
        let thing = m.things.iter().find(|t| m.key(&t.id) == name)?;
        Some(world::to_bytes(&thing.record.matrix).into())
    }

    fn with(&self, name: &str, data: Arc<[u8]>) -> Res<Arc<dyn Guest>> {
        if data.len() != 48 || self.file(name).is_none() {
            return Err(format!("{name} cannot be changed so."));
        }
        let mut out = self.clone();
        out.edited.insert(name.to_owned(), data);
        Ok(Arc::new(out))
    }

    fn edit(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let m = self.map()?;
        match text(op, "op")? {
            "moveInstance" => {
                let all = self.instances()?;
                let (_, i) = instance_of(&all, op)?;
                let thing = m.things.iter().find(|t| t.id == i.name);
                let thing = thing.filter(|_| !i.fixed).ok_or_else(|| {
                    format!("{} is the ground or the sky, and cannot be moved.", i.name)
                })?;
                let to = placement(op, &i.matrix, false)?;
                let changed = self.changed(thing, &to)?;
                Ok((format!("Move {}", i.name), changed, json!({})))
            }
            "movePoint" | "setPoint" => {
                let is_other = |key: &str| !op[key].is_null();
                if ["newName", "team", "kind"].into_iter().any(is_other) {
                    return Err(format!("The points of {GAME} can only be moved."));
                }
                let name = text(op, "name")?;
                let mut spots = m.spots.iter();
                let spot = spots
                    .find(|s| s.name.eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("There is no point {name} in {}.", m.archive))?;
                let thing = &m.things[spot.thing];
                let mut to = self.matrix(m, thing);
                to[12..15].copy_from_slice(&position(op)?);
                let mut warnings = Vec::new();
                if spot.is_post {
                    warnings.push("The regions of the command post, and where its people start, stay where they are.");
                }
                Ok((
                    format!("Move {}", spot.name),
                    self.changed(thing, &to)?,
                    json!({ "warnings": warnings }),
                ))
            }
            _ => Err(unknown(GAME, op, "moveInstance and movePoint")),
        }
    }

    fn to_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        self.make_socom2(m, t, o)
    }

    fn save(&self, names: &[String]) -> Res<Vec<Written>> {
        let mut files: BTreeMap<usize, Vec<(&str, &[u8])>> = BTreeMap::new();
        for name in names {
            let gone = || format!("{name} is not changed.");
            let (file, thing) = name.split_once(':').ok_or_else(gone)?;
            let file = self.file_named(file).ok_or_else(gone)?;
            let d = self.edited.get(name).ok_or_else(gone)?;
            files.entry(file).or_default().push((thing, d));
        }
        let mut out = Vec::new();
        for (file, all) in files {
            let map = match &self.map {
                Some(m) if m.file == file => m.clone(),
                _ => Arc::new(Map::new(self, file)?),
            };
            let mut data = self.bytes(file)?.to_vec();
            for (id, d) in all {
                let thing = map.things.iter().find(|t| t.id == id);
                let thing = thing.ok_or_else(|| format!("{id} is no longer in the map."))?;
                put(&mut data, thing.record.at, d);
            }
            let File { name, path } = &self.files[file];
            out.push(Written {
                source: path.clone(),
                place: name.clone(),
                data: data.into(),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        convert,
        fixture::Folder,
        matrix::position_of,
        scene::{Layer, Scene},
        session::Session,
        zipper::package::Package,
    };

    const MAP: &str = "TAT/TAT1.LVL";

    #[test]
    fn a_map_has_its_ground_things_and_posts() {
        let dir = Folder::new("swbf");
        let disc = sample::write(&dir);
        let s = Session::open(&disc).unwrap();
        let p = &s.package;
        assert_eq!((p.game(), p.is_zdb), (GAME, false));
        assert_eq!(s.status("x")["map"], MAP);
        assert_eq!(s.status("x")["maps"].as_array().unwrap().len(), 1);
        let all = p.instances().unwrap();
        let what: Vec<_> = all.iter().map(|i| (i.name.as_str(), i.fixed)).collect();
        let expected = [
            ("terrain Dunes", true),
            ("crate1", false),
            ("big_crate#1", false),
            ("dunes_sky", true),
        ];
        assert_eq!(what, expected);
        assert_eq!(all[1].model, "crate");

        let ground = p.mesh(p.resolve("terrain Dunes").unwrap()).unwrap();
        assert_eq!(ground.len(), 2);
        // 31 by 31 squares, without the first patch's 64 and the last's 49 (its last row and column are at the edge).
        assert_eq!(ground[0].triangles.len(), (31 * 31 - 64 - 49) * 2);
        assert_eq!(ground[0].positions[0], [-128., 2., -120.]);
        assert_eq!(ground[0].positions[20], [32., 6., -120.]);
        assert_eq!(ground[0].uvs[2], [1., 0.]);
        assert_eq!(
            ground[0].colors.as_ref().unwrap()[0],
            [0x80, 0x80, 0x40, 0x80]
        );
        assert_eq!(ground[1].positions[1][1], 2.);
        assert_eq!(ground[1].triangles, [[0, 1, 2]]);

        let mesh = p.mesh(p.resolve("crate").unwrap()).unwrap();
        assert_eq!(mesh[0].triangles, [[0, 1, 2], [2, 1, 3]]);
        assert!((mesh[0].positions[3][1] - 2.).abs() < 1e-3);
        assert_eq!((mesh[0].uvs[0], mesh[0].uvs[3]), ([0., 0.], [1., 1.]));
        assert_eq!(mesh[0].colors.as_ref().unwrap()[0], [127, 127, 0, 127]);

        // A texture of the map's own file comes before one of the same name.
        let of = |file: &str| p.texture("sand", Some(file)).unwrap().0;
        assert_eq!(of(MAP).rgba[4..8], [200, 180, 90, 255]);
        assert_eq!(of("SIDE/REP.LVL").rgba[4..8], [1, 2, 3, 255]);
        assert_eq!(p.texture_list().len(), 3);

        let scene = Scene::build(p, None).unwrap();
        let count = |l: Layer| scene.items.iter().filter(|i| i.layer == l).count();
        assert_eq!(
            [Layer::World, Layer::Props, Layer::Sky, Layer::Points].map(count),
            [1, 2, 1, 2]
        );
        let points = p.points();
        assert_eq!((points[0].name.as_str(), points[0].team), ("Palace", 1));
        assert_eq!(
            (points[1].name.as_str(), points[1].x),
            ("vehicles Palace", 30.)
        );
        let lines = p.guest.as_ref().unwrap().outlines();
        let about: Vec<_> = lines.iter().map(|o| o.about.as_str()).collect();
        assert_eq!(
            about,
            [
                "Where people start of Palace",
                "The edge of the map",
                "Where to stand to take it of Palace"
            ]
        );
        assert_eq!((lines[1].lines[0].len(), lines[2].lines.len()), (4, 6));
        assert_eq!(
            s.map_scene(&json!({})).unwrap()["outlines"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn a_soldier_goes_to_socom_2() {
        let dir = Folder::new("swbf-people");
        let p = Package::open(&sample::write(&dir)).unwrap();
        let of = |k: ModelKind| p.models().iter().find(|m| m.kind == k).unwrap();
        let clone = of(ModelKind::Character);
        let mesh = p.mesh(clone).unwrap();
        let skin = mesh[0].skin.as_ref().unwrap();
        let bones = &skin.skeleton.bones;
        assert_eq!(
            (bones[0].name.as_str(), bones[1].parent),
            ("bone_pelvis", Some(0))
        );
        assert_eq!(position_of(&bones[1].world), [0., 1.5, 0.]);
        assert_eq!([0, 2].map(|v| skin.most(v)), ["bone_pelvis", "bone_head"]);
        assert!((mesh[0].positions[2][1] - 3.5).abs() < 1e-3);
        let run = convert::sample::run(&dir);
        for k in [ModelKind::Weapon, ModelKind::Prop, ModelKind::Character] {
            let m = of(k);
            let o = convert::options(&p, m, &json!({}));
            let made = convert::export(&p, m, &o, Some(&run)).unwrap();
            assert_eq!((made.kind, made.triangles), (k.name(), 2), "{}", m.name);
        }
        let o = convert::options(&p, clone, &json!({ "clips": ["walk"] }));
        assert!(convert::export(&p, clone, &o, Some(&run)).is_err());
    }

    #[test]
    fn things_and_posts_are_moved() {
        let dir = Folder::new("swbf-edits");
        let disc = sample::write(&dir);
        let file = disc.join("DATA/_LVL_PS2").join(MAP);
        let before = std::fs::read(&file).unwrap();
        // The file alone has the map too.
        let mut s = Session::open(&file).unwrap();
        assert!(s.package.is_zdb);
        s.edit(&json!({ "op": "moveInstance", "instance": "crate1", "position": [1, 2, 3], "yaw": 90 }))
            .unwrap();
        let op = json!({ "op": "movePoint", "name": "palace", "position": [4, 5, 6] });
        s.edit(&op).unwrap();
        for bad in [
            json!({ "op": "moveInstance", "placedIndex": 0, "position": [0, 0, 0] }),
            json!({ "op": "moveInstance", "placedIndex": 1, "scale": 2 }),
            json!({ "op": "movePoint", "name": "none", "position": [0, 0, 0] }),
            json!({ "op": "setPoint", "name": "Palace", "team": 2 }),
            json!({ "op": "addPoint", "name": "x" }),
        ] {
            assert!(s.edit(&bad).is_err(), "{bad}");
        }
        assert_eq!(s.dirty().len(), 2);
        s.save(None).unwrap();
        let t = Session::open(&disc).unwrap();
        let i = &t.package.instances().unwrap()[1];
        assert_eq!(position_of(&i.matrix), [1., 2., 3.]);
        assert!((i.matrix[2] + 1.).abs() < 1e-6);
        assert_eq!(t.package.points()[0].x, 4.);
        while s.undo().is_ok() {}
        s.save(None).unwrap();
        assert!(std::fs::read(&file).unwrap() == before);
    }
}
