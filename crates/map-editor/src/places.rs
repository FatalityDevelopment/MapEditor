//! What the Asset Viewer browses: folders, disc images, packages, archives and the records in them, each a place, and
//! what is in a place to look at.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::u32,
    matrix::{Matrix, position_of},
    media::{card, movie, program, screen, sound},
    picture::Picture,
    store,
    zipper::{
        clutter::{self, Placement},
        effects,
        geo::{Scene as Geo, ascii, bounds, transform},
        motion::Clip,
        package::{File, Package},
        points,
        rdr::Rdr,
        texture,
        zdb::{Archive, is_archive_name},
        zed::{self, Zed},
    },
};

/// An archive on the disk larger than this is read a record at a time.
const WHOLE: u64 = 64 << 20;
const HEAD: usize = 512;

/// A folder or a file, or, with `inner`, a record in the file: the place of the record in the file, then of the record
/// in that, and so on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Place {
    pub path: PathBuf,
    pub inner: Vec<usize>,
}

impl Place {
    pub fn of(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            inner: Vec::new(),
        }
    }

    pub fn record(&self, i: usize) -> Self {
        let mut out = self.clone();
        out.inner.push(i);
        out
    }

    /// What it is in.
    pub fn up(&self) -> Option<Self> {
        let mut out = self.clone();
        if out.inner.pop().is_none() {
            out.path = self.path.parent()?.to_owned();
        }
        (!out.path.as_os_str().is_empty()).then_some(out)
    }

    /// The package edits of it are made in: the archive with a map, or a loose file's folder.
    pub fn package(&self) -> PathBuf {
        match is_archive_name(&self.path.to_string_lossy()) {
            true => self.path.clone(),
            false => self.path.parent().unwrap_or(&self.path).to_owned(),
        }
    }

    fn is_package(&self) -> bool {
        is_archive_name(&self.path.to_string_lossy())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Folder,
    Disc,
    Package,
    Models,
    Textures,
    Palettes,
    Scene,
    Clips,
    Effects,
    Clutter,
    Archive,
    /// An empty record, which groups those after it.
    Group,
    Table,
    AiMaps,
    Sound,
    Bank,
    Movie,
    Screen,
    Icon,
    SaveTitle,
    Program,
    Text,
    Other,
    Model,
    Texture,
    Palette,
    Clip,
}

impl Kind {
    pub fn name(self) -> &'static str {
        use Kind::*;
        match self {
            Folder => "folder",
            Disc => "disc",
            Package => "package",
            Models => "models",
            Textures => "textures",
            Palettes => "palettes",
            Scene => "scene",
            Clips => "clips",
            Effects => "effects",
            Clutter => "clutter",
            Archive => "archive",
            Group => "group",
            Table => "table",
            AiMaps => "AI maps",
            Sound => "sound",
            Bank => "sound bank",
            Movie => "movie",
            Screen => "screen",
            Icon => "icon",
            SaveTitle => "save title",
            Program => "program",
            Text => "text",
            Other => "file",
            Model => "model",
            Texture => "texture",
            Palette => "palette",
            Clip => "clip",
        }
    }

    /// Whether it is gone into rather than looked at.
    pub fn is_open(self) -> bool {
        use Kind::*;
        matches!(
            self,
            Folder
                | Disc
                | Package
                | Models
                | Textures
                | Palettes
                | Scene
                | Clips
                | Effects
                | Clutter
                | Archive
        )
    }

    fn by_name(name: &str) -> Self {
        let n = name.to_uppercase();
        let end = |e: &str| n.ends_with(e);
        let role = |r: &str| end(&format!("_{r}.ZED"));
        match n.as_str() {
            "ICON.SYS" => return Kind::SaveTitle,
            "CLUTTER.ZAR" => return Kind::Clutter,
            "MOTION_S.ZAR" | "MOTION_P.ZAR" => return Kind::Clips,
            _ if is_archive_name(&n) => return Kind::Package,
            _ => {}
        }
        for (kind, r) in [
            (Kind::Models, "MDL"),
            (Kind::Textures, "TXR"),
            (Kind::Palettes, "PAL"),
            (Kind::Scene, "GEO"),
        ] {
            if role(r) {
                return kind;
            }
        }
        if end("ZANIM.ZAR") {
            return Kind::Effects;
        }
        match n.rsplit_once('.').map_or("", |e| e.1) {
            "ISO" => Kind::Disc,
            "ZED" | "ZAR" => Kind::Archive,
            "RDR" => Kind::Table,
            "MPS" => Kind::AiMaps,
            "VAG" => Kind::Sound,
            "BNK" | "BD" => Kind::Bank,
            "PSS" => Kind::Movie,
            "RAW" | "RGB" => Kind::Screen,
            "ICO" => Kind::Icon,
            "ELF" | "IRX" => Kind::Program,
            _ => Kind::Other,
        }
    }

    fn is_archive(self) -> bool {
        use Kind::*;
        matches!(
            self,
            Models | Textures | Palettes | Scene | Clips | Effects | Clutter | Archive
        )
    }

    /// By its name and, when they are known, its first bytes, which a name may be wrong about.
    pub fn of(name: &str, head: Option<&[u8]>) -> Self {
        let kind = Self::by_name(name);
        let Some(d) = head.filter(|d| !d.is_empty()) else {
            return kind;
        };
        let wrong = (kind.is_archive() && !zed::is_zed(d))
            || (kind == Kind::SaveTitle && !d.starts_with(b"PS2D"));
        if kind != Kind::Other && !wrong {
            return kind;
        }
        match d {
            _ if d.starts_with(b"\x7FELF") => Kind::Program,
            _ if d.starts_with(b"VAGp") => Kind::Sound,
            _ if d.starts_with(b"PS2D") => Kind::SaveTitle,
            _ if d.get(0x18..0x1C) == Some(b"SBlk") => Kind::Bank,
            _ if card::is_icon(d) => Kind::Icon,
            _ if zed::is_zed(d) => Kind::Archive,
            _ if program::is_text(d) => Kind::Text,
            _ => Kind::Other,
        }
    }
}

/// What a line of a list stands for in its package, besides a place.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Thing {
    Model { archive: String, name: String },
    Texture { archive: String, name: String },
    Palette { archive: String, id: u32 },
    Clip { name: String, own: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub detail: String,
    pub place: Place,
    pub thing: Option<Thing>,
}

/// A size as it is read.
pub fn sized(n: u64) -> String {
    let n = n as f64;
    match n {
        _ if n < 1024. => format!("{n} B"),
        _ if n < 1048576. => format!("{:.1} KB", n / 1024.),
        _ if n < 1073741824. => format!("{:.1} MB", n / 1048576.),
        _ => format!("{:.2} GB", n / 1073741824.),
    }
}

/// Something with bytes: a file, or a record of one.
struct Holder<'a> {
    place: &'a Place,
    /// The package edits of it are made in, when that is open.
    open: Option<&'a Package>,
}

impl<'a> Holder<'a> {
    fn fail(&self, e: std::io::Error) -> String {
        format!("{} cannot be read: {e}", self.place.path.display())
    }

    /// The file of the open package that has it, and the way from there.
    fn file(&self) -> Res<Option<(&'a Arc<File>, &'a [usize])>> {
        let Some(p) = self.open else {
            return Ok(None);
        };
        let inner = &self.place.inner[..];
        if self.place.is_package() {
            let Some((first, rest)) = inner.split_first() else {
                return Ok(None);
            };
            let f = p.files().get(*first);
            return f.map(|f| Some((f, rest))).ok_or_else(gone);
        }
        let name = self.place.path.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let same = |f: &&Arc<File>| f.name.eq_ignore_ascii_case(&name);
        Ok(p.files().iter().find(same).map(|f| (f, inner)))
    }

    fn name(&self) -> Res<String> {
        let own = || {
            let name = self.place.path.file_name();
            let name = name.unwrap_or(self.place.path.as_os_str());
            name.to_string_lossy().into_owned()
        };
        if self.place.inner.is_empty() {
            return Ok(own());
        }
        match self.file()? {
            Some((f, [])) => Ok(f.name.clone()),
            Some((f, way)) => name_in(&f.data, way),
            None if self.place.is_package() => {
                let a = self.archive()?;
                let e = a.entries.get(self.place.inner[0]).ok_or_else(gone)?;
                match &self.place.inner[1..] {
                    [] => Ok(e.name().to_owned()),
                    way => name_in(e.data(), way),
                }
            }
            None => {
                let (first, rest) = self.place.inner.split_first().ok_or_else(gone)?;
                let r = self.record(*first)?;
                match rest {
                    [] => Ok(r.name),
                    way => name_in(&self.read(&r, u64::MAX)?, way),
                }
            }
        }
    }

    fn archive(&self) -> Res<Archive> {
        let mut a = Archive::parse(&store::read(&self.place.path).map_err(|e| self.fail(e))?)?;
        // As an open package has them: of two with the same name, the last in the place of the first.
        let mut i = 0;
        while i < a.entries.len() {
            let name = a.entries[i].name().to_lowercase();
            let first = a.entries[..i]
                .iter()
                .position(|e| e.name().to_lowercase() == name);
            match first {
                Some(first) => a.entries[first] = a.entries.remove(i),
                None => i += 1,
            }
        }
        Ok(a)
    }

    /// The table of a loose archive, of any size.
    fn records(&self) -> Res<Vec<zed::Record>> {
        let path = &self.place.path;
        let size = store::size(path).map_err(|e| self.fail(e))?;
        zed::records(size, |at, len| {
            store::read_part(path, at, len).map_err(|e| self.fail(e))
        })
    }

    fn record(&self, i: usize) -> Res<zed::Record> {
        let mut all = self.records()?;
        if i >= all.len() {
            return Err(gone());
        }
        Ok(all.swap_remove(i))
    }

    fn read(&self, r: &zed::Record, most: u64) -> Res<Vec<u8>> {
        let len = r.size.min(most) as usize;
        store::read_part(&self.place.path, r.at, len).map_err(|e| self.fail(e))
    }

    /// Up to `most` of its bytes, and how many it has.
    fn bytes(&self, most: u64) -> Res<(Arc<[u8]>, u64)> {
        let cut = |d: &[u8]| -> (Arc<[u8]>, u64) {
            let len = (d.len() as u64).min(most) as usize;
            (d[..len].into(), d.len() as u64)
        };
        match self.file()? {
            Some((f, [])) if f.data.len() as u64 <= most => {
                Ok((f.data.clone(), f.data.len() as u64))
            }
            Some((f, way)) => Ok(cut(&data_in(&f.data, way)?)),
            None if self.place.inner.is_empty() => {
                let path = &self.place.path;
                let d = store::read_part(path, 0, most.min(usize::MAX as u64) as usize);
                let size = store::size(path);
                Ok((
                    d.map_err(|e| self.fail(e))?.into(),
                    size.map_err(|e| self.fail(e))?,
                ))
            }
            None if self.place.is_package() => {
                let a = self.archive()?;
                let e = a.entries.get(self.place.inner[0]).ok_or_else(gone)?;
                Ok(cut(&data_in(e.data(), &self.place.inner[1..])?))
            }
            None => {
                let r = self.record(self.place.inner[0])?;
                match &self.place.inner[1..] {
                    [] => Ok((self.read(&r, most)?.into(), r.size)),
                    way => Ok(cut(&data_in(&self.read(&r, u64::MAX)?, way)?)),
                }
            }
        }
    }
}

fn gone() -> String {
    "That record is no longer there.".into()
}

fn data_in(d: &[u8], way: &[usize]) -> Res<Vec<u8>> {
    let Some((first, rest)) = way.split_first() else {
        return Ok(d.to_vec());
    };
    let z = Zed::parse(d)?;
    data_in(&z.nodes.get(*first).ok_or_else(gone)?.data, rest)
}

fn name_in(d: &[u8], way: &[usize]) -> Res<String> {
    let z = Zed::parse(d)?;
    let (first, rest) = way.split_first().ok_or_else(gone)?;
    let n = z.nodes.get(*first).ok_or_else(gone)?;
    match rest {
        [] => Ok(n.name.clone()),
        way => name_in(&n.data, way),
    }
}

pub fn name(place: &Place, open: Option<&Package>) -> Res<String> {
    Holder { place, open }.name()
}

pub fn bytes(place: &Place, open: Option<&Package>) -> Res<Arc<[u8]>> {
    Ok(Holder { place, open }.bytes(u64::MAX)?.0)
}

pub fn kind(place: &Place, open: Option<&Package>) -> Res<Kind> {
    if place.inner.is_empty() && store::is_folder(&place.path) {
        return Ok(Kind::Folder);
    }
    let h = Holder { place, open };
    let name = h.name()?;
    match Kind::by_name(&name) {
        k @ (Kind::Disc | Kind::Package | Kind::Movie) => Ok(k),
        _ => Ok(Kind::of(&name, Some(&h.bytes(HEAD as u64)?.0))),
    }
}

/// Whether what a place lists comes from the package it is in, which then has to be open.
pub fn needs_package(place: &Place, kind: Kind) -> bool {
    let near = place.inner.len() <= place.is_package() as usize;
    kind == Kind::Package || (near && matches!(kind, Kind::Models | Kind::Textures))
}

/// What is in a place. `open` is the package its edits are made in, when that is open.
pub fn list(place: &Place, open: Option<&Package>) -> Res<Vec<Entry>> {
    let kind = kind(place, open)?;
    if matches!(kind, Kind::Folder | Kind::Disc) {
        return folder(place);
    }
    let entry = |i: usize, name: &str, data: Option<&[u8]>, size: u64| Entry {
        name: name.to_owned(),
        kind: match size {
            0 => Kind::Group,
            _ => Kind::of(name, data.map(|d| &d[..d.len().min(HEAD)])),
        },
        size,
        detail: String::new(),
        place: place.record(i),
        thing: None,
    };
    let h = Holder { place, open };
    if kind == Kind::Package && place.inner.is_empty() {
        let of = |i: usize, name: &str, d: &[u8]| entry(i, name, Some(d), d.len() as u64);
        return Ok(match open {
            Some(p) => {
                let all = p.files().iter().enumerate();
                all.map(|(i, f)| of(i, &f.name, &f.data)).collect()
            }
            None => {
                let a = h.archive()?;
                let all = a.entries.iter().enumerate();
                all.map(|(i, e)| of(i, e.name(), e.data())).collect()
            }
        });
    }
    if !kind.is_open() {
        return Err(format!("{} is not an archive.", h.name()?));
    }
    // A large loose archive is only its table.
    if place.inner.is_empty()
        && h.file()?.is_none()
        && store::size(&place.path).map_err(|e| h.fail(e))? > WHOLE
    {
        let all = h.records()?.into_iter().enumerate();
        return Ok(all.map(|(i, r)| entry(i, &r.name, None, r.size)).collect());
    }
    let data = h.bytes(u64::MAX)?.0;
    let z = Zed::parse(&data)?;
    let file = h.name()?;
    if let Some(p) = open.filter(|_| needs_package(place, kind)) {
        return Ok(things(p, &file, kind, place));
    }
    let all = z.nodes.iter().enumerate();
    Ok(all
        .map(|(i, n)| {
            let mut e = entry(i, &n.name, Some(&n.data), n.data.len() as u64);
            if kind == Kind::Clips
                && let Ok(c) = Clip::parse(&n.data)
            {
                e.kind = Kind::Clip;
                e.detail = format!("{:.2} s, {} bones", c.seconds, c.tracks.len());
                e.thing = Some(Thing::Clip {
                    name: n.name.clone(),
                    own: file.eq_ignore_ascii_case("MOTION_S.ZAR"),
                });
            }
            if kind == Kind::Palettes
                && let Some(id) = n.name.strip_prefix("texpal_").and_then(|n| n.parse().ok())
            {
                e.kind = Kind::Palette;
                e.thing = Some(Thing::Palette {
                    archive: file.clone(),
                    id,
                });
            }
            e
        })
        .collect())
}

fn folder(place: &Place) -> Res<Vec<Entry>> {
    let fail = |e: std::io::Error| format!("{} cannot be read: {e}", place.path.display());
    let all = store::list(&place.path).map_err(fail)?;
    Ok(all
        .into_iter()
        .map(|i| {
            let path = place.path.join(&i.name);
            let kind = match Kind::by_name(&i.name) {
                _ if i.is_folder => Kind::Folder,
                k if k == Kind::Other || k.is_archive() || k == Kind::SaveTitle => {
                    Kind::of(&i.name, store::read_part(&path, 0, HEAD).ok().as_deref())
                }
                k => k,
            };
            Entry {
                name: i.name,
                kind,
                size: i.size,
                detail: String::new(),
                place: Place::of(&path),
                thing: None,
            }
        })
        .collect())
}

/// What the editors see in a file with models or textures.
fn things(p: &Package, file: &str, kind: Kind, place: &Place) -> Vec<Entry> {
    let entry = |name: &str, kind, size: usize, detail: String, thing| Entry {
        name: name.to_owned(),
        kind,
        size: size as u64,
        detail,
        place: place.clone(),
        thing: Some(thing),
    };
    let archive = || file.to_owned();
    if kind == Kind::Models {
        let own = p
            .models()
            .iter()
            .filter(|m| m.archive.eq_ignore_ascii_case(file));
        return own
            .map(|m| {
                let thing = Thing::Model {
                    archive: archive(),
                    name: m.name.clone(),
                };
                entry(&m.name, Kind::Model, m.size, m.kind.name().into(), thing)
            })
            .collect();
    }
    let own = p.textures().filter(|t| t.2.name.eq_ignore_ascii_case(file));
    own.map(|(name, d, _)| {
        let detail = match texture::parse_header(d) {
            Ok(h) => format!("{}×{}, {} bits", h.width, h.height, h.bits()),
            Err(e) => e,
        };
        let thing = Thing::Texture {
            archive: archive(),
            name: name.to_owned(),
        };
        entry(name, Kind::Texture, d.len(), detail, thing)
    })
    .collect()
}

/// Writes `to`, the archive of `package` with a file more or less: `add` is put beside the others, `remove` is the name
/// of the one that goes. `to` can be the archive itself, which keeps the original once.
pub fn repack(package: &Path, add: Option<&Path>, remove: Option<&str>, to: &Path) -> Res<String> {
    if store::split(to).is_some() {
        return Err("A disc image is not written to: choose another file.".into());
    }
    let d =
        store::read(package).map_err(|e| format!("{} cannot be read: {e}", package.display()))?;
    let mut a = Archive::parse(&d)?;
    let mut done = Vec::new();
    if let Some(name) = remove {
        let before = a.entries.len();
        a.entries.retain(|e| !e.name().eq_ignore_ascii_case(name));
        if a.entries.len() == before {
            return Err(format!("The package has no {name}."));
        }
        done.push(format!("Removed {name}"));
    }
    if let Some(path) = add {
        let new =
            store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let first = a.entries.first().map_or("", |e| e.path.as_str());
        let folder = first.rfind(['\\', '/']).map_or("", |i| &first[..=i]);
        let full = format!("{folder}{name}");
        if a.entries
            .iter()
            .any(|e| e.name().eq_ignore_ascii_case(&name))
        {
            return Err(format!("There is a file {name} already."));
        }
        if !name.is_ascii() || full.len() > 63 {
            return Err(format!("{name} is not a name a package can have."));
        }
        a.add(&full, new);
        done.push(format!("Added {name}"));
    }
    crate::safe_file::write(to, &a.to_bytes(), true)?;
    Ok(done.join(", "))
}

// -- looking at one

/// A node of a scene, as its editor shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub depth: usize,
    /// The records with its placement and with the name of the model it places.
    pub params: usize,
    pub reference: Option<(usize, String)>,
    pub matrix: Matrix,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub kind: u32,
    pub flags: u32,
    pub visuals: usize,
}

/// What there is to see of a place.
pub enum View {
    /// Only its facts.
    Nothing,
    Picture(Picture),
    Sound(sound::Sound),
    /// The bank, and where its sounds are.
    Bank(Arc<[u8]>, Vec<(usize, usize)>),
    Movie(movie::Movie),
    Icon(Box<card::Icon>),
    Title(card::Title),
    Program(program::Program),
    Table(Rdr),
    AiMaps(Vec<points::Grid>),
    Text(String),
    Nodes(Vec<Node>),
    Clutter(Vec<Placement>),
    Effects(Vec<effects::Effect>),
    /// The first bytes, and the strings in the first megabyte.
    Bytes(Arc<[u8]>, Vec<String>),
}

pub struct Look {
    pub name: String,
    pub kind: Kind,
    pub facts: Vec<(&'static str, String)>,
    pub view: View,
}

/// As much of a text as is shown.
pub const TEXT: u64 = 512 << 10;
const BYTES: usize = 4096;

pub fn look(place: &Place, open: Option<&Package>) -> Res<Look> {
    let h = Holder { place, open };
    let kind = kind(place, open)?;
    let name = h.name()?;
    let mut facts: Vec<(&'static str, String)> = Vec::new();
    if kind == Kind::Folder {
        let all = store::list(&place.path).map_err(|e| h.fail(e))?;
        let folders = all.iter().filter(|i| i.is_folder).count();
        facts.push(("Folders", folders.to_string()));
        facts.push(("Files", (all.len() - folders).to_string()));
        facts.push(("Size", sized(all.iter().map(|i| i.size).sum())));
        return Ok(Look {
            name,
            kind,
            facts,
            view: View::Nothing,
        });
    }
    let size = h.bytes(0)?.1;
    facts.push(("Size", sized(size)));
    if size == 0 {
        let why = match place.inner.is_empty() {
            true => "Nothing: the file is empty",
            false => "Nothing: it groups the records after it",
        };
        facts.push(("Holds", why.into()));
        return Ok(Look {
            name,
            kind,
            facts,
            view: View::Nothing,
        });
    }
    let mut own = Vec::new();
    let (kind, view) = match view(&h, kind, &mut own) {
        Ok(v) => (kind, v),
        // One that is not what its name says is still bytes.
        Err(e) => {
            own = vec![("Problem", format!("It is not read as {}: {e}", kind.name()))];
            (Kind::Other, bytes_of(&h)?)
        }
    };
    facts.extend(own);
    Ok(Look {
        name,
        kind,
        facts,
        view,
    })
}

fn bytes_of(h: &Holder) -> Res<View> {
    let d = h.bytes(1 << 20)?.0;
    let strings = program::strings(&d, 600);
    Ok(View::Bytes(d[..d.len().min(BYTES)].into(), strings))
}

fn view(h: &Holder, kind: Kind, facts: &mut Vec<(&'static str, String)>) -> Res<View> {
    let all = || -> Res<Arc<[u8]>> { Ok(h.bytes(u64::MAX)?.0) };
    let count = |n: usize| n.to_string();
    let near = h.place.inner.is_empty();
    Ok(match kind {
        Kind::Disc => {
            let d = store::disc(&h.place.path).map_err(|e| h.fail(e))?;
            facts.push(("Game", d.game().into()));
            facts.push(("Files", count(d.files.len())));
            View::Nothing
        }
        Kind::Package if near => {
            match h.open {
                Some(p) => {
                    facts.push(("Files", count(p.files().len())));
                    if let Some(n) = &p.namespace {
                        facts.push(("Map", n.to_uppercase()));
                    }
                    facts.push(("Models", count(p.models().len())));
                }
                None => facts.push(("Files", count(h.archive()?.entries.len()))),
            }
            View::Nothing
        }
        Kind::Table => {
            let r = Rdr::parse(&all()?)?;
            facts.push(("Values", count(r.len())));
            View::Table(r)
        }
        Kind::AiMaps => {
            let d = all()?;
            let grids = points::grids(&d);
            facts.push(("AI maps", count(grids.len())));
            facts.push(("Points", count(points::points(&d).len())));
            View::AiMaps(grids)
        }
        Kind::Sound => {
            let (s, name) = sound::vag(&all()?)?;
            facts.push(("Rate", format!("{} Hz", s.rate)));
            facts.push(("Length", format!("{:.2} s", s.seconds())));
            if !name.is_empty() {
                facts.push(("Name", name));
            }
            View::Sound(s)
        }
        Kind::Bank => {
            let d = all()?;
            let sounds = sound::bank(&d);
            facts.push(("Sounds", count(sounds.len())));
            View::Bank(d, sounds)
        }
        Kind::Movie if near => {
            let m = movie::read(&h.place.path)?;
            facts.push(("Picture", format!("{}×{}", m.width, m.height)));
            facts.push(("Rate", format!("{} pictures a second", m.rate)));
            let (minutes, seconds) = (m.seconds as u32 / 60, m.seconds as u32 % 60);
            facts.push(("Length", format!("{minutes}:{seconds:02}")));
            let sound = m.sound.clone();
            facts.push(("Sound", sound.unwrap_or_else(|| "None".into())));
            View::Movie(m)
        }
        Kind::Screen => {
            let (p, l) = screen::read(&all()?)?;
            facts.push(("Picture", format!("{}×{}", l.width, l.height)));
            facts.push(("Bits", count(l.each * 8)));
            View::Picture(p)
        }
        Kind::Icon => {
            let i = card::Icon::parse(&all()?)?;
            facts.push(("Triangles", count(i.positions.len() / 3)));
            facts.push((
                "Moves",
                match i.shapes {
                    1 => "No".into(),
                    n => format!("Between {n} shapes; the first is shown"),
                },
            ));
            let texture = match (&i.texture, i.is_packed()) {
                (None, _) => "None",
                (_, true) => "128×128, packed",
                _ => "128×128",
            };
            facts.push(("Texture", texture.into()));
            View::Icon(Box::new(i))
        }
        Kind::SaveTitle => View::Title(card::Title::parse(&all()?).ok_or("it has no title")?),
        Kind::Program => {
            let p = program::read(&all()?).ok_or("it has no header")?;
            facts.push(("Kind", p.kind.clone()));
            facts.push(("Starts at", format!("{:#010X}", p.entry)));
            facts.extend(p.module.clone().map(|m| ("Module", m)));
            View::Program(p)
        }
        Kind::Text => {
            let d = h.bytes(TEXT)?.0;
            facts.push(("Lines", count(d.split(|b| *b == b'\n').count())));
            View::Text(crate::bytes::latin1(&d))
        }
        Kind::Scene => {
            let nodes = nodes(&Zed::parse(&all()?)?);
            let top = nodes.iter().filter(|n| n.depth == 0);
            facts.push(("Models", count(top.count())));
            facts.push(("Nodes", count(nodes.len())));
            View::Nodes(nodes)
        }
        Kind::Clutter => {
            let placed = clutter::parse(&Zed::parse(&all()?)?);
            facts.push(("Placed", count(placed.len())));
            View::Clutter(placed)
        }
        Kind::Effects => {
            let e = effects::parse(&Zed::parse(&all()?)?)?;
            facts.push(("Effects", count(e.len())));
            View::Effects(e)
        }
        k if k.is_archive() => {
            let n = match near && h.file()?.is_none() {
                true => h.records()?.len(),
                false => Zed::parse(&all()?)?.nodes.len(),
            };
            facts.push(("Records", count(n)));
            View::Nothing
        }
        _ => bytes_of(h)?,
    })
}

/// The nodes of a scene, each after the one it is under.
pub fn nodes(z: &Zed) -> Vec<Node> {
    let s = Geo::new(z);
    let parents = z.parents();
    let mut depths = vec![0; z.nodes.len()];
    let mut out = Vec::new();
    for i in 0..z.nodes.len() {
        let depth = parents[i].map_or(0, |p| depths[p]);
        depths[i] = depth;
        if !s.is_node(i) {
            continue;
        }
        depths[i] += 1;
        let params = z.child(i, "nparams").expect("a node has one");
        let d = &z.nodes[params].data;
        let [min, max] = bounds(d).unwrap_or_default();
        let m = transform(d);
        let reference = z.child(i, "model_name");
        let visuals = z.child(i, "visuals");
        out.push(Node {
            name: z.nodes[i].name.clone(),
            depth,
            params,
            reference: reference.map(|r| (r, ascii(&z.nodes[r].data))),
            matrix: m,
            min,
            max,
            kind: u32(d, 88).unwrap_or(0),
            flags: u32(d, 92).unwrap_or(0),
            visuals: visuals.map_or(0, |v| z.nodes[v].children as usize),
        });
    }
    out
}

/// What a place shows, for an AI. `args` narrows it: atom and depth of a table, query, offset and limit of a list,
/// effect for the script of one.
pub fn describe(l: &Look, open: Option<&Package>, args: &Value) -> Res<Value> {
    let query = args["query"].as_str().unwrap_or_default().to_lowercase();
    let has = |name: &str| name.to_lowercase().contains(&query);
    let from = args["offset"].as_u64().unwrap_or(0) as usize;
    let most = args["limit"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
    let mut out = json!({ "name": l.name, "kind": l.kind.name() });
    for (k, v) in &l.facts {
        out[k.to_lowercase()] = json!(v);
    }
    let mut page = |key: &str, all: Vec<Value>| {
        let total = all.len();
        let some: Vec<_> = all.into_iter().skip(from).take(most).collect();
        if from + some.len() < total {
            out["nextOffset"] = json!(from + some.len());
        }
        out["total"] = json!(total);
        out[key] = json!(some);
    };
    match &l.view {
        View::Table(r) => {
            let depth = args["depth"].as_u64().unwrap_or(4) as usize;
            let tree = r.tree();
            let tree = match args["atom"].as_u64() {
                None => &tree,
                Some(a) => atom(&tree, a).ok_or_else(|| format!("The table has no value {a}."))?,
            };
            out["tree"] = cut(tree, depth);
            out["treeNote"] = "[atom, type, value] or [atom, \"list\", count, items]; \"…\" stands for the items of a list \
                               that is deeper than depth (ask with its atom).".into();
        }
        View::AiMaps(all) => page(
            "maps",
            all.iter()
                .enumerate()
                .map(|(i, g)| {
                    json!({
                        "map": i, "name": g.name, "width": g.width, "height": g.height,
                        "min": g.min, "max": g.max, "scale": [g.scale_x, g.scale_z],
                    })
                })
                .collect(),
        ),
        View::Text(t) => out["text"] = json!(t),
        View::Title(t) => {
            out["lines"] = json!(t.lines);
            out["icons"] = json!(t.icons);
        }
        View::Program(p) => page(
            "sections",
            p.sections
                .iter()
                .map(|s| json!({ "name": s.name, "kind": s.kind, "address": s.address, "size": s.size }))
                .collect(),
        ),
        View::Bank(_, all) => page(
            "sounds",
            all.iter()
                .map(|(at, len)| json!({ "offset": at, "size": len }))
                .collect(),
        ),
        View::Nodes(all) => page(
            "nodes",
            all.iter()
                .filter(|n| has(&n.name) || n.reference.as_ref().is_some_and(|r| has(&r.1)))
                .map(|n| {
                    json!({
                        "name": n.name, "depth": n.depth, "record": n.params, "position": position_of(&n.matrix),
                        "min": n.min, "max": n.max, "kind": n.kind, "flags": n.flags, "visuals": n.visuals,
                        "model": n.reference.as_ref().map(|r| json!({ "record": r.0, "name": r.1 })),
                    })
                })
                .collect(),
        ),
        View::Clutter(all) => page(
            "placements",
            all.iter()
                .enumerate()
                .filter(|(_, c)| has(&c.model))
                .map(|(i, c)| {
                    let [x, y, z] = position_of(&c.matrix);
                    json!({
                        "clutterIndex": i, "model": c.model, "position": [x, y, z],
                        "yaw": crate::matrix::yaw_of(&c.matrix), "scale": crate::matrix::scale_of(&c.matrix),
                    })
                })
                .collect(),
        ),
        View::Effects(all) => match args["effect"].as_str() {
            Some(name) => {
                let e = effects::find(all, name)
                    .ok_or_else(|| format!("There is no effect {name}."))?;
                out["effect"] = effects::json(open.ok_or("Open the package to read an effect.")?, e);
            }
            None => page(
                "effects",
                all.iter()
                    .filter(|e| has(&e.name))
                    .map(|e| json!({ "name": e.name, "tracks": e.tracks.len(), "starts": e.starts() }))
                    .collect(),
            ),
        },
        View::Bytes(d, strings) => {
            let hex: String = d.iter().take(256).map(|b| format!("{b:02X}")).collect();
            out["hex"] = json!(hex);
            out["strings"] = json!(strings);
        }
        View::Nothing
        | View::Picture(_)
        | View::Sound(_)
        | View::Movie(_)
        | View::Icon(_) => {}
    }
    Ok(out)
}

fn atom(tree: &Value, wanted: u64) -> Option<&Value> {
    if tree[0].as_u64() == Some(wanted) {
        return Some(tree);
    }
    tree[3].as_array()?.iter().find_map(|t| atom(t, wanted))
}

fn cut(tree: &Value, depth: usize) -> Value {
    match tree[3].as_array() {
        None => tree.clone(),
        Some(_) if depth == 0 => json!([tree[0], tree[1], tree[2], "…"]),
        Some(all) => {
            let all: Vec<_> = all.iter().map(|t| cut(t, depth - 1)).collect();
            json!([tree[0], tree[1], tree[2], all])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{disc, fixture, media, session::Session};

    #[test]
    fn a_disc_is_browsed_down_to_a_value() {
        let dir = fixture::Folder::new("places");
        let zdb = std::fs::read(dir.people()).unwrap();
        dir.tables();
        let weapons = std::fs::read(dir.0.join("ZWEAPON.ZAR")).unwrap();
        let iso = dir.0.join("game.iso");
        let made = disc::sample::disc(&[
            ("SCUS_972.75", media::program::sample::module()),
            ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SCUS_972.75;1\r\n".to_vec()),
            ("RUN/SP/M51/TST.ZDB", zdb),
            ("RUN/ZWEAPON.ZAR", weapons),
            ("RUN/A.VAG", media::sound::sample::vag()),
            ("RUN/B.PSS", media::movie::sample::film()),
            ("RUN/icon.sys", media::card::sample::title()),
            ("RUN/C.ICO", media::card::sample::icon(true)),
        ]);
        std::fs::write(&iso, made).unwrap();
        let top = Place::of(&iso);
        let kinds = |l: &[Entry]| -> Vec<(String, Kind)> {
            l.iter().map(|e| (e.name.clone(), e.kind)).collect()
        };
        let all = list(&top, None).unwrap();
        let expected = [
            ("RUN", Kind::Folder),
            ("SCUS_972.75", Kind::Program),
            ("SYSTEM.CNF", Kind::Text),
        ];
        assert_eq!(kinds(&all), expected.map(|(n, k)| (n.to_owned(), k)));
        assert!(look(&top, None).unwrap().facts[1].1.starts_with("SOCOM II"));
        let run = list(&all[0].place, None).unwrap();
        let found: Vec<Kind> = run.iter().map(|e| e.kind).collect();
        use Kind::*;
        assert_eq!(found, [Folder, Sound, Movie, Icon, SaveTitle, Archive]);
        for e in &run {
            let l = look(&e.place, None).unwrap();
            assert!(
                l.kind == e.kind && !l.facts.iter().any(|f| f.0 == "Problem"),
                "{}",
                e.name
            );
            assert!(describe(&l, None, &json!({})).unwrap()["name"].is_string());
        }

        // Down into a table of a loose archive.
        let weapons = list(&run[5].place, None).unwrap();
        assert_eq!(weapons[0].kind, Table);
        let place = &weapons[0].place;
        assert_eq!(place.inner, [0]);
        assert_eq!(name(place, None).unwrap(), "zweapon.rdr");
        let l = look(place, None).unwrap();
        let d = describe(&l, None, &json!({ "depth": 1 })).unwrap();
        assert_eq!(d["tree"][3][0][3], "…");
        let a = d["tree"][3][0][0].clone();
        assert_eq!(
            describe(&l, None, &json!({ "atom": a })).unwrap()["tree"][0],
            a
        );
        assert_eq!(place.up().unwrap(), run[5].place);

        // The package on the disc opens as one, with the tables beside it.
        let map = iso.join("RUN/SP/M51/TST.ZDB");
        let s = Session::open(&map).unwrap();
        let place = Place::of(&map);
        assert_eq!(place.package(), map);
        let files = list(&place, Some(&s.package)).unwrap();
        assert_eq!(kinds(&files), kinds(&list(&place, None).unwrap()));
        let models = files.iter().find(|e| e.name == "CLIB_MDL.ZED").unwrap();
        assert!(needs_package(&models.place, models.kind));
        let models = list(&models.place, Some(&s.package)).unwrap();
        assert!(
            models
                .iter()
                .any(|m| m.name == "MESH_man" && m.detail == "character")
        );
        for e in &files {
            let l = look(&e.place, Some(&s.package)).unwrap();
            assert!(
                !l.facts.iter().any(|f| f.0 == "Problem"),
                "{}: {:?}",
                e.name,
                l.facts
            );
        }
        let clips = files.iter().find(|e| e.kind == Clips).unwrap();
        let clips = list(&clips.place, None).unwrap();
        assert_eq!(
            (clips[0].kind, clips[0].detail.as_str()),
            (Clip, "1.00 s, 3 bones")
        );
    }

    #[test]
    fn a_package_gets_and_loses_a_file() {
        let dir = fixture::Folder::new("repack");
        let (zdb, to) = (dir.zdb(), dir.0.join("new.zdb"));
        let names = |p: &Path| -> Vec<String> {
            let all = list(&Place::of(p), None).unwrap();
            all.into_iter().map(|e| e.name).collect()
        };
        let mut all = names(&zdb);
        std::fs::write(dir.0.join("NEW.TXT"), "text").unwrap();
        repack(&zdb, Some(&dir.0.join("NEW.TXT")), None, &to).unwrap();
        all.push("NEW.TXT".into());
        assert_eq!(names(&to), all);
        assert!(repack(&to, Some(&dir.0.join("NEW.TXT")), None, &to).is_err());
        repack(&to, None, Some(&all[1]), &to).unwrap();
        all.remove(1);
        assert_eq!(names(&to), all);
        assert!(repack(&to, None, Some("NONE"), &to).is_err());
    }

    #[test]
    fn a_name_can_be_wrong() {
        assert_eq!(Kind::of("A.ZAR", Some(b"plain text")), Kind::Text);
        assert_eq!(Kind::of("A.ZAR", None), Kind::Archive);
        assert_eq!(Kind::of("ICON.SYS", Some(b"PS2X\nname = 1")), Kind::Text);
        assert_eq!(Kind::of("nothing", Some(&[0; 64])), Kind::Other);
        assert_eq!((sized(5), sized(1536)), ("5 B".into(), "1.5 KB".into()));
    }
}
