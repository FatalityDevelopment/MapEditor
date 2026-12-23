//! A map's package: a `.ZDB`, or a folder with its files loose. Its files are read when asked for, and kept. A clone
//! shares them all, so an edit can be tried on one, and pictures be made from one on another thread.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use crate::{
    Res,
    ca::Ca,
    ftb3::Ftb3,
    gta::Gta,
    guest::{Guest, Listed},
    matrix::IDENTITY,
    store,
    swbf::Swbf,
};

use super::{
    character, clutter,
    geo::{At, Instance, Kind as InstanceKind, Scene, clutter_instances, is_sky, variants},
    model::{Chunk, Unit, chains_of, parse_chains, read_batch},
    points, socom1,
    texture::{self, Texture},
    zdb::{Archive, is_archive_name},
    zed::Zed,
};

/// Libraries every map carries, whose scenes are not the map's.
const SUPPORT: [&str; 12] = [
    "weap", "flib", "clib", "effe", "alph", "font", "hud", "hud2", "hudw", "load", "junk", "objt",
];
/// Larger files beside a loose package (a disc image) are not part of it.
const LARGEST: u64 = 512 << 20;

pub const CLUTTER: &str = "CLUTTER.ZAR";

/// What a file is, by its name's ending (`M51_MDL.ZED`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Models,
    Textures,
    Palettes,
    Scene,
    Other,
}

pub struct File {
    /// Its path in the archive, or on disk.
    pub path: String,
    pub name: String,
    pub data: Arc<[u8]>,
    /// The name before the role, lowercase: `m51`.
    pub namespace: String,
    pub role: Role,
    zed: OnceLock<Res<Zed>>,
}

impl File {
    fn new(path: String, data: Arc<[u8]>) -> Self {
        let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
        let name = name.to_owned();
        Self::named(path, name, data)
    }

    fn named(path: String, name: String, data: Arc<[u8]>) -> Self {
        let (namespace, role) = role_of(&name);
        Self {
            path,
            name,
            data,
            namespace,
            role,
            zed: OnceLock::new(),
        }
    }

    pub fn zed(&self) -> Res<&Zed> {
        self.zed
            .get_or_init(|| Zed::parse(&self.data).map_err(|e| format!("{}: {e}", self.name)))
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// `M51_MDL.ZED` and `M51_MDL(2).ZED` are m51's models.
fn role_of(name: &str) -> (String, Role) {
    let other = (String::new(), Role::Other);
    let lower = name.to_lowercase();
    let Some(mut stem) = lower.strip_suffix(".zed") else {
        return other;
    };
    if let Some((before, _)) = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
        .filter(|(_, inside)| !inside.is_empty())
    {
        stem = before;
    }
    let role = |r: &str| match r {
        "mdl" => Role::Models,
        "txr" => Role::Textures,
        "pal" => Role::Palettes,
        "geo" => Role::Scene,
        _ => Role::Other,
    };
    match stem.rsplit_once('_') {
        Some((ns, r)) if !ns.is_empty() && role(r) != Role::Other => (ns.to_owned(), role(r)),
        _ => other,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelKind {
    Weapon,
    Character,
    World,
    Sky,
    Prop,
    Library,
}

impl ModelKind {
    pub fn name(self) -> &'static str {
        match self {
            ModelKind::Weapon => "weapon",
            ModelKind::Character => "character",
            ModelKind::World => "world",
            ModelKind::Sky => "sky",
            ModelKind::Prop => "prop",
            ModelKind::Library => "library",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Model {
    /// The file it is in, and its record there.
    pub archive: String,
    pub index: usize,
    pub namespace: String,
    pub name: String,
    pub size: usize,
    pub visuals: usize,
    pub kind: ModelKind,
}

#[derive(Default)]
struct Models {
    list: Vec<Model>,
    /// Which models a name may mean.
    named: HashMap<String, Vec<usize>>,
}

#[derive(Clone)]
pub struct Package {
    /// The ZDB, or the folder.
    pub source: PathBuf,
    pub is_zdb: bool,
    /// The map's own files' namespace.
    pub namespace: Option<String>,
    /// For a map of the first SOCOM, the folder its disc's `RUN` is in.
    pub root: Option<PathBuf>,
    /// The libraries it asks for that are not there.
    pub missing: Vec<String>,
    /// What reads it when it is of a game with files of its own; it has no `files` then.
    pub guest: Option<Arc<dyn Guest>>,
    files: Vec<Arc<File>>,
    models: OnceLock<Arc<Models>>,
}

impl Package {
    /// One with no files.
    pub fn empty() -> Self {
        Self::new(PathBuf::new(), false, std::iter::empty())
    }

    /// Opens a `.ZDB` or `.CDB`, a folder, or the folder a file is in.
    pub fn open(path: &Path) -> Res<Self> {
        let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
        if let Some(guest) = guest(path)? {
            let source = guest.source().unwrap_or(path);
            // A disc image has the files, but is not a package of them.
            let is_image = store::split(source).is_some_and(|(_, inside)| inside.is_empty());
            let alone = store::is_file(source) && !is_image;
            let mut p = Self::new(source.to_owned(), alone, std::iter::empty());
            p.guest = Some(guest);
            return Ok(p);
        }
        if store::is_file(path) && is_archive_name(&path.to_string_lossy()) {
            let archive = Archive::parse(&store::read(path).map_err(fail)?)?;
            let files = archive
                .entries
                .iter()
                .map(|e| File::new(e.path.clone(), e.data().clone()));
            return Ok(Self::new(path.to_owned(), true, files));
        }
        let dir = match path {
            p if store::is_folder(p) => p,
            p if store::is_file(p) => p.parent().unwrap_or(p),
            _ => return Err(format!("{} does not exist.", path.display())),
        };
        if let Some(map) = socom1::find(dir)? {
            let read = |(path, name): (PathBuf, String)| {
                let data = store::read(&path).map_err(fail)?;
                Ok(File::named(path.display().to_string(), name, data.into()))
            };
            let files = map.files.into_iter().map(read).collect::<Res<Vec<_>>>()?;
            let mut p = Self::new(dir.to_owned(), false, files.into_iter());
            (p.root, p.missing) = (Some(map.root), map.missing);
            return Ok(p);
        }
        let mut files = Vec::new();
        for item in store::list(dir).map_err(fail)? {
            let name = item.name.to_lowercase();
            // Other packages and films beside it are not part of it, nor are backups of its files.
            if item.is_folder
                || item.size >= LARGEST
                || is_archive_name(&name)
                || [".iso", ".pss", ".bak", ".tmp"]
                    .iter()
                    .any(|e| name.ends_with(e))
            {
                continue;
            }
            let path = dir.join(&item.name);
            let data = store::read(&path).map_err(fail)?;
            files.push(File::new(path.display().to_string(), data.into()));
        }
        files.sort_by_key(|f| f.name.to_lowercase());
        Ok(Self::new(dir.to_owned(), false, files.into_iter()))
    }

    fn new(source: PathBuf, is_zdb: bool, files: impl Iterator<Item = File>) -> Self {
        let mut p = Self {
            source,
            is_zdb,
            namespace: None,
            root: None,
            missing: Vec::new(),
            guest: None,
            files: Vec::new(),
            models: OnceLock::new(),
        };
        for f in files {
            match p.position(&f.name) {
                Some(i) => p.files[i] = Arc::new(f),
                None => p.files.push(Arc::new(f)),
            }
        }
        let stem = p.source.file_stem().unwrap_or_default();
        let stem = stem.to_string_lossy().to_lowercase();
        p.namespace = if p.find(&stem, Role::Textures).is_some() {
            Some(stem)
        } else {
            p.scenes()
                .find(|f| !SUPPORT.contains(&f.namespace.as_str()) && has_world(f))
                .map(|f| f.namespace.clone())
        };
        p
    }

    /// The game it is of.
    pub fn game(&self) -> &'static str {
        match (&self.guest, &self.root) {
            (Some(g), _) => g.game(),
            (_, Some(_)) => "SOCOM",
            _ => "SOCOM II",
        }
    }

    pub fn files(&self) -> &[Arc<File>] {
        &self.files
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.files
            .iter()
            .position(|f| f.name.eq_ignore_ascii_case(name))
    }

    pub fn file(&self, name: &str) -> Res<&File> {
        self.position(name)
            .map(|i| &*self.files[i])
            .ok_or_else(|| format!("The package has no {name}."))
    }

    pub fn find(&self, namespace: &str, role: Role) -> Option<&File> {
        self.files
            .iter()
            .map(|f| &**f)
            .find(|f| f.role == role && f.namespace.eq_ignore_ascii_case(namespace))
    }

    fn scenes(&self) -> impl Iterator<Item = &File> {
        self.files
            .iter()
            .map(|f| &**f)
            .filter(|f| f.role == Role::Scene)
    }

    /// The number of files in it.
    pub fn count(&self) -> usize {
        self.guest.as_ref().map_or(self.files.len(), |g| g.count())
    }

    /// The bytes of a file, by the name edits give it.
    pub fn bytes(&self, name: &str) -> Option<Arc<[u8]>> {
        match &self.guest {
            Some(g) => g.file(name),
            None => Some(self.files[self.position(name)?].data.clone()),
        }
    }

    /// Puts new bytes in a file; what was read from the old ones is read again.
    pub fn replace(&mut self, name: &str, data: Arc<[u8]>) -> Res<Arc<[u8]>> {
        if let Some(g) = &self.guest {
            let before = g.file(name);
            let before = before.ok_or_else(|| format!("The package has no {name}."))?;
            self.guest = Some(g.with(name, data)?);
            return Ok(before);
        }
        let i = self
            .position(name)
            .ok_or_else(|| format!("The package has no {name}."))?;
        let old = &self.files[i];
        let before = old.data.clone();
        if old.role == Role::Models {
            self.models = OnceLock::new();
        }
        self.files[i] = Arc::new(File::named(old.path.clone(), old.name.clone(), data));
        Ok(before)
    }

    // -- the map

    /// The file with the map's scene: its own when that has a world, else the first that has.
    pub fn map_file(&self) -> Res<&File> {
        self.namespace
            .as_deref()
            .and_then(|ns| self.find(ns, Role::Scene))
            .filter(|f| has_world(f))
            .or_else(|| self.scenes().find(|f| has_world(f)))
            .ok_or_else(|| "The package is not a map: no scene in it has a world.".to_owned())
    }

    /// Everything the map places, the scene's things first, then the clutter.
    pub fn instances(&self) -> Res<Vec<Instance>> {
        if let Some(g) = &self.guest {
            return g.instances();
        }
        let has = |name: &str| self.resolve(name).is_some();
        let mut out = Scene::new(self.map_file()?.zed()?).instances(&has);
        out.extend(clutter_instances(&self.clutter()?, &has));
        Ok(out)
    }

    pub fn clutter(&self) -> Res<Vec<clutter::Placement>> {
        match self.file(CLUTTER) {
            Ok(f) => Ok(clutter::parse(f.zed()?)),
            Err(_) => Ok(Vec::new()),
        }
    }

    /// The file with the AI maps and the points.
    pub fn aimaps(&self) -> Res<&File> {
        self.files
            .iter()
            .map(|f| &**f)
            .find(|f| f.name.to_lowercase().ends_with(".mps"))
            .ok_or_else(|| "The package has no AIMAPS.MPS.".to_owned())
    }

    pub fn points(&self) -> Vec<points::Point> {
        if let Some(g) = &self.guest {
            return g.points();
        }
        self.aimaps()
            .map(|f| points::points(&f.data))
            .unwrap_or_default()
    }

    // -- models

    fn index(&self) -> &Models {
        self.models.get_or_init(|| {
            let mut m = Models::default();
            let mut files: Vec<&Arc<File>> = self
                .files
                .iter()
                .filter(|f| f.role == Role::Models)
                .collect();
            files.sort_by_key(|f| f.name.to_uppercase());
            for f in files {
                let Ok(z) = f.zed() else { continue };
                let mut i = 0;
                while i < z.nodes.len() {
                    let n = &z.nodes[i];
                    if !n.data.is_empty() || n.children > 0 {
                        m.list.push(Model {
                            archive: f.name.clone(),
                            index: i,
                            namespace: f.namespace.clone(),
                            name: n.name.clone(),
                            size: n.data.len(),
                            visuals: chains_of(z, i).len(),
                            kind: self.kind_of(&f.namespace, &n.name),
                        });
                    }
                    i = z.end(i);
                }
            }
            for (i, model) in m.list.iter().enumerate() {
                for v in variants(&model.name) {
                    m.named.entry(v).or_default().push(i);
                }
            }
            Arc::new(m)
        })
    }

    fn kind_of(&self, namespace: &str, name: &str) -> ModelKind {
        match namespace {
            "weap" => ModelKind::Weapon,
            "clib" | "flib" => ModelKind::Character,
            _ if name.to_lowercase().starts_with("mesh_") => ModelKind::Character,
            "worl" => ModelKind::World,
            _ if is_sky(name) => ModelKind::Sky,
            ns if Some(ns) == self.namespace.as_deref() => ModelKind::Prop,
            _ => ModelKind::Library,
        }
    }

    pub fn models(&self) -> &[Model] {
        match &self.guest {
            Some(g) => g.models(),
            None => &self.index().list,
        }
    }

    pub fn model(&self, archive: &str, name: &str) -> Option<&Model> {
        self.models()
            .iter()
            .find(|m| m.name == name && m.archive.eq_ignore_ascii_case(archive))
    }

    /// The model a scene's or the clutter's name means; the map's own come first.
    pub fn resolve(&self, name: &str) -> Option<&Model> {
        if let Some(g) = &self.guest {
            return g.resolve(name);
        }
        let index = self.index();
        variants(name)
            .iter()
            .find_map(|v| index.named.get(v))
            .map(|found| {
                let own = found
                    .iter()
                    .find(|i| matches!(index.list[**i].kind, ModelKind::Prop | ModelKind::World));
                &index.list[*own.unwrap_or(&found[0])]
            })
    }

    /// The scene that defines a model, and its node there: its own file's first, then any.
    pub fn definition(&self, model: &Model) -> Option<(&File, usize)> {
        let own = if model.namespace == "worl" {
            self.map_file().ok()
        } else {
            self.find(&model.namespace, Role::Scene)
        };
        own.into_iter()
            .chain(self.scenes())
            .find_map(|f| Some((f, find_node(f, &model.name)?)))
    }

    /// What a model draws, in its own space.
    pub fn mesh(&self, model: &Model) -> Res<Vec<Chunk>> {
        if let Some(g) = &self.guest {
            return g.mesh(model);
        }
        let z = self.file(&model.archive)?.zed()?;
        let data = &z.nodes[model.index].data;
        if let Some(at) = character::start(z, model.index) {
            let skeleton = Arc::new(character::skeleton(self, model)?);
            return character::chunks(data, at, &skeleton);
        }
        let chains = parse_chains(data, &chains_of(z, model.index));
        if chains.is_empty() {
            return Err(format!("{} has nothing that draws it.", model.name));
        }
        let definition = self.definition(model);
        let scene = match definition {
            Some((f, node)) => Some((Scene::new(f.zed()?), node)),
            None => None,
        };
        let keys: Vec<&str> = chains.iter().map(|c| c.key.as_str()).collect();
        let places = scene
            .as_ref()
            .map(|(s, node)| s.placements(*node, &keys))
            .unwrap_or_default();
        let unit = match scene.as_ref().and_then(|(s, node)| s.flags(*node)) {
            Some(flags) => Unit::of_flags(flags),
            None if model.kind == ModelKind::World => Unit::Sixteenth,
            None => Unit::Normalised,
        };
        let mut out = Vec::new();
        for c in &chains {
            let place = places.get(&c.key.to_lowercase());
            // A drawing may list a batch twice, for another way to draw it.
            let mut seen = Vec::new();
            for s in &c.sections {
                for b in &s.batches {
                    if seen.contains(&b.offset) {
                        continue;
                    }
                    seen.push(b.offset);
                    let matrix = place.map_or(IDENTITY, |p| p.matrix);
                    let mut chunk =
                        read_batch(data, b, place.and_then(|p| p.unit).unwrap_or(unit), &matrix)?;
                    chunk.visual.clone_from(&c.key);
                    chunk.node = place.map(|p| p.node.to_owned());
                    chunk.texture.clone_from(&s.texture);
                    chunk.blend = s.blend;
                    out.push(chunk);
                }
            }
        }
        Ok(out)
    }

    // -- textures

    /// The files a model's textures are looked for in first.
    pub fn texture_namespace<'a>(&'a self, namespace: &'a str) -> Option<&'a str> {
        if let Some(g) = &self.guest {
            return g.by_namespace().then_some(namespace);
        }
        if namespace == "worl" {
            self.namespace.as_deref()
        } else {
            self.find(namespace, Role::Textures)
                .map(|f| f.namespace.as_str())
        }
    }

    /// Every texture's name, data and file.
    pub fn textures(&self) -> impl Iterator<Item = (&str, &[u8], &File)> {
        self.files
            .iter()
            .map(|f| &**f)
            .filter(|f| f.role == Role::Textures)
            .filter_map(|f| Some((f, f.zed().ok()?)))
            .flat_map(|(f, z)| {
                z.nodes.windows(2).filter_map(move |n| {
                    (n[1].name == "texdat" && !n[1].data.is_empty()).then_some((
                        n[0].name.as_str(),
                        n[1].data.as_slice(),
                        f,
                    ))
                })
            })
    }

    /// Every texture as a list shows it.
    pub fn texture_list(&self) -> Vec<Listed> {
        if let Some(g) = &self.guest {
            return g.textures();
        }
        self.textures()
            .map(|(name, data, f)| Listed {
                name: name.to_owned(),
                namespace: f.namespace.clone(),
                archive: f.name.clone(),
                header: texture::parse_header(data),
            })
            .collect()
    }

    /// The textures to choose from for a model: all, but for a game with very many.
    pub fn textures_for(&self, model: Option<&Model>) -> Vec<Listed> {
        let near = self.guest.as_ref().and_then(|g| g.textures_of(model));
        near.unwrap_or_else(|| self.texture_list())
    }

    pub fn has_texture(&self, name: &str) -> bool {
        if let Some(g) = &self.guest {
            return g.has_texture(name);
        }
        self.textures().any(|(n, ..)| n.eq_ignore_ascii_case(name))
    }

    /// A texture's data and its file; `prefer`'s when several files have the name.
    pub fn texture_data(&self, name: &str, prefer: Option<&str>) -> Option<(&[u8], &File)> {
        let named: Vec<_> = self
            .textures()
            .filter(|(n, ..)| n.eq_ignore_ascii_case(name))
            .collect();
        let own = named
            .iter()
            .find(|(.., f)| Some(f.namespace.as_str()) == prefer);
        own.or(named.first()).map(|(_, data, f)| (*data, *f))
    }

    /// The colours a texture's data is drawn with.
    pub fn colors_of(&self, data: &[u8], file: &File) -> Option<texture::Palette> {
        let id = texture::parse_header(data).ok()?.palette?;
        Some(self.palette(&file.namespace, id)?.0)
    }

    /// A texture as the game shows it, and its namespace.
    pub fn texture(&self, name: &str, prefer: Option<&str>) -> Res<(Texture, &str)> {
        if let Some(g) = &self.guest {
            return Ok((g.texture(name, prefer)?, ""));
        }
        let (data, file) = self
            .texture_data(name, prefer)
            .ok_or_else(|| format!("The package has no texture {name}."))?;
        let palette = self.colors_of(data, file);
        Ok((texture::decode(data, palette.as_ref())?, &file.namespace))
    }

    /// A palette's colours as they are stored, and its kind, which says how they are.
    pub fn palette_data(&self, namespace: &str, id: u32) -> Option<(&[u8], u32)> {
        let name = format!("texpal_{id}");
        let of = |f: &File| -> Option<(usize, u32)> {
            let z = f.zed().ok()?;
            let at = z.nodes.iter().position(|n| n.name == name)?;
            let near = || z.nodes.iter().enumerate().skip(at + 1).take(3);
            let (buf, n) = near().find(|(_, n)| n.name == "buf")?;
            let par = near().find(|(_, n)| n.name == "par");
            let kind = par.and_then(|(_, p)| crate::bytes::u32(&p.data, 4).ok());
            let usual = if n.data.len() >= 1024 { 0x400 } else { 0x20200 };
            Some((buf, kind.unwrap_or(usual)))
        };
        let files = || self.files.iter().filter(|f| f.role == Role::Palettes);
        let own = files().filter(|f| f.namespace.eq_ignore_ascii_case(namespace));
        let (f, (buf, kind)) = own.chain(files()).find_map(|f| Some((f, of(f)?)))?;
        Some((&f.zed().ok()?.nodes[buf].data, kind))
    }

    /// A palette's colours and whether they are of 32 bits; a namespace's own first, then any.
    pub fn palette(&self, namespace: &str, id: u32) -> Option<(texture::Palette, bool)> {
        let name = format!("texpal_{id}");
        let of = |f: &File| {
            let z = f.zed().ok()?;
            let at = z.nodes.iter().position(|n| n.name == name)?;
            let buf = z.nodes[at + 1..].iter().take(3).find(|n| n.name == "buf")?;
            Some((
                texture::parse_palette(&buf.data).ok()?,
                buf.data.len() >= 1024,
            ))
        };
        let own = self.find(namespace, Role::Palettes).and_then(of);
        let mut all = self.files.iter().filter(|f| f.role == Role::Palettes);
        own.or_else(|| all.find_map(|f| of(f)))
    }
}

/// The reader of another game's files that knows `path`.
fn guest(path: &Path) -> Res<Option<Arc<dyn Guest>>> {
    if let Some(g) = Ca::open(path)? {
        return Ok(Some(Arc::new(g)));
    }
    if let Some(g) = Gta::open(path)? {
        return Ok(Some(Arc::new(g)));
    }
    if let Some(g) = Ftb3::open(path)? {
        return Ok(Some(Arc::new(g)));
    }
    Ok(Swbf::open(path)?.map(|g| Arc::new(g) as Arc<dyn Guest>))
}

fn find_node(f: &File, name: &str) -> Option<usize> {
    Scene::new(f.zed().ok()?).find(name)
}

fn has_world(f: &File) -> bool {
    find_node(f, "worldmodel").is_some()
}

/// Whether an instance can be moved: the clutter, and the props the scene places.
pub fn is_movable(i: &Instance) -> bool {
    match i.kind {
        _ if i.fixed => false,
        _ if matches!(i.at, At::Placed(_)) => true,
        InstanceKind::Clutter => true,
        InstanceKind::Reference => !is_sky(&i.model),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    #[test]
    fn a_zdb_and_a_folder_hold_the_same_map() {
        let dir = Folder::new("package");
        for path in [dir.zdb(), dir.loose()] {
            let p = Package::open(&path).unwrap();
            assert_eq!(p.namespace.as_deref(), Some("tst"));
            let names: Vec<_> = p.instances().unwrap().into_iter().map(|i| i.path).collect();
            assert_eq!(
                names,
                [
                    "/worldmodel",
                    "/worldmodel/crate_1",
                    "/worldmodel/crate_2",
                    "/clutter/tree/0",
                    "/clutter/tree/1"
                ]
            );
            let m = p.resolve("CRATE_9").unwrap();
            assert_eq!((m.name.as_str(), m.kind), ("crate", ModelKind::Prop));
            assert_eq!(p.mesh(m).unwrap()[0].node.as_deref(), Some("crate"));
            assert!(p.texture("WOOD.tif", None).unwrap().0.palette_found);
        }
        assert!(Package::open(&dir.0.join("none.zdb")).is_err());
    }

    #[test]
    fn files_have_roles_by_name() {
        assert_eq!(role_of("M51_MDL(2).ZED"), ("m51".into(), Role::Models));
        assert_eq!(role_of("MP_1_GEO.zed"), ("mp_1".into(), Role::Scene));
        assert_eq!(role_of("M51.ZED").1, Role::Other);
        assert_eq!(role_of("_GEO.ZED").1, Role::Other);
    }
}
