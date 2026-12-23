//! What San Andreas' files hold, which no edit changes: the archives, the models with what the lists say of them, and
//! the textures. A disc has 15,000 models, so files are read as they are asked for, and the last dictionaries kept.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use crate::{
    Res,
    guest::Listed,
    scene::in_parallel,
    store,
    zipper::{
        motion::Clip,
        package::{Model, ModelKind},
        texture::Texture,
    },
};

use super::{
    clips,
    clothes::{Clothes, OUTFIT, PLAYER},
    clump::{Clump, Geometry},
    files::{CLUMP, Img, SKIN, rows, word},
    pictures::{self, Dictionary},
};

/// The archives of the disc. `GTA3_1.IMG` is the first of them once more.
const ARCHIVES: [&str; 5] = [
    "MODELS/GTA3.IMG",
    "MODELS/GTA_INT.IMG",
    "MODELS/PLAYER.IMG",
    "MODELS/CUTSCENE.IMG",
    "ANIM/CUTS.IMG",
];
const FOLDERS: [&str; 3] = ["MODELS", "DATA", "ANIM"];
/// What is not in an archive or a folder.
const LOOSE: &str = "LOOSE";
/// Dictionaries kept.
const KEPT: usize = 48;

/// Where a model's bytes are.
#[derive(Clone)]
pub struct Place {
    pub path: PathBuf,
    /// In its archive; none for a file of its own.
    pub part: Option<(usize, usize)>,
}

/// What the lists say of a model.
#[derive(Clone, Default)]
struct Said {
    kind: Option<ModelKind>,
    is_car: bool,
    dictionary: String,
    id: Option<i32>,
}

type Kept = Mutex<VecDeque<(String, Option<Arc<Dictionary>>)>>;
type Names = HashMap<String, Vec<String>>;

#[derive(Default)]
pub struct Shelf {
    /// Whether it has the whole game, and not only an archive or a model.
    pub is_disc: bool,
    /// The files that are not in archives, by their paths on the disc.
    pub files: BTreeMap<String, PathBuf>,
    pub archives: Vec<Img>,
    /// Those with the player's clothes.
    wardrobes: HashSet<String>,
    pub models: Vec<Model>,
    /// For each model its number in the lists, and where it is; the dressed player is nowhere.
    pub ids: Vec<Option<i32>>,
    pub places: Vec<Option<Place>>,
    cars: HashSet<usize>,
    named: HashMap<String, Vec<usize>>,
    by_id: HashMap<i32, Vec<usize>>,
    /// The dictionary that is looked in after one.
    parents: HashMap<String, String>,
    /// The hours a thing is there from and to.
    hours: HashMap<String, [u32; 2]>,
    wheels: HashMap<String, [f32; 2]>,
    paints: Vec<[u8; 3]>,
    painted: HashMap<String, Vec<usize>>,
    clothes: Clothes,
    kept: Kept,
    bones: OnceLock<HashMap<i32, String>>,
    clips: OnceLock<Arc<Vec<(String, Clip)>>>,
    listed: OnceLock<Vec<Listed>>,
    /// The dictionaries with a texture, for each archive or folder, once a texture was not where it should be.
    found: Mutex<HashMap<String, Arc<Names>>>,
    /// For a model that stands for others far away, those.
    pub near: OnceLock<HashMap<usize, Vec<usize>>>,
}

/// The names of the last folder and file of a path.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or((LOOSE, path))
}

/// A texture's name with the archive or folder it is looked for in.
pub fn within(archive: &str, name: &str) -> String {
    let all: Vec<String> = name.split('+').map(|n| format!("{archive}|{n}")).collect();
    all.join("+")
}

/// The folder with the game's `MODELS`, from a path in it.
fn root_of(path: &Path) -> Option<PathBuf> {
    let has = |d: &&Path| store::is_file(&d.join("MODELS").join("GTA3.IMG"));
    path.ancestors().find(has).map(Path::to_owned)
}

fn ends(path: &Path, with: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(with))
}

fn read(path: &Path) -> Res<Vec<u8>> {
    store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))
}

fn walk(dir: &Path, start: &str, out: &mut BTreeMap<String, PathBuf>) {
    for i in store::list(dir).unwrap_or_default() {
        let (name, path) = (
            format!("{start}{}", i.name.to_uppercase()),
            dir.join(&i.name),
        );
        if i.is_folder {
            walk(&path, &format!("{name}/"), out);
        } else {
            out.insert(name, path);
        }
    }
}

impl Shelf {
    /// The game at a path, or one archive or model; none when it is neither.
    pub fn open(path: &Path) -> Res<Option<Self>> {
        let is_image = store::split(path).is_some_and(|s| s.1.is_empty());
        let is_file = store::is_file(path) && !is_image;
        let start = || store::read_part(path, 0, 4).unwrap_or_default();
        let is_archive = is_file && ends(path, "img") && Img::is_one(&start());
        let is_model = is_file && ends(path, "dff") && word(&start(), 0) == CLUMP;
        let root = root_of(path);
        let is_folder = !is_file
            && root
                .as_ref()
                .is_some_and(|r| path == r || path.parent() == Some(r) && path.ends_with("MODELS"));
        if !is_archive && !is_model && !is_folder {
            return Ok(None);
        }
        let mut out = Self {
            is_disc: root.is_some() && !is_archive && !is_model,
            ..Self::default()
        };
        if let Some(root) = &root {
            for f in FOLDERS {
                walk(&root.join(f), &format!("{f}/"), &mut out.files);
            }
        }
        if is_archive {
            out.archives.push(Img::open(path)?);
        }
        if root.is_some() {
            for a in ARCHIVES {
                let name = split(a).1;
                if let Some(p) = out.files.get(a)
                    && !out.archives.iter().any(|a| a.name == name)
                {
                    out.archives.push(Img::open(p)?);
                }
            }
        }
        if is_model && root.is_none() {
            // Its textures are beside it.
            let dir = path.parent().unwrap_or(path);
            for i in store::list(dir).unwrap_or_default() {
                if ends(Path::new(&i.name), "txd") {
                    out.files.insert(i.name.to_uppercase(), dir.join(&i.name));
                }
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            out.files.insert(name.to_uppercase(), path.to_owned());
        }
        out.wardrobes = out
            .archives
            .iter()
            .filter(|a| is_wardrobe(a))
            .map(|a| a.name.clone())
            .collect();
        let said = out.lists();
        out.find_models(&said, is_archive, is_model.then_some(path));
        Ok(Some(out))
    }

    pub fn loose(&self, name: &str) -> Vec<u8> {
        let d = self.files.get(name).and_then(|p| store::read(p).ok());
        d.unwrap_or_default()
    }

    /// Reads the lists that say what models are.
    fn lists(&mut self) -> HashMap<String, Said> {
        let mut out: HashMap<String, Said> = HashMap::new();
        let ide: Vec<String> = self
            .files
            .keys()
            .filter(|f| f.ends_with(".IDE"))
            .cloned()
            .collect();
        for f in ide {
            for (section, c) in rows(&self.loose(&f)) {
                if section == "txdp" && c.len() >= 2 {
                    self.parents.insert(c[0].to_lowercase(), c[1].clone());
                    continue;
                }
                let Some((id, name)) = c.first().and_then(|id| Some((id.parse().ok()?, c.get(1)?)))
                else {
                    continue;
                };
                let (Some(dictionary), name) = (c.get(2), name.to_lowercase()) else {
                    continue;
                };
                let kind = match section.as_str() {
                    "peds" => ModelKind::Character,
                    "weap" => ModelKind::Weapon,
                    "cars" | "objs" | "tobj" | "anim" => ModelKind::Prop,
                    _ => continue,
                };
                let is_car = section == "cars";
                let last: Vec<u32> = c
                    .iter()
                    .rev()
                    .take(2)
                    .filter_map(|v| v.parse().ok())
                    .collect();
                if section == "tobj" && c.len() >= 6 && last.len() == 2 {
                    self.hours.entry(name.clone()).or_insert([last[1], last[0]]);
                }
                let size = |k: usize| {
                    c.get(k)?
                        .parse::<f32>()
                        .ok()
                        .filter(|v| *v > 0. && v.is_finite())
                };
                if let (true, Some(front), Some(back)) = (is_car, size(12), size(13)) {
                    self.wheels.insert(name.clone(), [front, back]);
                }
                out.entry(name).or_insert(Said {
                    kind: Some(kind),
                    is_car,
                    dictionary: dictionary.clone(),
                    id: Some(id),
                });
            }
        }
        for (section, c) in rows(&self.loose("DATA/CARCOLS.DAT")) {
            let numbers = |from: usize, n: usize| -> Option<Vec<usize>> {
                c.get(from..from + n)?
                    .iter()
                    .map(|v| v.parse().ok())
                    .collect()
            };
            match section.as_str() {
                "col" if c.len() >= 3 => {
                    // One that is wrong keeps its place, as cars name them by number.
                    let own = numbers(0, 3).unwrap_or_default();
                    let own: Vec<u8> = own.into_iter().filter_map(|v| v.try_into().ok()).collect();
                    self.paints.push(own.try_into().unwrap_or([255; 3]));
                }
                "car" | "car4" => {
                    let own = numbers(1, if section == "car4" { 4 } else { 2 });
                    if let Some(own) = own {
                        self.painted.insert(c[0].to_lowercase(), own);
                    }
                }
                _ => {}
            }
        }
        if self.files.contains_key("DATA/SHOPPING.DAT") {
            let (shops, clothes) = ("DATA/SHOPPING.DAT", "DATA/CLOTHES.DAT");
            self.clothes = Clothes::read(&self.loose(shops), &self.loose(clothes));
        }
        out
    }

    fn find_models(&mut self, said: &HashMap<String, Said>, only: bool, alone: Option<&Path>) {
        let mut all: Vec<(String, String, Place)> = Vec::new();
        let archives = if only { 1 } else { self.archives.len() };
        let mut players = Vec::new();
        for a in self
            .archives
            .iter()
            .take(archives)
            .filter(|_| alone.is_none())
        {
            let dressed = OUTFIT
                .iter()
                .all(|o| a.find(&format!("{}.dff", o.0)).is_some());
            if self.wardrobes.contains(&a.name) && dressed {
                players.push(a.name.clone());
            }
            for e in &a.entries {
                let lower = e.name.to_lowercase();
                if lower.ends_with(".dff") {
                    let place = Place {
                        path: a.path.clone(),
                        part: Some((e.at, e.len)),
                    };
                    all.push((e.name[..lower.len() - 4].to_owned(), a.name.clone(), place));
                }
            }
        }
        for archive in players {
            let said = Said {
                kind: Some(ModelKind::Character),
                ..Said::default()
            };
            self.add(PLAYER, &archive, said, None);
        }
        for (name, path) in self.files.iter().filter(|_| !only) {
            let (dir, file) = split(name);
            if file.ends_with(".DFF") && alone.is_none_or(|a| a == path) {
                // As the file itself has it, which the lists are not particular about.
                let own = path.file_stem().unwrap_or_default().to_string_lossy();
                let place = Place {
                    path: path.clone(),
                    part: None,
                };
                all.push((own.into_owned(), dir.to_owned(), place));
            }
        }
        for (name, archive, place) in all {
            // The lists are of the world's models; clothes and cutscenes have others of the same names.
            let own = archive != "CUTSCENE.IMG" && !self.wardrobes.contains(&archive);
            let known = said.get(&name.to_lowercase()).filter(|_| own).cloned();
            let known = known.unwrap_or_else(|| {
                let d = read_place(&place).unwrap_or_default();
                let has = |what: &[u8]| d.windows(what.len()).any(|w| w == what);
                let worn = SKIN.to_le_bytes();
                let is_worn = d
                    .windows(12)
                    .any(|w| w[..4] == worn && w[8..12] == [0xFF, 0xFF, 0x03, 0x18]);
                Said {
                    kind: Some(if is_worn {
                        ModelKind::Character
                    } else {
                        ModelKind::Prop
                    }),
                    is_car: !is_worn && has(b"chassis"),
                    dictionary: name.clone(),
                    id: None,
                }
            });
            self.add(&name, &archive, known, Some(place));
        }
    }

    fn add(&mut self, name: &str, archive: &str, said: Said, place: Option<Place>) {
        let index = self.models.len();
        self.models.push(Model {
            archive: archive.to_owned(),
            index,
            // Where its textures are looked for.
            namespace: format!("{archive}|{}", said.dictionary),
            name: name.to_owned(),
            size: place.as_ref().and_then(|p| p.part).map_or(0, |p| p.1),
            visuals: 1,
            kind: said.kind.unwrap_or(ModelKind::Prop),
        });
        if said.is_car {
            self.cars.insert(index);
        }
        if let Some(id) = said.id {
            self.by_id.entry(id).or_default().push(index);
        }
        self.named
            .entry(name.to_lowercase())
            .or_default()
            .push(index);
        self.ids.push(said.id);
        self.places.push(place);
    }

    /// The model of a name, which can have its archive before it.
    pub fn find(&self, name: &str) -> Option<usize> {
        let (archive, own) = match name.split_once(':') {
            Some((a, n)) => (Some(a), n),
            None => (None, name),
        };
        let all = self.named.get(&own.to_lowercase())?;
        let is =
            |i: &&usize| archive.is_none_or(|a| self.models[**i].archive.eq_ignore_ascii_case(a));
        all.iter().find(is).copied()
    }

    /// What [`Self::find`] finds the model by.
    pub fn name_of(&self, i: usize) -> String {
        let m = &self.models[i];
        match self.find(&m.name) {
            Some(found) if found == i => m.name.clone(),
            _ => format!("{}:{}", m.archive, m.name),
        }
    }

    /// The model of a number: things in rooms are from the archive of rooms first.
    pub fn numbered(&self, id: i32, inside: bool) -> Option<usize> {
        let all = self.by_id.get(&id)?;
        let first = if inside { "GTA_INT.IMG" } else { "GTA3.IMG" };
        let own = all.iter().find(|i| self.models[**i].archive == first);
        own.or(all.first()).copied()
    }

    pub fn read(&self, i: usize) -> Res<Vec<u8>> {
        let place = self.places.get(i).and_then(Option::as_ref);
        read_place(place.ok_or(
            "The player is dressed from several files. Choose one of the clothes to change it.",
        )?)
    }

    pub fn is_car(&self, m: &Model) -> bool {
        self.cars.contains(&m.index)
    }

    pub fn wheels(&self, name: &str) -> [f32; 2] {
        self.wheels
            .get(&name.to_lowercase())
            .copied()
            .unwrap_or([1.; 2])
    }

    /// Whether a thing is there at an hour: some are only by night, as lit windows.
    pub fn is_there(&self, i: usize, hour: u32) -> bool {
        match self.hours.get(&self.models[i].name.to_lowercase()) {
            Some([from, to]) if from < to => (*from..*to).contains(&hour),
            Some([from, to]) if from > to => hour >= *from || hour < *to,
            _ => true,
        }
    }

    /// A material's colour. A car's paint is one of four that stand for those the game gives it.
    pub fn color(&self, m: &Model, g: &Geometry, material: usize) -> [u8; 4] {
        let own = g.materials.get(material).map_or([255; 4], |m| m.color);
        let slot = match own[..3] {
            _ if !self.is_car(m) => return own,
            [60, 255, 0] => 0,
            [255, 0, 175] => 1,
            [0, 255, 255] => 2,
            [255, 0, 255] => 3,
            _ => return own,
        };
        let scheme = self.painted.get(&m.name.to_lowercase());
        let paint = scheme.and_then(|s| self.paints.get(*s.get(slot)?));
        let [r, g, b] = paint.copied().unwrap_or([255; 3]);
        [r, g, b, own[3]]
    }

    /// What a bone is called: as the first person has it, since others name some another way.
    pub fn bone(&self, id: i32, own: &str) -> String {
        let read = || {
            let people = self
                .models
                .iter()
                .filter(|m| m.kind == ModelKind::Character);
            let mut people = people.filter(|m| self.places[m.index].is_some()).take(8);
            let named = people.find_map(|m| {
                let c = Clump::parse(&self.read(m.index).ok()?).ok()?;
                let mut out = HashMap::new();
                for f in c.frames.into_iter().filter(|f| !f.name.is_empty()) {
                    if let Some(id) = f.bone {
                        out.entry(id).or_insert(f.name);
                    }
                }
                (!out.is_empty()).then_some(out)
            });
            named.unwrap_or_default()
        };
        self.bones
            .get_or_init(read)
            .get(&id)
            .map_or(own, String::as_str)
            .to_owned()
    }

    /// The clips of people, then those of the other files, which have their file before their names.
    pub fn clips(&self) -> Arc<Vec<(String, Clip)>> {
        let read = || {
            let bone = |id: i32, own: &str| self.bone(id, own);
            let mut out = clips::parse(&self.loose("ANIM/PED.IFP"), &bone);
            let mut files = Vec::new();
            for a in &self.archives {
                let own = a
                    .entries
                    .iter()
                    .filter(|e| e.name.to_lowercase().ends_with(".ifp"));
                files.extend(own.map(|e| (a, e)));
            }
            let read = in_parallel(&files, |(a, e)| {
                let all = clips::parse(&a.read(e).unwrap_or_default(), &bone);
                let start = e.name[..e.name.len() - 4].to_lowercase();
                let named = all.into_iter().map(|(n, c)| (format!("{start}/{n}"), c));
                named.collect::<Vec<_>>()
            });
            out.extend(read.into_iter().flatten());
            Arc::new(out)
        };
        self.clips.get_or_init(read).clone()
    }

    // -- textures

    /// Every texture, as a list shows it. It reads all dictionaries, once.
    pub fn listed(&self) -> &[Listed] {
        self.listed.get_or_init(|| {
            let mut files: Vec<(String, String)> = Vec::new();
            for a in &self.archives {
                files.extend(a.entries.iter().map(|e| (a.name.clone(), e.name.clone())));
            }
            files.extend(
                self.files
                    .keys()
                    .map(|f| split(f))
                    .map(|(d, f)| (d.to_owned(), f.to_owned())),
            );
            files.retain(|f| f.1.to_lowercase().ends_with(".txd"));
            let read = in_parallel(&files, |(archive, file)| {
                let name = &file[..file.len() - 4];
                let Some(d) = self.dictionary(archive, name) else {
                    return Vec::new();
                };
                let of = |t: &String| Listed {
                    name: t.clone(),
                    namespace: format!("{archive}|{name}"),
                    archive: format!("{archive}/{file}"),
                    header: d.header(t),
                };
                d.names.iter().map(of).collect::<Vec<_>>()
            });
            read.into_iter().flatten().collect()
        })
    }

    /// A dictionary by its name: from an archive or a folder first, then from any that is not of clothes.
    pub fn dictionary(&self, archive: &str, name: &str) -> Option<Arc<Dictionary>> {
        let key = format!("{archive}|{name}").to_lowercase();
        let lock = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = lock().iter().find(|k| k.0 == key) {
            return known.1.clone();
        }
        let file = format!("{name}.txd");
        let own = || {
            let in_archive = self
                .archives
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(archive));
            if let Some(a) = in_archive {
                return a.read(a.find(&file)?).ok();
            }
            let place = if archive == LOOSE {
                file.clone()
            } else {
                format!("{archive}/{file}")
            };
            store::read(self.files.get(&place.to_uppercase())?).ok()
        };
        let other = || {
            if self.wardrobes.contains(archive) {
                return None;
            }
            let mut all = self.archives.iter().filter(|a| {
                !self.wardrobes.contains(&a.name) && !a.name.eq_ignore_ascii_case(archive)
            });
            let found = all.find_map(|a| a.read(a.find(&file)?).ok());
            let loose = || {
                let is = |f: &&String| split(f).1.eq_ignore_ascii_case(&file);
                store::read(&self.files[self.files.keys().find(is)?]).ok()
            };
            found.or_else(loose)
        };
        let made = own()
            .or_else(other)
            .and_then(Dictionary::parse)
            .map(Arc::new);
        let mut kept = lock();
        kept.push_front((key, made.clone()));
        kept.truncate(KEPT);
        made
    }

    /// A dictionary's name and those that are looked in after it.
    fn chain(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut now = Some(name);
        while let Some(n) =
            now.filter(|n| !n.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(n)))
        {
            out.push(n.to_owned());
            now = self.parents.get(&n.to_lowercase()).map(String::as_str);
        }
        out
    }

    /// The dictionary of a chain that has a texture.
    fn holder(&self, archive: &str, dictionary: &str, name: &str) -> Option<String> {
        let mut all = self.chain(dictionary).into_iter();
        all.find(|d| self.dictionary(archive, d).is_some_and(|d| d.has(name)))
    }

    /// Those all cars share.
    fn shared(&self) -> Option<Arc<Dictionary>> {
        self.dictionary("MODELS/GENERIC", "vehicle")
    }

    /// The textures a model can have by name alone: those of its dictionary, then of the ones after it.
    pub fn choices(&self, m: &Model) -> Vec<Listed> {
        let (archive, dictionary) = m.namespace.split_once('|').unwrap_or((LOOSE, &m.namespace));
        let own = self.chain(dictionary).into_iter().filter_map(|d| {
            let read = self.dictionary(archive, &d)?;
            Some((read, archive, d))
        });
        let shared = self.shared().filter(|_| self.is_car(m));
        let shared = shared.map(|d| (d, "MODELS/GENERIC", "vehicle".to_owned()));
        let mut out: Vec<Listed> = Vec::new();
        for (d, archive, name) in own.chain(shared) {
            for t in &d.names {
                if !out.iter().any(|o| o.name.eq_ignore_ascii_case(t)) {
                    out.push(Listed {
                        name: t.clone(),
                        namespace: format!("{archive}|{name}"),
                        archive: format!("{archive}/{name}.txd"),
                        header: d.header(t),
                    });
                }
            }
        }
        out
    }

    /// The name of a material's texture, as [`Self::texture`] takes it with the model's namespace.
    pub fn texture_of(&self, m: &Model, g: &Geometry, material: usize) -> Option<String> {
        if let Some(name) = &g.materials.get(material)?.texture {
            return Some(self.near_texture(m, name).unwrap_or_else(|| name.clone()));
        }
        let is_clothing = self.wardrobes.contains(&m.archive);
        let of_outfit = OUTFIT
            .iter()
            .find(|o| m.name.eq_ignore_ascii_case(o.0))
            .map(|o| o.1[material.min(o.1.len() - 1)].to_owned());
        let has = |layers: &String| {
            layers.split('+').all(|l| {
                l.split_once('/')
                    .is_some_and(|(d, t)| self.dictionary(&m.archive, d).is_some_and(|d| d.has(t)))
            })
        };
        // A piece of clothing by itself, with its textures beside it.
        if !is_clothing {
            return of_outfit.filter(has).map(|n| within(&m.archive, &n));
        }
        if !self.files.contains_key("DATA/SHOPPING.DAT")
            && let Some(own) = of_outfit
        {
            return Some(within(&m.archive, &own));
        }
        let archive = self.archives.iter().find(|a| a.name == m.archive)?;
        let first = |d: &str| {
            archive.find(&format!("{d}.txd"))?;
            self.dictionary(&m.archive, d)?.names.first().cloned()
        };
        self.clothes
            .texture(&m.name, &first)
            .map(|n| within(&m.archive, &n))
    }

    /// A texture that a model for far away lacks, and the models it stands for have.
    fn near_texture(&self, m: &Model, name: &str) -> Option<String> {
        let near = self.near.get()?.get(&m.index)?;
        let holder = |m: &Model| {
            let (archive, dictionary) = m.namespace.split_once('|')?;
            Some((archive.to_owned(), self.holder(archive, dictionary, name)?))
        };
        if holder(m).is_some() || self.shared().is_some_and(|d| d.has(name)) {
            return None;
        }
        let mut found: Option<(String, Texture)> = None;
        for i in near {
            let Some((archive, dictionary)) = holder(&self.models[*i]) else {
                continue;
            };
            let c = Clump::parse(&self.read(*i).ok()?).ok()?;
            let mut materials = c.geometries.iter().flat_map(|g| &g.materials);
            let is = |t: &String| t.eq_ignore_ascii_case(name);
            if !materials.any(|m| m.texture.as_ref().is_some_and(is)) {
                continue;
            }
            let t = self.dictionary(&archive, &dictionary)?.texture(name).ok()?;
            match &found {
                // Two of the name: which one is meant is not known.
                Some((_, old)) if old.rgba != t.rgba => return None,
                Some(_) => {}
                None => found = Some((format!("{archive}|{dictionary}/{name}"), t)),
            }
        }
        found.map(|f| f.0)
    }

    /// Where textures are in the dictionaries of an archive or a folder. It reads all of them, once.
    fn names_in(&self, archive: &str) -> Arc<Names> {
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = found.get(archive) {
            return known.clone();
        }
        let stem = |n: &str| n[..n.len() - 4].to_owned();
        let is = |n: &str| n.to_lowercase().ends_with(".txd");
        let all: Vec<String> = match self.archives.iter().find(|a| a.name == archive) {
            Some(a) => a
                .entries
                .iter()
                .map(|e| &e.name)
                .filter(|n| is(n))
                .map(|n| stem(n))
                .collect(),
            None => {
                let own = self.files.keys().map(|f| split(f));
                own.filter(|f| f.0 == archive && is(f.1))
                    .map(|f| stem(f.1))
                    .collect()
            }
        };
        let mut out = Names::new();
        for d in all {
            for t in self.dictionary(archive, &d).iter().flat_map(|d| &d.names) {
                out.entry(t.to_lowercase()).or_default().push(d.clone());
            }
        }
        let out = Arc::new(out);
        found.insert(archive.to_owned(), out.clone());
        out
    }

    /// A texture that is not where its model says: from the model's archive, else from the others, when all of its name
    /// are the same.
    fn elsewhere(&self, archive: &str, name: &str) -> Option<Texture> {
        let key = name.to_lowercase();
        let of = |a: &str| -> Vec<(String, String)> {
            let all = self.names_in(a);
            let all = all.get(&key).into_iter().flatten();
            all.map(|d| (a.to_owned(), d.clone())).collect()
        };
        let mut all = of(archive);
        if all.is_empty() && !self.wardrobes.contains(archive) {
            let mut others: Vec<&str> = self.archives.iter().map(|a| a.name.as_str()).collect();
            others.extend(
                self.files
                    .keys()
                    .filter(|f| f.ends_with(".TXD"))
                    .map(|f| split(f).0),
            );
            others.sort_unstable();
            others.dedup();
            others.retain(|a| *a != archive && !self.wardrobes.contains(*a));
            all = others.into_iter().flat_map(of).collect();
        }
        let mut found: Option<Texture> = None;
        for (a, d) in all {
            let t = self.dictionary(&a, &d)?.texture(name).ok()?;
            match &found {
                Some(old) if old.rgba != t.rgba => return None,
                Some(_) => {}
                None => found = Some(t),
            }
        }
        found
    }

    /// A texture by its name. It can say where it is, as `ARCHIVE|dictionary/name`, and have another over it after a
    /// plus; else it is looked for from `space`, a model's namespace.
    pub fn texture(&self, name: &str, space: Option<&str>) -> Res<Texture> {
        let none = || format!("There is no texture {name}.");
        let over = name
            .match_indices('+')
            .find(|(at, _)| name[at + 1..].contains('|') && name[..*at].contains('|'));
        if let Some((at, _)) = over {
            let under = self.texture(&name[..at], space);
            let over = self.texture(&name[at + 1..], space);
            return match (under, over) {
                (Ok(a), Ok(b)) => Ok(pictures::over(&a, &b)),
                (a, b) => b.or(a),
            };
        }
        let (space, own) = match name.split_once('|') {
            Some((archive, rest)) => {
                let (d, n) = rest.split_once('/').ok_or_else(none)?;
                (format!("{archive}|{d}"), n)
            }
            None => (space.unwrap_or_default().to_owned(), name),
        };
        let (archive, dictionary) = space.split_once('|').unwrap_or((&space, ""));
        if let Some(d) = self.holder(archive, dictionary, own) {
            return self.dictionary(archive, &d).ok_or_else(none)?.texture(own);
        }
        if !self.wardrobes.contains(archive)
            && let Some(d) = self.shared().filter(|d| d.has(own))
        {
            return d.texture(own);
        }
        if archive.is_empty() {
            let all: Vec<&str> = self.archives.iter().map(|a| a.name.as_str()).collect();
            let found = all
                .into_iter()
                .chain([LOOSE])
                .find_map(|a| self.elsewhere(a, own));
            return found.ok_or_else(none);
        }
        self.elsewhere(archive, own).ok_or_else(none)
    }
}

/// Whether an archive has the player's clothes; it can have been given another name.
fn is_wardrobe(a: &Img) -> bool {
    let skins = ["player_torso.txd", "player_legs.txd", "player_feet.txd"];
    let parts = OUTFIT
        .iter()
        .all(|o| a.find(&format!("{}.dff", o.0)).is_some());
    a.name == "PLAYER.IMG" || parts && skins.iter().all(|s| a.find(s).is_some())
}

fn read_place(p: &Place) -> Res<Vec<u8>> {
    match p.part {
        Some((at, len)) => store::read_part(&p.path, at as u64, len)
            .map_err(|e| format!("{} cannot be read: {e}", p.path.display())),
        None => read(&p.path),
    }
}
