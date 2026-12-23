//! A character or a weapon alone as a memory card pack, which the game loads beside a map: a library of its model,
//! what defines it, its textures and their palettes, under the name of one the game knows.
//!
//! Textures are numbered from 1 without smaller copies. Palettes are found by number over all that is loaded, the
//! first with a number winning, so a pack has a range of its own from its name.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use serde_json::{Map, Value, json};

use crate::{
    Res,
    bytes::{put, put_u32, slice, to_latin1, u32},
    matrix::{Vec3, apply_direction},
    mesh::unit,
    scene::{cross, dot, sub},
};

use super::{
    character, encode,
    mission::{beside, shared_file},
    model::Chunk,
    package::{File, Model, ModelKind, Package, Role},
    rdr::{self, Rdr},
    save,
    texture::{self, HEADER, Palette, Texture},
    zed::{Tree, Zed},
};

const PALETTES: usize = 32;
const ICON: [usize; 2] = [128, 32];

/// The files of a pack, by their names, and what is worth telling about it.
#[derive(Default, Debug)]
pub struct Pack {
    pub files: Vec<(String, Vec<u8>)>,
    pub about: Value,
    pub warnings: Vec<String>,
}

impl Pack {
    /// Writes it as `<NAME>.CDB` into `dir`, and on `card` when given.
    pub fn write(&self, name: &str, dir: &Path, card: Option<&Path>) -> Res<Vec<PathBuf>> {
        let of = |(file, data): &(String, Vec<u8>)| {
            let path = format!("RUN\\MP\\{}\\{file}", name.to_uppercase());
            (path, data.as_slice().into())
        };
        save::write_files(self.files.iter().map(of).collect(), name, dir, card)
    }

    pub fn json(&self) -> Value {
        let files = self.files.iter();
        let mut out = self.about.clone();
        out["files"] = files
            .map(|(n, d)| json!({ "name": n, "size": d.len() }))
            .collect();
        out["warnings"] = json!(self.warnings);
        out
    }
}

fn crc32(d: &[u8]) -> u32 {
    !d.iter().fold(!0, |crc: u32, b| {
        (0..8).fold(crc ^ *b as u32, |c, _| {
            c >> 1 ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 }
        })
    })
}

/// The first of the palette numbers a pack by this name has.
pub fn first_palette(pack: &str) -> u32 {
    1024 + PALETTES as u32 * (crc32(pack.to_lowercase().as_bytes()) % 480)
}

/// A texture as number `number` of a new library, with another palette when given.
fn renumber(d: &[u8], number: u32, palette: Option<u32>) -> Res<Vec<u8>> {
    let mut out = d.to_vec();
    put_u32(&mut out, 8, number);
    for (at, register, v) in texture::values(d)? {
        let v = match register {
            6 | 7 => {
                let v = v & !0x3FFF | number as u64;
                match palette {
                    Some(p) => v & !(0x3FFF << 37) | (p as u64) << 37,
                    None => v,
                }
            }
            0x14 => v & !(7 << 2),
            0x34 | 0x35 => 0,
            _ => continue,
        };
        put(&mut out, at, &v.to_le_bytes());
    }
    Ok(out)
}

pub fn group(name: &str, children: Vec<Tree>) -> Tree {
    Tree {
        name: name.into(),
        data: Vec::new(),
        children,
    }
}

pub fn leaf(name: &str, data: Vec<u8>) -> Tree {
    Tree {
        name: name.into(),
        data,
        children: Vec::new(),
    }
}

/// A library's four files, with the headers and the order of drawing of one the package has.
pub struct Library {
    /// With nothing in them.
    files: [Zed; 4],
    phase: Tree,
}

const KINDS: [(&str, Role); 4] = [
    ("TXR", Role::Textures),
    ("PAL", Role::Palettes),
    ("GEO", Role::Scene),
    ("MDL", Role::Models),
];

impl Library {
    pub fn of(p: &Package, namespace: &str) -> Res<Self> {
        let file = |k: usize| {
            let (ending, role) = KINDS[k];
            let f = p.find(namespace, role);
            let name = || {
                format!(
                    "The package has no {}_{ending}.ZED.",
                    namespace.to_uppercase()
                )
            };
            f.ok_or_else(name)?.zed()
        };
        let files = [file(0)?, file(1)?, file(2)?, file(3)?];
        let phase = files[0].find("renderphase");
        let phase = phase.ok_or("The package's textures do not say when they are drawn.")?;
        Ok(Self {
            phase: files[0].copy(phase),
            files: files.map(Zed::empty),
        })
    }

    pub fn write(
        &self,
        name: &str,
        textures: Vec<Tree>,
        palettes: Vec<Tree>,
        definition: Vec<Tree>,
        model: Vec<Tree>,
        out: &mut Vec<(String, Vec<u8>)>,
    ) {
        let all = [
            vec![self.phase.clone(), group("textures", textures)],
            vec![group("palettes", palettes)],
            vec![group("models", definition)],
            model,
        ];
        for (k, trees) in all.into_iter().enumerate() {
            let mut z = self.files[k].clone();
            for t in &trees {
                z.add(t);
            }
            out.push((format!("{name}_{}.ZED", KINDS[k].0), z.to_bytes()));
        }
    }
}

fn palette_record(p: &Package, id: u32) -> Option<Tree> {
    let name = format!("texpal_{id}");
    let files = p.files().iter().filter(|f| f.role == Role::Palettes);
    files.into_iter().find_map(|f| {
        let z = f.zed().ok()?;
        Some(z.copy(z.find(&name)?))
    })
}

/// The record a palette has as another number.
fn called(mut t: Tree, id: u32) -> Tree {
    t.name = format!("texpal_{id}");
    for c in t
        .children
        .iter_mut()
        .filter(|c| c.name == "par" && c.data.len() >= 4)
    {
        put_u32(&mut c.data, 0, id);
    }
    t
}

/// The names of the textures these draw with, each once.
fn textures<'a>(chunks: impl Iterator<Item = &'a Chunk>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in chunks.filter_map(|c| c.texture.as_ref()) {
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.clone());
        }
    }
    out
}

/// The textures of a pack and their palettes.
#[derive(Default)]
struct Pictures {
    textures: Vec<Tree>,
    palettes: Vec<Tree>,
    numbers: Vec<(u32, u32)>,
}

impl Pictures {
    /// Adds a texture as `name`. Its palette gets a number of the pack's when `own` says the first of them.
    fn add(
        &mut self,
        p: &Package,
        texture: &str,
        name: &str,
        ns: Option<&str>,
        own: Option<u32>,
    ) -> Res<Option<String>> {
        let Some((data, _)) = p.texture_data(texture, ns) else {
            return Ok(Some(format!(
                "The package has no texture {texture}, so the pack does not either."
            )));
        };
        let number = self.textures.len() as u32 + 1;
        let header = texture::parse_header(data)?;
        let (mut palette, mut problem) = (None, None);
        if let Some(old) = header.palette {
            match self.numbers.iter().find(|(o, _)| *o == old) {
                Some((_, now)) => palette = Some(*now),
                None => match palette_record(p, old) {
                    Some(t) => {
                        if self.numbers.len() == PALETTES {
                            return Err(format!("A pack has at most {PALETTES} palettes."));
                        }
                        let now = own.map_or(old, |own| own + self.numbers.len() as u32);
                        self.numbers.push((old, now));
                        self.palettes.push(called(t, now));
                        palette = Some(now);
                    }
                    None => problem = Some(format!("The package has no palette for {texture}.")),
                },
            }
        }
        let data = renumber(data, number, palette)?;
        self.textures.push(group(name, vec![leaf("texdat", data)]));
        Ok(problem)
    }
}

fn plain(name: &str) -> Res<&str> {
    let name = character::skeleton_name(name.trim());
    let fits = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if fits {
        Ok(name)
    } else {
        Err("The donor is a character's name, of letters, digits and _ (con_pow01).".into())
    }
}

/// A character as edited, under the name of another the game knows: one no map the pack is for loads, so that the
/// game makes this one instead. The mesh with less detail stays behind.
pub fn of_character(p: &Package, m: &Model, donor: &str, pack: &str) -> Res<Pack> {
    save::check_pack_name(pack)?;
    let donor = plain(donor)?;
    let z = p.file(&m.archive)?.zed()?;
    let start = character::start(z, m.index)
        .ok_or_else(|| format!("{} is not a character with bones.", m.name))?;
    let mesh = format!("MESH_{donor}");
    let mut model = z.copy(m.index);
    for c in &mut model.children {
        if c.name.eq_ignore_ascii_case(&format!("{}_START", m.name)) {
            c.name = format!("{mesh}_START");
        }
    }
    model.name.clone_from(&mesh);
    let (file, bones) = character::skeleton_node(p, m)?;
    let mut bones = file.zed()?.copy(bones);
    donor.clone_into(&mut bones.name);

    let mut out = Pack::default();
    let (mut pictures, mut renamed) = (Pictures::default(), Map::new());
    let ns = p.texture_namespace(&m.namespace);
    for (i, name) in textures(p.mesh(m)?.iter()).iter().enumerate() {
        // A name of the pack's own, so that no texture a map has by the old one is drawn instead.
        let own = format!("{}{:x}.tif", pack.to_lowercase(), i + 1);
        let shipped = if own.len() <= name.len() {
            rename(&mut model.data, start, name, &own)?;
            renamed.insert(name.clone(), json!(own));
            &own
        } else {
            out.warnings.push(format!(
                "{name} is too short to be renamed, so a map's own texture of that name can be drawn instead."
            ));
            name
        };
        let problem = pictures.add(p, name, shipped, ns, Some(first_palette(pack)))?;
        out.warnings.extend(problem);
    }
    out.about = json!({
        "pack": pack.to_uppercase(), "mesh": mesh, "skeleton": donor, "renamed": renamed,
        "textures": pictures.textures.iter().map(|t| &t.name).collect::<Vec<_>>(),
        "palettes": pictures.numbers.iter().map(|n| n.1).collect::<Vec<_>>(),
    });
    Library::of(p, &m.namespace)?.write(
        "CLIB",
        pictures.textures,
        pictures.palettes,
        vec![bones],
        vec![model],
        &mut out.files,
    );
    Ok(out)
}

/// Gives the sections that draw with one texture another's name, where the chain of the mesh points at it.
fn rename(d: &mut [u8], start: usize, from: &str, to: &str) -> Res<()> {
    let (mut old, new) = (to_latin1(from), to_latin1(to));
    old.push(0);
    let count = (u32(d, start)? & 0xFFFF) as usize;
    for t in 1..=count {
        let Ok(tag) = u32(d, start + t * 16) else {
            break;
        };
        let at = u32(d, start + t * 16 + 4)? as usize;
        if tag >> 28 & 7 == 1 && slice(d, at, old.len()).is_ok_and(|n| n.eq_ignore_ascii_case(&old))
        {
            d[at..at + old.len()].fill(0);
            put(d, at, &new);
        }
    }
    Ok(())
}

// -- weapons

/// What a weapon's pack changes in the game's tables.
#[derive(Default)]
pub struct Weapon<'a> {
    /// The weapon it takes the place of, by its name there or its model.
    pub donor: &'a str,
    pub name: Option<&'a str>,
    pub caption: Option<&'a str>,
    pub description: Option<&'a str>,
    /// Fields of the weapon, and of its own copy of its ammunition.
    pub stats: Vec<(String, String)>,
    pub ammo: Vec<(String, String)>,
    /// Messages by their keys.
    pub texts: Vec<(String, String)>,
    pub icon: bool,
}

/// The rows of one of the lists of `zweapon.rdr`.
fn rows(r: &Rdr, name: &str) -> Res<Vec<usize>> {
    let root: Vec<usize> = r.children(0).collect();
    let at = root.windows(2).find(|w| r.is_text(w[0], name));
    let at = at.ok_or_else(|| format!("The game's weapons have no {name}."))?[1];
    Ok(r.children(at).filter(|a| r.is_list(*a)).collect())
}

fn row(r: &Rdr, list: &str, keys: &[&str], name: &str) -> Res<usize> {
    let is = |a: &usize| {
        let mut all = keys.iter().filter_map(|k| r.text_of(*a, k));
        all.any(|t| t.eq_ignore_ascii_case(name))
    };
    let found = rows(r, list)?.into_iter().find(is);
    found.ok_or_else(|| format!("The game has no weapon or ammunition {name}."))
}

const NAMES: [&str; 3] = ["InternalName", "DisplayName", "ModelName"];

fn set(r: &mut Rdr, row: usize, key: &str, value: &str) -> Res<()> {
    let list = r.field(row, key).filter(|l| r.is_list(*l));
    let list = list.ok_or_else(|| format!("There is no field {key} to set."))?;
    let first = r.own(list)?;
    r.set_text(first, value).map_err(|e| format!("{key}: {e}"))
}

/// Gives a weapon a copy of its ammunition as its own, so that others keep theirs; the copy's row.
fn own_ammo(r: &mut Rdr, weapon: &str, name: &str) -> Res<usize> {
    let entry = |r: &Rdr| {
        let at = row(r, "ZWEAPON", &NAMES, weapon)?;
        let list = r.field(at, "AMMO_TYPES").filter(|l| r.is_list(*l));
        let list = list.ok_or("The weapon has no ammunition to copy.")?;
        let first = r.children(list).find(|e| r.is_list(*e));
        Ok::<_, String>((list, first.ok_or("The weapon has no ammunition to copy.")?))
    };
    let old = r.text_of(entry(r)?.1, "NAME");
    let old = old.ok_or("The weapon has no ammunition to copy.")?;
    let id = |a: &usize| r.number_of(*a, "ID").unwrap_or_default() as i32;
    let next = rows(r, "ZAMMO")?.iter().map(id).max().unwrap_or_default() + 1;
    let like = row(r, "ZAMMO", &["InternalName"], &old)?;
    r.duplicate(like)?;
    let copy = *rows(r, "ZAMMO")?.last().expect("it was just copied");
    for key in ["InternalName", "DisplayName", "Description"] {
        if r.field(copy, key).is_some() {
            set(r, copy, key, name)?;
        }
    }
    set(r, copy, "ID", &next.to_string())?;
    // The list and the entry can be other weapons' too.
    let list = entry(r)?.0;
    r.own(list)?;
    let own = entry(r)?.1;
    r.own(own)?;
    set(r, own, "NAME", name)?;
    row(r, "ZAMMO", &["InternalName"], name)
}

fn ascii<'a>(text: &'a str, what: &str) -> Res<&'a str> {
    if !text.is_empty() && text.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        Ok(text)
    } else {
        Err(format!("The {what} is plain characters, without accents."))
    }
}

/// A table in a shared file beside the package.
fn table(p: &Package, file: &str) -> Res<(Zed, usize, Rdr)> {
    let z = shared_file(p, file).ok_or_else(|| {
        format!("There is no {file} of the game's in the map's folder or the two above it.")
    })?;
    let is = |n: &super::zed::Node| n.name.to_lowercase().ends_with(".rdr");
    let at = z.nodes.iter().position(is);
    let at = at.ok_or_else(|| format!("{file} has no table."))?;
    let r = Rdr::parse(&z.nodes[at].data)?;
    Ok((z, at, r))
}

fn area(c: &Chunk, t: [u16; 3]) -> Vec3 {
    let [a, b, d] = t.map(|i| c.positions[i as usize]);
    cross(sub(b, a), sub(d, a))
}

fn draws(c: &Chunk) -> bool {
    let has = |n: Vec3| dot(n, n) > 1e-12;
    c.triangles.iter().any(|t| has(area(c, *t)))
}

/// A weapon's model in the place of one the game has: its library, the game's table of weapons, its name in the
/// armoury and its icon.
pub fn of_weapon(p: &Package, m: &Model, w: &Weapon, pack: &str) -> Res<Pack> {
    save::check_pack_name(pack)?;
    if m.kind != ModelKind::Weapon {
        return Err(format!("{} is not a weapon.", m.name));
    }
    let own = pack.to_lowercase();
    let mut out = Pack::default();
    let mut model = p.file(&m.archive)?.zed()?.copy(m.index);
    let (file, node) = p
        .definition(m)
        .ok_or_else(|| format!("{} has no definition in a scene.", m.name))?;
    let definition = file.zed()?.copy(node);

    // What is hidden still names its old texture; it is given one that is there.
    let mesh = p.mesh(m)?;
    let mut names = textures(mesh.iter().filter(|c| draws(c)));
    for unused in textures(mesh.iter()) {
        if names.iter().any(|n| n.eq_ignore_ascii_case(&unused)) {
            continue;
        }
        match names.iter().find(|n| n.len() <= unused.len()) {
            Some(other) => {
                super::import::rename_all(&mut model, &unused, other);
            }
            None => names.push(unused),
        }
    }
    let ns = p.texture_namespace(&m.namespace);
    let mut pictures = Pictures::default();
    for name in &names {
        out.warnings.extend(pictures.add(p, name, name, ns, None)?);
    }
    let used: Vec<u32> = pictures.numbers.iter().map(|n| n.0).collect();
    let library = Library::of(p, &m.namespace)?;
    library.write(
        "WEAP",
        pictures.textures,
        pictures.palettes,
        vec![definition],
        vec![model],
        &mut out.files,
    );

    let mut icon = None;
    if w.icon {
        let first = first_palette(pack);
        let free = (first..).find(|n| !used.contains(n)).unwrap_or(first);
        let name = format!("{own}_icon.tif");
        match add_icon(p, m, &library, &name, free, &mut out.files) {
            Ok(()) => icon = Some(name),
            Err(e) => out.warnings.push(format!("The pack has no icon. {e}")),
        }
    }

    let (mut z, at, mut r) = table(p, "ZWEAPON.ZAR")?;
    let row_of = |r: &Rdr| row(r, "ZWEAPON", &NAMES, w.donor);
    let mut weapon = row_of(&r)?;
    let donor = r.text_of(weapon, "InternalName");
    let donor = donor.unwrap_or_else(|| w.donor.to_owned());
    let (old, old_text) = (
        r.text_of(weapon, "DisplayName"),
        r.text_of(weapon, "Description"),
    );
    set(&mut r, weapon, "ModelName", &m.name)?;
    if let Some(icon) = &icon {
        set(&mut r, weapon, "IconTextureName", icon)?;
    }
    if let Some(name) = w.name {
        set(&mut r, weapon, "DisplayName", ascii(name, "name")?)?;
    }
    let text = w.description.map(str::to_owned);
    let text = text.or_else(|| w.name.map(str::to_uppercase));
    if let Some(text) = &text {
        set(&mut r, weapon, "Description", ascii(text, "description")?)?;
    }
    for (key, value) in &w.stats {
        if ["ModelName", "IconTextureName", "InternalName", "ID"].contains(&key.as_str()) {
            return Err(format!("{key} is the pack's to set."));
        }
        set(&mut r, weapon, key, value)?;
    }
    if !w.ammo.is_empty() {
        let copy = own_ammo(&mut r, &donor, &format!("{own}_ammo"))?;
        for (key, value) in &w.ammo {
            if ["InternalName", "DisplayName", "Description", "ID"].contains(&key.as_str()) {
                return Err(format!("{key} of the ammunition is the pack's to set."));
            }
            set(&mut r, copy, key, value)?;
        }
        weapon = row(&r, "ZWEAPON", &["InternalName"], &donor)?;
    }
    let fields: Map<String, Value> = r
        .fields(weapon)
        .into_iter()
        .filter_map(|(k, _)| Some((k.clone(), r.first_of(weapon, &k)?.json())))
        .collect();
    z.nodes[at].data = r.to_bytes();
    out.files.push(("ZWEAPON.ZAR".into(), z.to_bytes()));

    let mut said = Map::new();
    if w.name.is_some() || w.caption.is_some() || !w.texts.is_empty() {
        let (mut z, at, mut r) = table(p, "LOCALE/STATES/UIMNLOC.ZAR")?;
        let all: Vec<(String, String)> = rdr::messages(&r)
            .into_iter()
            .filter_map(|(k, l)| Some((k, rdr::message(&r, l)?)))
            .collect();
        let mut new: Vec<(String, String)> = Vec::new();
        if let (Some(name), Some(old)) = (w.name, &old) {
            let same = all.iter().filter(|(_, t)| t.eq_ignore_ascii_case(old));
            new.extend(same.map(|(k, _)| (k.clone(), name.to_owned())));
        }
        if let Some(old) = &old_text {
            let ending = format!(": {}", old.to_lowercase());
            for (key, t) in &all {
                let Some(kind) = t.len().checked_sub(ending.len()).filter(|n| *n > 0) else {
                    continue;
                };
                if !t.to_lowercase().ends_with(&ending) {
                    continue;
                }
                let kind = t.get(..kind).unwrap_or_default();
                let made = text.as_ref().map(|t| format!("{kind}: {t}"));
                let made = w.caption.map(str::to_owned).or(made);
                new.extend(made.map(|t| (key.clone(), t)));
            }
        }
        new.extend(w.texts.iter().cloned());
        for (key, text) in new {
            if !rdr::set_message(&mut r, &key, ascii(&text, "text")?)? {
                return Err(format!("The game has no text {key}."));
            }
            said.insert(key, text.into());
        }
        if said.is_empty() {
            let old = old.as_deref().unwrap_or("the weapon");
            let why = format!("The armoury has no text for {old}, so it says what it did.");
            out.warnings.push(why);
        }
        z.nodes[at].data = r.to_bytes();
        out.files.push(("UIMNLOC.ZAR".into(), z.to_bytes()));
    }
    out.about = json!({
        "pack": pack.to_uppercase(), "model": m.name, "donor": donor, "oldName": old,
        "textures": names, "palettes": used, "icon": icon, "fields": fields, "texts": said,
    });
    Ok(out)
}

// -- icons

/// A triangle of a weapon, of a batch, with its texture.
type Side<'a> = (&'a Chunk, [usize; 3], Option<Rc<Texture>>);

/// The library with the game's own icons: the package's, or that of a map beside it.
fn icons(p: &Package) -> Option<(Zed, Zed, Vec<u8>)> {
    let read = |p: &Package| {
        let of = |ending: &str| {
            let is = |f: &&std::sync::Arc<File>| f.name.eq_ignore_ascii_case(ending);
            p.files().iter().find(is)?.zed().ok().cloned()
        };
        let (textures, palettes) = (of("HUDW_TXR.ZED")?, of("HUDW_PAL.ZED")?);
        let sample = texture::records(&textures).into_iter().find_map(|r| {
            let name = &textures.nodes[r].name;
            let d = &textures.nodes[texture::data_of(&textures, r)?].data;
            let h = texture::parse_header(d).ok()?;
            let fits = [h.width, h.height] == ICON && h.bits() == 8;
            (fits && name.to_lowercase().ends_with("_icon.tif")).then(|| d.clone())
        })?;
        Some((textures, palettes, sample))
    };
    read(p).or_else(|| {
        let near = ["MP61.ZDB", "M51.ZDB", "MP52.ZDB"];
        let mut near = near.iter().filter_map(|n| beside(p, n));
        near.find_map(|f| read(&Package::open(&f).ok()?))
    })
}

fn add_icon(
    p: &Package,
    m: &Model,
    like: &Library,
    name: &str,
    palette: u32,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Res<()> {
    let (textures, palettes, sample) = icons(p)
        .ok_or("None of the game's own icons are here to make it like: they are in MP61.ZDB.")?;
    let (pixels, colors) = icon(p, m)?;
    let mut data = sample[..HEADER].to_vec();
    data.extend(&pixels);
    data.extend(sample.get(HEADER + pixels.len()..).unwrap_or_default());
    let data = renumber(&data, 1, Some(palette))?;
    let mut par = palette.to_le_bytes().to_vec();
    par.extend(0x400u32.to_le_bytes());
    let record = Tree {
        name: format!("texpal_{palette}"),
        data: Vec::new(),
        children: vec![
            leaf("par", par),
            leaf("buf", encode::palette(&colors, true)),
        ],
    };
    // The memory the game keeps for its display.
    let phase = leaf("renderphase", 0x0Cu32.to_le_bytes().to_vec());
    let made = Library {
        files: [
            textures.empty(),
            palettes.empty(),
            like.files[2].clone(),
            like.files[3].clone(),
        ],
        phase,
    };
    let texture = group(name, vec![leaf("texdat", data)]);
    made.write("HUDX", vec![texture], vec![record], vec![], vec![], out);
    Ok(())
}

/// A weapon from its side, lit, in the colours of its textures: the pixels, its last row first, and the palette, of
/// which the first is clear and the others are 6 reds, 7 greens and 6 blues.
pub fn icon(p: &Package, m: &Model) -> Res<(Vec<u8>, Palette)> {
    const FINE: usize = 4;
    let [wide, high] = ICON.map(|n| n * FINE);
    let mesh = p.mesh(m)?;
    let near = |c: &&Chunk| {
        let node = c.node.as_deref().unwrap_or_default().to_lowercase();
        c.visual.starts_with("N000") || node.ends_with("_high")
    };
    let mut chunks: Vec<&Chunk> = mesh.iter().filter(near).collect();
    if chunks.is_empty() {
        chunks = mesh.iter().collect();
    }
    let ns = p.texture_namespace(&m.namespace);
    let (mut low, mut top) = ([f32::MAX; 2], [f32::MIN; 2]);
    let mut all: Vec<Side> = Vec::new();
    for c in chunks {
        let skin = c.texture.as_deref().and_then(|t| p.texture(t, ns).ok());
        let skin = skin.map(|(t, _)| Rc::new(t));
        for t in &c.triangles {
            let n = area(c, *t);
            if dot(n, n) < 1e-12 {
                continue;
            }
            let t = t.map(usize::from);
            for i in t {
                for k in 0..2 {
                    low[k] = low[k].min(c.positions[i][k]);
                    top[k] = top[k].max(c.positions[i][k]);
                }
            }
            all.push((c, t, skin.clone()));
        }
    }
    if all.is_empty() {
        return Err(format!("{} draws nothing to make an icon of.", m.name));
    }
    let size = [wide, high];
    let room = |k: usize| (size[k] - 2 * FINE) as f32 / (top[k] - low[k]).max(1e-6);
    let scale = room(0).min(room(1));
    let edge: [f32; 2] = std::array::from_fn(|k| (size[k] as f32 - (top[k] - low[k]) * scale) / 2.);
    let light = unit([0.35, 0.85, 0.45]);
    let mut drawn: Vec<Option<(f32, Vec3)>> = vec![None; wide * high];
    for (c, t, skin) in &all {
        let at = t.map(|i| {
            let v = c.positions[i];
            [
                edge[0] + (v[0] - low[0]) * scale,
                edge[1] + (v[1] - low[1]) * scale,
                v[2],
            ]
        });
        let [a, b, d] = at;
        let whole = (b[1] - d[1]) * (a[0] - d[0]) + (d[0] - b[0]) * (a[1] - d[1]);
        if whole.abs() < 1e-9 {
            continue;
        }
        let span = |k: usize| {
            let from = at.iter().map(|v| v[k]).fold(f32::MAX, f32::min).max(0.) as usize;
            let to = at.iter().map(|v| v[k]).fold(0., f32::max) as usize + 1;
            from..to.min(size[k])
        };
        for y in span(1) {
            for x in span(0) {
                let (px, py) = (x as f32 + 0.5 - d[0], y as f32 + 0.5 - d[1]);
                let i = ((b[1] - d[1]) * px + (d[0] - b[0]) * py) / whole;
                let j = ((d[1] - a[1]) * px + (a[0] - d[0]) * py) / whole;
                let part = [i, j, 1. - i - j];
                if part.iter().any(|v| *v < 0.) {
                    continue;
                }
                let z = (0..3).map(|k| part[k] * at[k][2]).sum::<f32>();
                let spot = &mut drawn[y * wide + x];
                if spot.is_some_and(|(old, _)| z <= old) {
                    continue;
                }
                let mut normal = [0.; 3];
                let mut uv = [0.; 2];
                for (k, v) in t.iter().enumerate() {
                    let n = c.normals.get(*v).copied().unwrap_or([0., 1., 0.]);
                    let own = c.uvs.get(*v).copied().unwrap_or_default();
                    (0..3).for_each(|q| normal[q] += part[k] * n[q]);
                    (0..2).for_each(|q| uv[q] += part[k] * own[q]);
                }
                let normal = unit(apply_direction(&c.matrix, normal));
                let shade = dot(normal, light).max(0.) * 0.75 + 0.25;
                let color = skin.as_ref().map_or([160.; 3], |t| {
                    let place =
                        |v: f32, n: usize| (((v - v.floor()) * n as f32) as usize).min(n - 1);
                    let (w, h) = (t.header.width, t.header.height);
                    let at = (place(uv[1], h) * w + place(uv[0], w)) * 4;
                    [0, 1, 2].map(|k| t.rgba[at + k] as f32)
                });
                *spot = Some((z, color.map(|v| (v * shade).min(255.))));
            }
        }
    }
    let mut colors: Palette = [[0; 4]; 256];
    for (i, c) in colors.iter_mut().skip(1).take(252).enumerate() {
        let green = (i / 6 % 7) as f32 * 42.5;
        *c = [i / 42 * 51, green.round() as usize, i % 6 * 51, 255].map(|v| v as u8);
    }
    let mut pixels = vec![0; ICON[0] * ICON[1]];
    for (n, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (n % ICON[0] * FINE, n / ICON[0] * FINE);
        let spots = (0..FINE * FINE).filter_map(|k| drawn[(y + k / FINE) * wide + x + k % FINE]);
        let (count, sum) = spots.fold((0, [0.; 3]), |(n, s): (usize, Vec3), (_, c)| {
            (n + 1, std::array::from_fn(|k| s[k] + c[k]))
        });
        if count * 2 >= FINE * FINE {
            let level = |k: usize, step: f32| (sum[k] / count as f32 / step).round() as u8;
            *pixel = 1 + level(0, 51.) * 42 + level(1, 42.5) * 6 + level(2, 51.);
        }
    }
    Ok((pixels, colors))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture::{self, Folder},
        zipper::{
            rdr::build::{
                T::{self, *},
                build,
            },
            zdb::Archive,
        },
    };

    fn open(folder: &Path, pack: &Pack, name: &str) -> Package {
        let path = pack.write(name, folder, None).unwrap().remove(0);
        Package::open(&path).unwrap()
    }

    #[test]
    fn a_character_takes_anothers_name() {
        let dir = Folder::new("pack-character");
        let p = Package::open(&dir.people()).unwrap();
        let m = p.models().iter().find(|m| m.name == "MESH_man").unwrap();
        assert!(of_character(&p, m, "con_pow01", "toolongname").is_err());
        assert!(of_character(&p, m, "a b", "mab").is_err());
        let pack = of_character(&p, m, "MESH_con_pow01", "mab").unwrap();
        assert_eq!(pack.warnings, Vec::<String>::new());
        let q = open(&dir.0, &pack, "mab");
        let n = q.models().iter().find(|m| m.name == "MESH_con_pow01");
        let mesh = q.mesh(n.unwrap()).unwrap();
        assert_eq!(mesh[0].texture.as_deref(), Some("mab1.tif"));
        assert_eq!(mesh[0].positions, p.mesh(m).unwrap()[0].positions);
        let (t, _) = q.texture("mab1.tif", None).unwrap();
        assert!(t.palette_found && t.header.palette == Some(first_palette("mab")));
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    fn pair(key: &'static str, v: T) -> [T; 2] {
        [S(key), L(vec![v])]
    }

    fn record(fields: Vec<[T; 2]>) -> T {
        L(fields.into_iter().flatten().collect())
    }

    fn file(name: &str, table: Vec<T>) -> Vec<u8> {
        let mut z = Zed::default();
        z.push(name, build(table).to_bytes(), 0);
        z.root_value = 1;
        z.to_bytes()
    }

    #[test]
    fn a_weapon_takes_anothers_place() {
        let dir = Folder::new("pack-weapon");
        let mut a = Archive::parse(&fixture::archive()).unwrap();
        let mut textures = Zed::parse(&fixture::textures()).unwrap();
        textures.push("renderphase", vec![3, 0, 0, 0], 0);
        let mut icons = textures.clone();
        icons.rename(0, "gun_icon.tif");
        let d = &mut icons.nodes[1].data;
        put(d, 0, &[128, 0, 32, 0, 0, 16, 0, 0]);
        let registers = d.split_off(HEADER + 16);
        d.resize(HEADER + 128 * 32, 0);
        let tail = d.len();
        d.extend(registers);
        put_u32(d, tail + 16, 0x13 << 20 | 7 << 26 | 5 << 30);
        put_u32(d, tail + 20, 7 << 5 | 1);
        for (name, data) in [
            ("WEAP_GEO.ZED", fixture::geo()),
            ("WEAP_MDL.ZED", fixture::models()),
            ("WEAP_PAL.ZED", fixture::palettes()),
            ("WEAP_TXR.ZED", textures.to_bytes()),
            ("HUDW_PAL.ZED", fixture::palettes()),
            ("HUDW_TXR.ZED", icons.to_bytes()),
        ] {
            a.add(&format!(r"RUN\MP\TST\{name}"), data);
        }
        let path = dir.0.join("TST.ZDB");
        std::fs::write(&path, a.to_bytes()).unwrap();
        let weapon = |name, shown| {
            record(vec![
                pair("InternalName", S(name)),
                pair("DisplayName", S(shown)),
                pair("Description", S(shown)),
                pair("ModelName", S("old")),
                pair("IconTextureName", S("old.tif")),
                pair("FireWait", F(0.5)),
                pair("AMMO_TYPES", record(vec![pair("NAME", S("round"))])),
            ])
        };
        let ammo = record(vec![
            pair("InternalName", S("round")),
            pair("ID", I(4)),
            pair("ImpactDamage", F(10.)),
        ]);
        let weapons = L(vec![weapon("pistol", "Pistol"), weapon("rifle", "Rifle")]);
        let table = vec![S("ZAMMO"), L(vec![ammo]), S("ZWEAPON"), weapons];
        std::fs::write(dir.0.join("ZWEAPON.ZAR"), file("zweapon.rdr", table)).unwrap();
        let text = |key, t| record(vec![pair("MSG_ID", S(key)), pair("LOCALIZED", S(t))]);
        let texts = vec![
            text("_A_", "Pistol"),
            text("_B_", "SIDEARM: PISTOL"),
            text("_C_", "Go"),
        ];
        let states = dir.0.join("LOCALE/STATES");
        std::fs::create_dir_all(&states).unwrap();
        std::fs::write(states.join("UIMNLOC.ZAR"), file("UIMnLOC.rdr", texts)).unwrap();

        let p = Package::open(&path).unwrap();
        let m = p.model("WEAP_MDL.ZED", "crate").unwrap();
        let all = |donor| Weapon {
            donor,
            name: Some("Boxer"),
            stats: vec![("FireWait".into(), "0.25".into())],
            ammo: vec![("ImpactDamage".into(), "99".into())],
            icon: true,
            ..Weapon::default()
        };
        assert!(of_weapon(&p, m, &all("cannon"), "mbox").is_err());
        let pack = of_weapon(&p, m, &all("pistol"), "mbox").unwrap();
        assert_eq!(pack.warnings, Vec::<String>::new());
        assert_eq!(pack.about["texts"]["_A_"], "Boxer");
        assert_eq!(pack.about["texts"]["_B_"], "SIDEARM: BOXER");
        assert_eq!(pack.about["texts"].as_object().unwrap().len(), 2);
        let table = pack.files.iter().find(|f| f.0 == "ZWEAPON.ZAR").unwrap();
        let z = Zed::parse(&table.1).unwrap();
        let list = rdr::weapons(&z.nodes[0].data).unwrap();
        assert_eq!([&list[0].model, &list[1].model], ["crate", "old"]);
        let r = Rdr::parse(&z.nodes[0].data).unwrap();
        let ammo: Vec<_> = rows(&r, "ZAMMO")
            .unwrap()
            .iter()
            .map(|a| r.number_of(*a, "ImpactDamage"))
            .collect();
        assert_eq!(ammo, [Some(10.), Some(99.)]);
        let used = |i: usize| {
            let row = rows(&r, "ZWEAPON").unwrap()[i];
            let list = r.field(row, "AMMO_TYPES").unwrap();
            let own = r.children(list).find(|e| r.is_list(*e)).unwrap();
            r.text_of(own, "NAME").or_else(|| r.text_of(list, "NAME"))
        };
        assert_eq!([used(0).unwrap(), used(1).unwrap()], ["mbox_ammo", "round"]);
        let q = open(&dir.0, &pack, "mbox");
        let (t, _) = q.texture("mbox_icon.tif", None).unwrap();
        assert!(t.palette_found && [t.header.width, t.header.height] == ICON);
        // The box is in the middle and what is around it is clear.
        assert_eq!(t.rgba[3], 0);
        assert_eq!(t.rgba[(16 * 128 + 64) * 4 + 3], 255);
    }
}
