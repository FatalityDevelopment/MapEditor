//! A location of Combined Assault (`RUN/<hash>.ZAR`, an archive of archives, or one of those), or a map's folder of a
//! Fireteam Bravo: the libraries of what is in it, the islands with what they place, and its missions.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use serde_json::Value;

use crate::{
    Res,
    bytes::{latin1, u32},
    convert::{
        Made,
        socom2::{Options, Templates},
    },
    guest::{self, Guest, Listed, Place, Written},
    matrix::{IDENTITY, Matrix, Vec3, apply, multiply, position_of},
    store,
    zipper::{
        character::{self, Bone, Skeleton},
        edits::Changed,
        geo::{At, Instance, Kind},
        model::{Chunk, Unit},
        motion::Clip,
        package::{Model, ModelKind},
        points::Point,
        texture::Texture,
        zdb::Archive,
    },
};

use super::{
    clips, ge,
    library::{Library, Node, texture_name},
    names,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Game {
    /// SOCOM 3 and Combined Assault.
    Ca,
    /// Fireteam Bravo.
    First,
    /// Fireteam Bravo 2.
    Second,
}

pub struct Resource {
    /// The archive it is in, by its path in the location, and its name there.
    pub file: String,
    pub name: String,
    pub tag: String,
    version: u32,
    pub data: Arc<[u8]>,
    /// What edits call it.
    pub id: String,
    /// Its archive among those the package was read from, and its place in it; none for what is only looked at.
    slot: Option<(usize, usize)>,
}

/// An archive resources were read from: a file, or an entry of one.
struct Container {
    path: PathBuf,
    entry: Option<usize>,
}

pub(super) struct Shelf {
    resource: usize,
    /// What models of it have for their archive: the file and the resource.
    archive: String,
    pub(super) name: String,
    pub(super) library: Library,
    unit: Unit,
}

/// A mission of the location.
#[derive(Clone)]
pub struct Mission {
    pub id: String,
    file: String,
    /// `SP`, `MP`, `IA` (instant action), `TR` (training).
    pub kind: String,
    /// The letters after its number: `DEM`, `SUP`.
    pub mode: String,
}

/// Something of an island as it is placed.
struct Placed {
    shelf: usize,
    /// The node or the record that has its place, and what that place is under.
    from: From,
    above: Matrix,
}

#[derive(Clone, Copy, PartialEq)]
enum From {
    Node(usize),
    Record(usize),
    /// Part of the island, or of something with several parts.
    Fixed,
}

#[derive(Default)]
struct Scenery {
    instances: Vec<Instance>,
    placed: Vec<Placed>,
    /// The mesh objects that are placed, as models.
    pieces: HashMap<String, Model>,
}

type Meshes = Arc<Mutex<HashMap<(usize, usize), Arc<Vec<Chunk>>>>>;

#[derive(Clone)]
pub struct Ca {
    source: PathBuf,
    pub game: Game,
    containers: Arc<Vec<Container>>,
    pub resources: Vec<Arc<Resource>>,
    pub(super) shelves: Vec<Arc<Shelf>>,
    /// Names a package that was converted says itself.
    names: Arc<HashMap<u32, String>>,
    models: Arc<Vec<Model>>,
    /// Where each texture is, by its hash.
    textures: Arc<BTreeMap<u32, Vec<(usize, usize)>>>,
    /// The mesh objects as they are by themselves, which no edit here changes.
    meshes: Meshes,
    missions: Arc<Vec<Mission>>,
    pub mission: Option<String>,
    scenery: OnceLock<Arc<Scenery>>,
}

/// Clouds and suns of the PSP's maps are higher than this.
const SKY: f32 = 1000.;
/// Records this far outside their island are put away, not placed.
const AWAY: f32 = 1000.;
/// Parts of the front end that are kept as islands.
const SCREENS: [&str; 5] = [
    "OCN_2.src",
    "RoundComplete.src",
    "GameComplete.src",
    "UIPostMission.src",
    "CommonUIFrame.src",
];
/// What a package made from SOCOM II's keeps its names in.
pub const NAMES: &str = "NAMS";

/// The version of an archive that holds resources; none for other files.
fn version(d: &[u8]) -> Option<u32> {
    let is = u32(d, 0) == Ok(0xC8) && u32(d, 4) == Ok(0x58);
    is.then(|| u32(d, 8).unwrap_or(0))
}

/// `ISLE` from the number it is stored as.
fn tag_name(tag: u32) -> String {
    latin1(&tag.to_le_bytes())
}

fn stem(name: &str) -> &str {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name.rsplit_once('.').map_or(name, |n| n.0)
}

fn last(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// What the archive of a location is called on the disc.
pub fn archive_name(location: &str) -> String {
    let path = format!("RUN\\{}", location.to_uppercase());
    format!("{:08X}.ZAR", names::hash(&path))
}

/// The locations whose archives are in a disc's `RUN` folder: the archives' names and the locations'.
pub fn locations(run: &Path) -> BTreeMap<String, String> {
    let read = || -> Option<BTreeMap<String, String>> {
        let d = store::read(&run.join("GLOBAL.ZDB")).ok()?;
        version(&d)?;
        let there: HashSet<String> = store::list(run)
            .ok()?
            .into_iter()
            .map(|i| i.name.to_uppercase())
            .collect();
        let mut out = BTreeMap::new();
        let all = Archive::parse(&d).ok()?;
        for e in all.entries.iter().filter(|e| tag_name(e.tag) == "MSNl") {
            let text: String = e.data().iter().map(|b| *b as char).collect();
            for piece in text.split("RUN\\").skip(1) {
                let Some((name, _)) = piece.split_once('\\') else {
                    continue;
                };
                let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
                let archive = archive_name(name);
                if !name.is_empty() && name.bytes().all(plain) && there.contains(&archive) {
                    out.insert(archive, name.to_owned());
                }
            }
        }
        Some(out)
    };
    read().unwrap_or_default()
}

/// The archives of a PSP map's folder.
fn psp_files(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = store::list(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_folder && i.name.to_lowercase().ends_with(".zdb"))
        .map(|i| dir.join(i.name))
        .filter(|p| store::read_part(p, 0, 12).is_ok_and(|d| version(&d).is_some_and(|v| v >= 7)))
        .collect();
    all.sort_by_key(|p| p.to_string_lossy().to_uppercase());
    all
}

impl Ca {
    /// Opens a location's archive, one of the archives in it, or a PSP map's folder or a file of it. None when the
    /// path is of another game.
    pub fn open(path: &Path) -> Res<Option<Self>> {
        if !store::is_file(path) && !store::is_folder(path) {
            return Self::open_named(path);
        }
        if store::is_folder(path) {
            let files = psp_files(path);
            return if files.is_empty() {
                Ok(None)
            } else {
                Self::open_psp(path, path, files).map(Some)
            };
        }
        let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
        let head = store::read_part(path, 0, 12).map_err(fail)?;
        let is_zar = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zar"));
        let v = version(&head);
        if v.is_none() && !(is_zar && u32(&head, 0) == Ok(0xFC)) {
            return Ok(None);
        }
        let dir = path.parent().unwrap_or(path);
        if v.is_some_and(|v| v >= 7) {
            let mut files = psp_files(dir);
            if !files.iter().any(|f| f == path) {
                files = vec![path.to_owned()];
            }
            return Self::open_psp(path, dir, files).map(Some);
        }
        let data = store::read(path).map_err(fail)?;
        let mut out = Reading::default();
        if v.is_some() {
            out.add(last(&path.to_string_lossy()), &data, Some((path, None)))?;
        } else {
            let all = Archive::parse(&data)?;
            if all.entries.iter().all(|e| version(e.data()).is_none()) {
                return Ok(None);
            }
            // The weapons are not in the locations' archives.
            if let Ok(d) = store::read(&dir.join("GLOBAL.ZDB"))
                && version(&d).is_some()
            {
                out.add("GLOBAL.ZDB", &d, None)?;
            }
            for (i, e) in all.entries.iter().enumerate() {
                if version(e.data()).is_some() {
                    out.add(&e.path, e.data(), Some((path, Some(i))))?;
                }
            }
        }
        Self::new(path, Game::Ca, out).map(Some)
    }

    /// Opens `RUN/WHARF`, a location by its name, which its archive is not called, or `RUN/WHARF/SP422.ZDB`, a
    /// mission of it.
    fn open_named(path: &Path) -> Res<Option<Self>> {
        let archive = |p: &Path| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            let file = p.parent()?.join(archive_name(&name));
            store::is_file(&file).then_some(file)
        };
        if let Some(file) = archive(path) {
            return Self::open(&file);
        }
        let Some(file) = path.parent().and_then(archive) else {
            return Ok(None);
        };
        let Some(mut p) = Self::open(&file)? else {
            return Ok(None);
        };
        let id = stem(&path.to_string_lossy()).to_uppercase();
        if !p.missions.iter().any(|m| m.id == id) {
            return Err(format!("There is no mission {id} here."));
        }
        p.mission = Some(id);
        Ok(Some(p))
    }

    fn open_psp(path: &Path, dir: &Path, mut files: Vec<PathBuf>) -> Res<Self> {
        // The weapons are in the folder above.
        let global = dir.parent().map(|run| run.join("GLOBAL.ZDB"));
        if let Some(global) = global.filter(|g| files.len() > 1 && store::is_file(g)) {
            let head = store::read_part(&global, 0, 12).unwrap_or_default();
            if version(&head).is_some_and(|v| v >= 7) {
                files.push(global);
            }
        }
        let mut out = Reading {
            once: true,
            ..Reading::default()
        };
        for f in &files {
            let d = store::read(f).map_err(|e| format!("{} cannot be read: {e}", f.display()))?;
            out.add(last(&f.to_string_lossy()), &d, Some((f, None)))?;
        }
        let old = |r: &Arc<Resource>| match r.tag.as_str() {
            "ISLE" => r.version < 70,
            "ASST" => r.version < 59,
            _ => false,
        };
        let game = if out.resources.iter().any(old) {
            Game::First
        } else {
            Game::Second
        };
        Self::new(path, game, out)
    }

    fn new(path: &Path, game: Game, read: Reading) -> Res<Self> {
        let mut out = Self {
            source: path.to_owned(),
            game,
            containers: Arc::new(read.containers),
            resources: read.resources,
            shelves: Vec::new(),
            names: Arc::default(),
            models: Arc::default(),
            textures: Arc::default(),
            meshes: Arc::default(),
            missions: Arc::default(),
            mission: None,
            scenery: OnceLock::new(),
        };
        let mut known = HashMap::new();
        for r in out.resources.iter().filter(|r| r.tag == NAMES) {
            for name in latin1(&r.data).lines().map(str::trim) {
                known.insert(names::hash(name), name.to_owned());
            }
        }
        out.names = Arc::new(known);
        for i in 0..out.resources.len() {
            out.shelves.extend(out.shelve(i));
        }
        out.models = Arc::new(out.list_models());
        let mut textures: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
        for (i, s) in out.shelves.iter().enumerate() {
            for t in s.library.textures() {
                let all = textures.entry(s.library.texture_hash(t)).or_default();
                all.push((i, t));
            }
        }
        out.textures = Arc::new(textures);
        out.missions = Arc::new(out.list_missions());
        out.mission = out.missions.first().map(|m| m.id.clone());
        Ok(out)
    }

    pub fn is_psp(&self) -> bool {
        self.game != Game::Ca
    }

    /// The libraries of a resource.
    fn shelve(&self, resource: usize) -> Vec<Arc<Shelf>> {
        let r = &self.resources[resource];
        if r.tag != "ISLE" && r.tag != "ASST" {
            return Vec::new();
        }
        let Some(library) = Library::new(r.data.clone(), self.is_psp()) else {
            return Vec::new();
        };
        let lower = r.name.to_lowercase();
        let nested = library.nested();
        let shelf = |library: Library, second: bool| {
            let name = format!("{}{}", r.name, if second { "#2" } else { "" });
            // Weapons say their size themselves, as do models converted from SOCOM II's that did.
            let own = second && lower.starts_with("global_assets")
                || lower.starts_with("weap_")
                || lower.starts_with("scl_");
            Arc::new(Shelf {
                resource,
                archive: format!("{}|{name}", last(&r.file)),
                name,
                library,
                unit: if own {
                    Unit::Normalised
                } else {
                    Unit::Sixteenth
                },
            })
        };
        let mut out = vec![shelf(library, false)];
        out.extend(nested.map(|l| shelf(l, true)));
        out
    }

    pub fn known(&self, hash: u32) -> Option<&str> {
        self.names.get(&hash).map(String::as_str)
    }

    fn bone(&self, hash: u32) -> String {
        self.known(hash)
            .map_or_else(|| names::bone(hash), str::to_owned)
    }

    fn is_island(&self, shelf: usize) -> bool {
        self.resources[self.shelves[shelf].resource].tag == "ISLE"
    }

    // -- models

    fn list_models(&self) -> Vec<Model> {
        let mut out = Vec::new();
        for (i, s) in self.shelves.iter().enumerate() {
            let r = &self.resources[s.resource];
            let lower = s.name.to_lowercase();
            let island = self.is_island(i);
            let screen = SCREENS.iter().any(|n| n.eq_ignore_ascii_case(&r.name))
                || r.file.to_uppercase().replace('/', "\\").contains("\\UI\\");
            let own = stem(&r.name);
            let models = s.library.models();
            let sizes: Vec<usize> = models.iter().map(|m| s.library.nodes(*m).len()).collect();
            // The one with the most nodes is the world, the others are what it is strewn with.
            let most = sizes.iter().max().copied();
            let world = sizes
                .iter()
                .position(|n| Some(*n) == most)
                .filter(|_| island);
            for (n, (at, nodes)) in models.iter().zip(sizes).enumerate() {
                let hash = s.library.hash_of(*at);
                let kind = match () {
                    _ if world == Some(n) && screen => ModelKind::Library,
                    _ if world == Some(n) => ModelKind::World,
                    _ if island => ModelKind::Prop,
                    _ if s.name.ends_with("#2") || lower.starts_with("weap_") => ModelKind::Weapon,
                    _ if lower == "clib" => ModelKind::Character,
                    _ if lower.contains("sky") => ModelKind::Sky,
                    _ => ModelKind::Prop,
                };
                let name = match self.known(hash) {
                    _ if world == Some(n) => own.to_owned(),
                    Some(name) => name.to_owned(),
                    None if kind == ModelKind::Weapon => weapon_name(&s.library, *at),
                    None => format!("{own}_{hash:08x}"),
                };
                out.push(self.model(i, *at, name, nodes, kind));
            }
            // Islands of the PSP's games place mesh objects, not models.
            if self.is_psp() && island {
                let objects = s.library.scattered().into_iter().map(|x| x.what);
                for o in objects.collect::<BTreeSet<_>>() {
                    out.push(self.model(i, o, piece_name(own, o), 1, ModelKind::Prop));
                }
            }
        }
        out
    }

    fn model(
        &self,
        shelf: usize,
        at: usize,
        name: String,
        visuals: usize,
        kind: ModelKind,
    ) -> Model {
        let s = &self.shelves[shelf];
        Model {
            archive: s.archive.clone(),
            index: at,
            namespace: last(&self.resources[s.resource].file).to_owned(),
            name,
            size: 0,
            visuals,
            kind,
        }
    }

    pub(super) fn shelf_of(&self, m: &Model) -> Res<usize> {
        let found = self.shelves.iter().position(|s| s.archive == m.archive);
        found.ok_or_else(|| format!("The package has no {}.", m.archive))
    }

    /// A mesh object by itself.
    pub(super) fn object(&self, shelf: usize, object: usize) -> Arc<Vec<Chunk>> {
        let key = (shelf, object);
        if let Some(known) = self.meshes.lock().unwrap().get(&key) {
            return known.clone();
        }
        let s = &self.shelves[shelf];
        let name = format!("obj_{object:x}");
        let made = Arc::new(s.library.chunks(object, &IDENTITY, &name, s.unit));
        self.meshes.lock().unwrap().insert(key, made.clone());
        made
    }

    /// The objects of a node that are drawn: all but copies of others with less detail.
    pub(super) fn drawn(&self, shelf: usize, node: &Node) -> Vec<usize> {
        let l = &self.shelves[shelf].library;
        let mut all = node.objects.clone();
        all.retain(|o| l.is_mesh(*o));
        if all.len() < 2 {
            return all;
        }
        let looks: Vec<(usize, Look)> = all
            .iter()
            .map(|o| (*o, Look::of(&[&self.object(shelf, *o)])))
            .filter(|(_, l)| l.triangles > 0)
            .collect();
        let is_copy = |a: usize| {
            let mut others = looks.iter().enumerate().filter(|(b, _)| *b != a);
            others.any(|(_, b)| looks[a].1.is_copy_of(&b.1))
        };
        let kept = (0..looks.len()).filter(|i| !is_copy(*i));
        kept.map(|i| looks[i].0).collect()
    }

    /// The nodes of a prop or a weapon the game draws only from afar, and the hulls round them.
    pub(super) fn far(&self, shelf: usize, nodes: &[Node]) -> HashSet<usize> {
        let l = &self.shelves[shelf].library;
        let mut looks = Vec::new();
        for n in nodes {
            let all: Vec<_> = self
                .drawn(shelf, n)
                .into_iter()
                .map(|o| self.object(shelf, o))
                .collect();
            let look = Look::of(&all.iter().map(|c| &**c).collect::<Vec<_>>());
            if look.triangles > 0 {
                looks.push((n.at, look));
            }
        }
        let mut out = HashSet::new();
        let Some(whole) = looks.iter().rev().max_by_key(|l| l.1.triangles) else {
            return out;
        };
        if looks.len() < 2 {
            return out;
        }
        let whole = whole.1.size;
        let texels = |name: &str| {
            let mut all = l.textures().into_iter();
            let record = all.find(|t| texture_name(l.texture_hash(*t)) == name)?;
            let v = l.tex0(record)?;
            Some((1u64 << (v >> 26 & 0xF)) * (1 << (v >> 30 & 0xF)))
        };
        for (i, (at, a)) in looks.iter().enumerate() {
            let hull = a.textures.len() == 1
                && (0..3).all(|k| a.size[k] >= 0.5 * whole[k])
                && a.textures
                    .iter()
                    .all(|t| texels(t).is_some_and(|n| n <= 256));
            let mut others = looks.iter().enumerate().filter(|(j, _)| *j != i);
            let copy = a.triangles >= 10 && others.any(|(_, b)| a.is_copy_of(&b.1));
            if hull || copy {
                out.insert(*at);
            }
        }
        out
    }

    fn skeleton_of(&self, nodes: &[Node]) -> Skeleton {
        let bones = nodes.iter().enumerate().map(|(i, n)| Bone {
            name: self.bone(n.hash),
            id: Some(i as i32),
            parent: n.parent,
            local: n.local,
            world: n.world,
        });
        Skeleton {
            bones: bones.collect(),
        }
    }

    /// The model of a kind that has this hash for a name.
    pub fn by_hash(&self, hash: u32, kind: ModelKind) -> Option<&Model> {
        self.models.iter().find(|m| {
            hash != 0
                && m.kind == kind
                && self
                    .shelf_of(m)
                    .is_ok_and(|s| self.shelves[s].library.hash_of(m.index) == hash)
        })
    }

    /// The weapons' models by their hashes.
    pub fn weapon_models(&self) -> HashMap<u32, String> {
        let all = self.models.iter().filter(|m| m.kind == ModelKind::Weapon);
        let mut out = HashMap::new();
        for m in all {
            if let Ok(s) = self.shelf_of(m) {
                let hash = self.shelves[s].library.hash_of(m.index);
                out.entry(hash).or_insert_with(|| m.name.clone());
            }
        }
        out
    }

    /// The model of a vehicle or a turret: the largest in the library its kind is the hash of.
    pub fn vehicle(&self, kind: u32) -> Option<&Model> {
        let mut shelves = self.shelves.iter();
        let shelf = shelves.find(|s| names::hash(stem(&s.name)) == kind)?;
        let all = self.models.iter().filter(|m| m.archive == shelf.archive);
        let room = |m: &&Model| {
            let chunks = self.mesh(m).unwrap_or_default();
            let look = Look::of(&[&chunks]);
            look.size.iter().map(|s| s.max(1.)).product::<f32>() * (look.triangles > 0) as u8 as f32
        };
        all.map(|m| (room(&m), m))
            .filter(|(room, _)| *room > 0.)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, m)| m)
    }

    // -- the map

    fn scenery(&self) -> &Scenery {
        self.scenery.get_or_init(|| Arc::new(self.place_all()))
    }

    fn place_all(&self) -> Scenery {
        let mut out = Scenery::default();
        for m in self.models.iter().filter(|m| m.kind == ModelKind::World) {
            if let Ok(shelf) = self.shelf_of(m) {
                self.place_island(shelf, m, &mut out);
            }
        }
        for (i, x) in out.instances.iter_mut().enumerate() {
            x.at = At::Placed(i);
        }
        out
    }

    fn place_island(&self, shelf: usize, world: &Model, out: &mut Scenery) {
        let l = &self.shelves[shelf].library;
        let first = out.instances.len();
        let mut add = |name: String, object: usize, matrix: Matrix, sky: bool, placed: Placed| {
            let mut model = piece_name(&world.name, object);
            // Two islands of the same name.
            while out
                .pieces
                .get(&model)
                .is_some_and(|m| m.archive != world.archive)
            {
                model.push('~');
            }
            out.pieces
                .entry(model.clone())
                .or_insert_with(|| self.model(shelf, object, model.clone(), 1, ModelKind::World));
            out.instances.push(Instance {
                kind: if sky { Kind::Sky } else { Kind::Model },
                model,
                path: format!("/{name}"),
                name,
                matrix,
                at: At::Placed(0),
                resolved: true,
                fixed: placed.from == From::Fixed,
            });
            out.placed.push(placed);
        };
        let mut used = HashSet::new();
        let nodes = l.nodes(world.index);
        let mut times: HashMap<String, usize> = HashMap::new();
        for n in &nodes {
            for object in self.drawn(shelf, n) {
                let mut name = format!("{}/{:08x}", world.name, n.hash);
                let count = times.entry(name.clone()).or_default();
                *count += 1;
                if *count > 1 {
                    name = format!("{name}~{}", *count - 1);
                }
                used.insert(object);
                let placed = Placed {
                    shelf,
                    from: From::Node(n.at),
                    above: n.parent.map_or(IDENTITY, |p| nodes[p].world),
                };
                add(name, object, n.world, false, placed);
            }
        }
        let (min, max) = self.bounds_of(l, world.index);
        let away = |m: &Matrix| {
            let p = position_of(m);
            (0..3).any(|k| p[k] < min[k] - AWAY || p[k] > max[k] + AWAY)
        };
        let mut parts: HashMap<usize, Vec<(Matrix, usize)>> = HashMap::new();
        for x in l.scattered() {
            if away(&x.matrix) || x.what == world.index {
                continue;
            }
            let name = format!("{}/inst_{:x}", world.name, x.at);
            if l.psp {
                used.insert(x.what);
                let placed = Placed {
                    shelf,
                    from: From::Record(x.at),
                    above: IDENTITY,
                };
                add(name, x.what, x.matrix, x.matrix[13] > SKY, placed);
                continue;
            }
            let parts = parts.entry(x.what).or_insert_with(|| {
                let nodes = l.nodes(x.what);
                let far = self.far(shelf, &nodes);
                let near = nodes.iter().filter(|n| !far.contains(&n.at));
                near.flat_map(|n| self.drawn(shelf, n).into_iter().map(|o| (n.world, o)))
                    .collect()
            });
            for (i, (at, object)) in parts.iter().enumerate() {
                let name = match i {
                    0 => name.clone(),
                    _ => format!("{name}~{i}"),
                };
                let placed = Placed {
                    shelf,
                    from: From::Fixed,
                    above: x.matrix,
                };
                add(name, *object, multiply(&x.matrix, at), false, placed);
            }
        }
        if !l.psp {
            return;
        }
        // Most of a PSP island is in objects nothing places: they are where their vertices say.
        for m in self.models.iter().filter(|m| m.archive == world.archive) {
            if l.models().contains(&m.index) {
                used.extend(l.nodes(m.index).into_iter().flat_map(|n| n.objects));
            }
        }
        for object in l.objects() {
            if used.contains(&object) || !l.is_mesh(object) || self.object(shelf, object).is_empty()
            {
                continue;
            }
            let placed = Placed {
                shelf,
                from: From::Fixed,
                above: IDENTITY,
            };
            let name = format!("{}/obj_{object:x}", world.name);
            add(name, object, IDENTITY, false, placed);
        }
        self.find_sky(shelf, out, first);
    }

    /// Domes that are round nearly all of an island, and what is high above it, are its sky. Those that are placed
    /// and those that are where they are are told apart: one game has its domes among the first, one among the others.
    fn find_sky(&self, shelf: usize, out: &mut Scenery, first: usize) {
        let is_free = |p: &Placed| p.from == From::Fixed;
        for free in [false, true] {
            let mine: Vec<(usize, [Vec3; 2])> = (first..out.instances.len())
                .filter(|i| is_free(&out.placed[*i]) == free)
                .map(|i| {
                    let x = &out.instances[i];
                    let object = out.pieces[&x.model].index;
                    (i, box_of(&[&self.object(shelf, object)], &x.matrix))
                })
                .collect();
            let round = |a: &[Vec3; 2], b: &[Vec3; 2]| {
                [0, 2]
                    .into_iter()
                    .all(|k| a[0][k] < b[0][k] && a[1][k] > b[1][k])
            };
            let few = if free { 2 } else { 3 };
            for (i, own) in &mine {
                let count = mine.iter().filter(|b| round(own, &b.1)).count();
                let dome = mine.len() > few && count + few >= mine.len();
                let is_record = matches!(out.placed[*i].from, From::Record(_));
                if !is_record && (dome || own[0][1] > SKY) {
                    out.instances[*i].kind = Kind::Sky;
                }
            }
        }
    }

    /// The box in a world's root, or one without end.
    fn bounds_of(&self, l: &Library, root: usize) -> (Vec3, Vec3) {
        let at = root + if l.psp { 0xB4 } else { 0xB0 };
        let v = |at: usize| [0, 4, 8].map(|k| l.f32(at + k));
        let (min, max) = (v(at), v(at + 12));
        if (0..3).all(|k| min[k].is_finite() && max[k].is_finite() && min[k] <= max[k]) {
            (min, max)
        } else {
            ([f32::NEG_INFINITY; 3], [f32::INFINITY; 3])
        }
    }

    /// Moves a node or a record of an island to where `to` makes its place.
    pub fn move_instance(
        &self,
        index: usize,
        to: impl Fn(&Matrix) -> Res<Matrix>,
    ) -> Res<(String, Vec<u8>)> {
        let s = self.scenery();
        let (x, placed) = (&s.instances[index], &s.placed[index]);
        let r = &self.resources[self.shelves[placed.shelf].resource];
        let now = x.matrix;
        let m = to(&now)?;
        guest::check_placement(&m)?;
        let mut d = r.data.to_vec();
        let (at, stored) = match placed.from {
            From::Fixed if self.is_psp() => {
                return Err(format!(
                    "{} is part of the island and cannot be moved.",
                    x.name
                ));
            }
            From::Fixed => {
                return Err(format!(
                    "{} is one of the things strewn over the island. Only the island's own parts can be moved.",
                    x.name
                ));
            }
            From::Record(at) => (at, m),
            From::Node(at) => {
                let above = crate::matrix::inverse(&placed.above)
                    .ok_or("What it is under is flattened, so it has no place of its own.")?;
                (at + 0x10, multiply(&above, &m))
            }
        };
        // One that is only moved keeps its axes as they were, to the last digit.
        let range = if m[..12] == now[..12] { 12..15 } else { 0..16 };
        for k in range {
            crate::bytes::put_f32(&mut d, at + k * 4, stored[k]);
        }
        Ok((r.id.clone(), d))
    }

    // -- missions

    fn list_missions(&self) -> Vec<Mission> {
        let dir = if store::is_folder(&self.source) {
            Some(self.source.as_path())
        } else {
            self.source.parent()
        };
        let folder = dir.and_then(|d| d.file_name()).unwrap_or_default();
        let folder = folder.to_string_lossy().to_uppercase();
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let mut out: Vec<Mission> = Vec::new();
        for r in self.resources.iter().filter(|r| r.tag == "AIMm") {
            let id = stem(&r.file).to_uppercase();
            if out.iter().any(|m| m.id == id) {
                continue;
            }
            let after = |s: &str| {
                let rest = s.trim_start_matches(|c: char| c.is_ascii_digit());
                (rest.len() < s.len()).then(|| rest.to_owned())
            };
            let letters = |s: &str| s.bytes().all(|b| b.is_ascii_uppercase());
            let (kind, mode) = match self.game {
                Game::Ca => {
                    let start = id.get(..2).unwrap_or_default();
                    match after(id.get(2..).unwrap_or_default()) {
                        Some(mode)
                            if ["SP", "MP", "IA", "TR"].contains(&start) && letters(&mode) =>
                        {
                            (start.to_owned(), mode)
                        }
                        _ => ("other".to_owned(), String::new()),
                    }
                }
                Game::First => {
                    let number = id.strip_prefix('P').unwrap_or_default();
                    let mode = after(number.strip_prefix('M').unwrap_or(number));
                    let mode = mode.map(|m| m.trim_start_matches('_').to_owned());
                    let kind = if folder.starts_with("MP_") {
                        "MP"
                    } else {
                        "SP"
                    };
                    let mode = mode.filter(|m| letters(m)).unwrap_or_default();
                    (kind.to_owned(), mode)
                }
                Game::Second => {
                    let single = folder.rsplit_once("_SP").is_some_and(|(_, n)| digits(n));
                    ((if single { "SP" } else { "MP" }).to_owned(), String::new())
                }
            };
            out.push(Mission {
                id,
                file: r.file.clone(),
                kind,
                mode,
            });
        }
        let rank = |kind: &str| ["SP", "IA", "MP", "TR"].iter().position(|k| *k == kind);
        out.sort_by_key(|m| (rank(&m.kind).unwrap_or(4), m.id.clone()));
        out
    }

    pub fn mission_info(&self) -> Option<&Mission> {
        let id = self.mission.as_ref()?;
        self.missions.iter().find(|m| m.id == *id)
    }

    /// The chosen mission's resource of a kind.
    pub fn of_mission(&self, tag: &str) -> Option<&Arc<Resource>> {
        let file = &self.mission_info()?.file;
        let mut all = self.resources.iter();
        all.find(|r| r.tag == tag && r.file == *file)
    }

    /// A resource all missions share.
    pub fn of_global(&self, tag: &str) -> Option<&Arc<Resource>> {
        let mut all = self.resources.iter();
        all.find(|r| r.tag == tag && last(&r.file).eq_ignore_ascii_case("GLOBAL.ZDB"))
    }

    fn position(&self, id: &str) -> Res<usize> {
        let found = self.resources.iter().position(|r| r.id == id);
        found.ok_or_else(|| format!("The package has no {id}."))
    }
}

/// The resources of the archives as they are read.
#[derive(Default)]
struct Reading {
    containers: Vec<Container>,
    resources: Vec<Arc<Resource>>,
    ids: HashSet<String>,
    /// Libraries that are in several of the files are read from the first.
    once: bool,
    seen: HashSet<(String, String, usize)>,
}

impl Reading {
    fn add(&mut self, file: &str, d: &[u8], from: Option<(&Path, Option<usize>)>) -> Res<()> {
        let all = Archive::parse(d).map_err(|e| format!("{file}: {e}"))?;
        let container = self.containers.len();
        if let Some((path, entry)) = from {
            self.containers.push(Container {
                path: path.to_owned(),
                entry,
            });
        }
        for (i, e) in all.entries.iter().enumerate() {
            let tag = tag_name(e.tag);
            if tag == "DEP_" {
                continue;
            }
            let is_library = tag == "ASST" || tag == "ISLE";
            let key = (tag.clone(), e.path.clone(), e.data().len());
            if self.once && is_library && !self.seen.insert(key) {
                continue;
            }
            let plain = format!("{file}/{} [{tag}]", e.path);
            let mut ids = (1..).map(|n| match n {
                1 => plain.clone(),
                _ => format!("{plain} ({n})"),
            });
            let id = ids.find(|id| !self.ids.contains(id)).expect("one is free");
            self.ids.insert(id.clone());
            self.resources.push(Arc::new(Resource {
                file: file.to_owned(),
                name: e.path.clone(),
                tag,
                version: e.version,
                data: e.data().clone(),
                id,
                slot: from.map(|_| (container, i)),
            }));
        }
        Ok(())
    }
}

fn piece_name(island: &str, object: usize) -> String {
    format!("{island}_obj_{object:x}")
}

/// A weapon's name, from its root or the first of its nodes that draws and has a known one.
fn weapon_name(l: &Library, at: usize) -> String {
    let nodes = l.nodes(at);
    let drawn = nodes.iter().filter(|n| !n.objects.is_empty());
    let mut hashes = std::iter::once(l.hash_of(at)).chain(drawn.map(|n| n.hash));
    match hashes.find_map(names::weapon) {
        Some(name) => name.to_owned(),
        None => format!("w{:08x}", l.hash_of(at)),
    }
}

fn box_of(all: &[&Vec<Chunk>], m: &Matrix) -> [Vec3; 2] {
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in all.iter().flat_map(|c| c.iter()).flat_map(|c| &c.positions) {
        let p = apply(m, *p);
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    [min, max]
}

/// What tells whether a mesh is another one with less detail.
struct Look {
    triangles: usize,
    size: Vec3,
    textures: HashSet<String>,
}

impl Look {
    fn of(all: &[&Vec<Chunk>]) -> Self {
        let chunks = || all.iter().flat_map(|c| c.iter());
        let [min, max] = box_of(all, &IDENTITY);
        Self {
            triangles: chunks().map(|c| c.triangles.len()).sum(),
            size: std::array::from_fn(|k| max[k] - min[k]),
            textures: chunks().filter_map(|c| c.texture.clone()).collect(),
        }
    }

    fn is_copy_of(&self, b: &Look) -> bool {
        let shared = self.textures.intersection(&b.textures).count();
        b.triangles > self.triangles
            && !self.textures.is_empty()
            && shared as f32 >= 0.6 * self.textures.len() as f32
            && (0..3).all(|k| (self.size[k] - b.size[k]).abs() <= 0.25 * b.size[k].max(1.))
    }
}

impl Guest for Ca {
    fn game(&self) -> &'static str {
        match self.game {
            Game::Ca => "SOCOM 3 / Combined Assault",
            Game::First => "SOCOM: Fireteam Bravo",
            Game::Second => "SOCOM: Fireteam Bravo 2",
        }
    }

    fn source(&self) -> Option<&Path> {
        (!self.is_psp()).then_some(&self.source)
    }

    fn models(&self) -> &[Model] {
        &self.models
    }

    fn resolve(&self, name: &str) -> Option<&Model> {
        let own = self.scenery().pieces.get(name);
        own.or_else(|| {
            let mut all = self.models.iter();
            all.find(|m| m.name.eq_ignore_ascii_case(name))
        })
    }

    fn mesh(&self, m: &Model) -> Res<Vec<Chunk>> {
        let shelf = self.shelf_of(m)?;
        let s = &self.shelves[shelf];
        let l = &s.library;
        if !l.models().contains(&m.index) {
            return Ok(self.object(shelf, m.index).to_vec());
        }
        let nodes = l.nodes(m.index);
        if m.kind == ModelKind::Character {
            let skeleton = Arc::new(self.skeleton_of(&nodes));
            let mut out = Vec::new();
            for o in nodes.iter().flat_map(|n| &n.objects) {
                if l.psp {
                    out.extend(ge::skinned(l, *o, &skeleton));
                } else {
                    let end = o + 0x80 + l.word(o + 0x1C);
                    if end <= l.data.len() {
                        out.extend(character::ca_chunks(&l.data[..end], *o, &skeleton));
                    }
                }
            }
            for (i, c) in out.iter_mut().enumerate() {
                c.visual = format!("section{i}");
            }
            return Ok(out);
        }
        let far = match m.kind {
            ModelKind::Prop | ModelKind::Weapon => self.far(shelf, &nodes),
            _ => HashSet::new(),
        };
        let mut out = Vec::new();
        for n in nodes.iter().filter(|n| !far.contains(&n.at)) {
            for o in self.drawn(shelf, n) {
                out.extend(l.chunks(o, &n.world, &format!("n{:08x}", n.hash), s.unit));
            }
        }
        if out.is_empty() {
            return Err(format!("{} has nothing that draws it.", m.name));
        }
        Ok(out)
    }

    fn skeleton(&self, m: &Model) -> Option<Skeleton> {
        let shelf = self.shelf_of(m).ok()?;
        let nodes = || self.shelves[shelf].library.nodes(m.index);
        (m.kind == ModelKind::Character).then(|| self.skeleton_of(&nodes()))
    }

    fn textures(&self) -> Vec<Listed> {
        let all = self.textures.iter().filter_map(|(hash, places)| {
            let of = |(s, r): &(usize, usize)| {
                let shelf = &self.shelves[*s];
                Listed {
                    name: texture_name(*hash),
                    namespace: stem(&shelf.name).to_owned(),
                    archive: shelf.archive.clone(),
                    header: shelf.library.header(*r),
                }
            };
            // A library can name a texture whose pixels are in another.
            let mut all = places.iter().map(of);
            all.find(|t| t.header.is_ok())
        });
        all.collect()
    }

    fn texture(&self, name: &str, _: Option<&str>) -> Res<Texture> {
        let none = || format!("The package has no texture {name}.");
        let hash = name.strip_prefix("ca_").unwrap_or(name);
        let hash = hash.strip_suffix(".tif").unwrap_or(hash);
        let hash = u32::from_str_radix(hash, 16).map_err(|_| none())?;
        let mut places = self.textures.get(&hash).into_iter().flatten();
        places
            .find_map(|(s, r)| self.shelves[*s].library.texture(*r).ok())
            .ok_or_else(none)
    }

    fn has_texture(&self, name: &str) -> bool {
        let hash = name.strip_prefix("ca_").unwrap_or(name);
        u32::from_str_radix(hash, 16).is_ok_and(|h| self.textures.contains_key(&h))
    }

    fn instances(&self) -> Res<Vec<Instance>> {
        let all = self.scenery().instances.clone();
        if all.is_empty() && self.mission.is_none() {
            return Err("The package is not a map: it has no island and no mission.".into());
        }
        Ok(all)
    }

    fn points(&self) -> Vec<Point> {
        self.mission_points()
    }

    fn tables(&self) -> Value {
        self.mission_tables()
    }

    fn clips(&self) -> Arc<Vec<(String, Clip)>> {
        let mut banks: Vec<Arc<[u8]>> = self
            .resources
            .iter()
            .filter(|r| r.tag == "BONE")
            .map(|r| r.data.clone())
            .collect();
        // The banks all locations share are beside the archive.
        let dir = self.source.parent().unwrap_or(&self.source);
        let mut shared: Vec<String> = store::list(dir)
            .unwrap_or_default()
            .into_iter()
            .map(|i| i.name)
            .filter(|n| {
                let n = n.to_uppercase();
                n.starts_with("AUX_") && n.ends_with("ZAN.ZDB")
            })
            .collect();
        shared.sort();
        for name in shared {
            if let Ok(d) = store::read(&dir.join(name))
                && let Ok(all) = Archive::parse(&d)
            {
                let bones = all.entries.iter().filter(|e| tag_name(e.tag) == "BONE");
                banks.extend(bones.map(|e| e.data().clone()));
            }
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for bank in banks {
            for f in clips::parse(&bank, &|h| self.bone(h)) {
                if seen.insert(f.hash) {
                    let name = self.known(f.hash).or_else(|| names::clip(f.hash));
                    let name = name.map_or_else(|| format!("clip_{:08x}", f.hash), str::to_owned);
                    out.push((name, f.clip));
                }
            }
        }
        out.into()
    }

    fn weapons(&self) -> Vec<(String, String)> {
        let all = self.models.iter().filter(|m| m.kind == ModelKind::Weapon);
        all.map(|m| (m.name.clone(), m.name.clone())).collect()
    }

    fn places(&self) -> Vec<Place> {
        let all = self.missions.iter().map(|m| Place {
            id: m.id.clone(),
            about: match m.kind.as_str() {
                "SP" => "Campaign",
                "MP" => "Online",
                "IA" => "Instant action",
                "TR" => "Training",
                _ => "Mission",
            }
            .to_owned(),
        });
        all.collect()
    }

    fn place(&self) -> Option<&str> {
        self.mission.as_deref()
    }

    fn go(&self, id: &str) -> Res<Arc<dyn Guest>> {
        let found = self.missions.iter().find(|m| m.id.eq_ignore_ascii_case(id));
        let found = found.ok_or_else(|| format!("There is no mission {id} here."))?;
        Ok(Arc::new(Self {
            mission: Some(found.id.clone()),
            ..self.clone()
        }))
    }

    fn count(&self) -> usize {
        self.resources.len()
    }

    fn file(&self, name: &str) -> Option<Arc<[u8]>> {
        let i = self.position(name).ok()?;
        Some(self.resources[i].data.clone())
    }

    fn with(&self, name: &str, data: Arc<[u8]>) -> Res<Arc<dyn Guest>> {
        const EDITED: [&str; 5] = ["AIMm", "MSNv", "MISN", "VALV", "ISLE"];
        let i = self.position(name)?;
        let r = &self.resources[i];
        // The game has offsets into them, so they keep their size.
        if r.slot.is_none() || r.data.len() != data.len() || !EDITED.contains(&r.tag.as_str()) {
            return Err(format!("{name} cannot be changed so."));
        }
        let mut out = self.clone();
        out.resources[i] = Arc::new(Resource {
            file: r.file.clone(),
            name: r.name.clone(),
            tag: r.tag.clone(),
            version: r.version,
            data,
            id: r.id.clone(),
            slot: r.slot,
        });
        if r.tag == "ISLE" {
            let new = out.shelve(i);
            let of = |s: &&mut Arc<Shelf>| s.resource == i;
            for (s, new) in out.shelves.iter_mut().filter(of).zip(new) {
                *s = new;
            }
            out.scenery = OnceLock::new();
        }
        Ok(Arc::new(out))
    }

    fn edit(&self, op: &Value) -> Res<(String, Changed, Value)> {
        self.make(op)
    }

    fn to_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        self.make_socom2(m, t, o)
    }

    fn save(&self, names: &[String]) -> Res<Vec<Written>> {
        /// What goes into each container of a file, and where in it.
        type Contents<'a> = BTreeMap<usize, Vec<(usize, &'a Resource)>>;
        let mut files: BTreeMap<&Path, Contents> = BTreeMap::new();
        for name in names {
            let r = &self.resources[self.position(name)?];
            let (container, entry) = r
                .slot
                .ok_or_else(|| format!("{name} is not saved with the package."))?;
            let path = self.containers[container].path.as_path();
            let all = files.entry(path).or_default().entry(container).or_default();
            all.push((entry, r));
        }
        let put = |a: &mut Archive, all: Vec<(usize, &Resource)>| {
            all.into_iter().try_for_each(|(i, r)| {
                let same = a.entries.get(i).is_some_and(|e| e.path == r.name);
                if !same {
                    return Err(format!("{} is no longer in the archive.", r.name));
                }
                a.replace(i, r.data.clone())
            })
        };
        let mut out = Vec::new();
        for (path, containers) in files {
            // From the file as it is now, so that what is not edited stays as it is.
            let d =
                store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
            let mut a = Archive::parse(&d)?;
            for (container, all) in containers {
                match self.containers[container].entry {
                    None => put(&mut a, all)?,
                    Some(entry) => {
                        let e = a.entries.get(entry).ok_or("The archive has changed.")?;
                        let mut inner = Archive::parse(e.data())?;
                        put(&mut inner, all)?;
                        a.replace(entry, inner.to_bytes().into())?;
                    }
                }
            }
            let folder = path
                .parent()
                .and_then(|p| p.file_name())
                .unwrap_or_default();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            out.push(Written {
                place: match self.game {
                    Game::Ca => name.into_owned(),
                    _ => format!("{}/{name}", folder.to_string_lossy()),
                },
                source: path.to_owned(),
                data: a.to_bytes().into(),
            });
        }
        Ok(out)
    }
}
