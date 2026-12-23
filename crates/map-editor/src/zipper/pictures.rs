//! A package's textures and palettes from pictures. Their names and palette numbers are the game's as a whole: the
//! first it loads wins, so new ones are given what nothing in the package has.

use std::collections::HashSet;

use crate::{
    Res,
    bytes::{put, put_u32, to_latin1, u32},
    picture::Picture,
};

use super::{
    edits::Changed,
    encode,
    package::{File, Package, Role},
    texture::{self, Form, HEADER, Palette, parse_header},
    zed::{Tree, Zed, splice},
};

/// Palettes are numbered in 14 bits.
const LAST: u32 = 0x3FFF;

/// Every texture's name in the package, lowercase.
pub fn names(p: &Package) -> HashSet<String> {
    p.textures().map(|(n, ..)| n.to_lowercase()).collect()
}

pub fn palette_numbers(p: &Package) -> HashSet<u32> {
    p.files()
        .iter()
        .filter(|f| f.role == Role::Palettes)
        .filter_map(|f| f.zed().ok())
        .flat_map(|z| &z.nodes)
        .filter_map(|n| n.name.strip_prefix("texpal_")?.parse().ok())
        .collect()
}

/// A palette number nothing has, from a place of the package's own on: maps by several people are loaded together.
pub fn free_palette(p: &Package, used: &HashSet<u32>) -> u32 {
    let stem = p.source.file_stem().unwrap_or_default();
    let hash = stem
        .to_string_lossy()
        .to_lowercase()
        .encode_utf16()
        .fold(2_166_136_261u32, |h, c| {
            (h ^ c as u32).wrapping_mul(16_777_619)
        });
    let start = 1024 + 32 * (hash % 480);
    (start..=LAST)
        .chain(1024..start)
        .find(|i| !used.contains(i))
        .unwrap_or(start)
}

/// The number for a file's next texture.
pub fn next_number(z: &Zed) -> u32 {
    let all = z.nodes.iter().filter(|n| n.name == "texdat");
    all.map(|n| texture::number(&n.data)).max().unwrap_or(0) + 1
}

/// Adds a record to a file's list, or beside its others when it has no list.
pub fn append(z: &mut Zed, list: &str, t: &Tree) -> usize {
    match z.find(list) {
        Some(at) => z.append(at, t),
        None => z.add(t),
    }
}

/// A texture's name from what was typed.
pub fn texture_name(name: &str) -> Res<String> {
    let mut name = name.trim().to_owned();
    if !name.to_lowercase().ends_with(".tif") {
        name.push_str(".tif");
    }
    let good = |b: u8| b.is_ascii_graphic() && !matches!(b, b'\\' | b'/' | b':');
    if !(5..=31).contains(&name.len()) || !name.bytes().all(good) {
        return Err(format!(
            "{name} is not a texture's name: up to 31 plain characters without spaces or slashes."
        ));
    }
    Ok(name)
}

/// The texture and palette files of a namespace: the one asked for, the map's own or the first there is.
pub fn pair<'a>(p: &'a Package, namespace: Option<&str>) -> Res<(&'a File, &'a File)> {
    let of = |ns: &str| {
        let ns = ns.to_lowercase();
        p.find(&ns, Role::Textures).zip(p.find(&ns, Role::Palettes))
    };
    match namespace {
        Some(ns) => of(ns).ok_or_else(|| {
            let ns = ns.to_uppercase();
            format!("The package has no {ns}_TXR.ZED with a {ns}_PAL.ZED.")
        }),
        None => p
            .namespace
            .as_deref()
            .and_then(of)
            .or_else(|| p.files().iter().find_map(|f| of(&f.namespace)))
            .ok_or_else(|| "The package has no file for textures.".to_owned()),
    }
}

pub struct New<'a> {
    pub name: &'a str,
    pub namespace: Option<&'a str>,
    pub width: Option<usize>,
    pub height: Option<usize>,
    /// The most pixels a side when no size is given.
    pub most: usize,
    /// A palette there is, to draw the picture with.
    pub palette: Option<u32>,
    /// A texture to be like: how it repeats and is smoothed.
    pub like: Option<&'a [u8]>,
}

pub struct Added {
    pub changed: Changed,
    pub archive: String,
    pub name: String,
    pub size: [usize; 2],
    pub palette: u32,
    pub new_palette: bool,
    pub wide: bool,
}

/// The power of two nearest to a size.
fn power(size: usize, most: usize) -> usize {
    let above = size.next_power_of_two();
    let near = if above > size && size - above / 2 < above - size {
        above / 2
    } else {
        above
    };
    near.clamp(8, most.max(8))
}

fn is_indexed(d: &[u8]) -> bool {
    parse_header(d).is_ok_and(|h| h.form == Form::Index8)
        && matches!(d[0x0F], 0x12 | 0x13)
        && texture::values(d).is_ok_and(|v| v.iter().any(|(_, r, _)| *r == 6))
}

fn has_levels(d: &[u8]) -> bool {
    texture::values(d)
        .unwrap_or_default()
        .iter()
        .any(|(_, r, v)| {
            (matches!(r, 0x34 | 0x35) && *v as u32 != 0) || (*r == 0x14 && v >> 2 & 7 != 0)
        })
}

fn is_soft(p: &Picture) -> bool {
    p.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|c| !matches!(c[3], 0 | 255))
}

/// A texture's header and registers for another size, number and palette, with no pixels yet.
fn shell(like: &[u8], [w, h]: [usize; 2], number: u32, palette: u32, wide: bool) -> Res<Vec<u8>> {
    let tail = parse_header(like)?.tail;
    let mut d = like[..HEADER].to_vec();
    d.resize(HEADER + w * h, 0);
    let start = d.len();
    d.extend(&like[tail..]);
    put(&mut d, 0, &(w as u16).to_le_bytes());
    put(&mut d, 2, &(h as u16).to_le_bytes());
    put_u32(&mut d, 4, (w * h) as u32);
    put_u32(&mut d, 8, number);
    d[0x0F] = if wide { 0x13 } else { 0x12 };
    for at in (start..(d.len() + 1).saturating_sub(16)).step_by(16) {
        if u32(&d, at + 12)? != 0 {
            continue;
        }
        let v = u32(&d, at)? as u64 | (u32(&d, at + 4)? as u64) << 32;
        let v = match u32(&d, at + 8)? {
            0x06 => {
                let gone = 0x3FFF | 0x3F << 14 | 0x3F << 20 | 0xF << 26 | 0xF << 30;
                let gone = gone | 0x3FFF << 37 | 0xF << 51;
                v & !gone
                    | number as u64
                    | ((w / 64).max(1) as u64) << 14
                    | 0x13 << 20
                    | (w.ilog2() as u64) << 26
                    | (h.ilog2() as u64) << 30
                    | (palette as u64) << 37
                    | if wide { 0 } else { 2 } << 51
            }
            // No smaller copies.
            0x14 => v & !(7 << 2),
            0x34 | 0x35 => 0,
            _ => continue,
        };
        put(&mut d, at, &v.to_le_bytes());
    }
    Ok(d)
}

/// A palette's record, its unknown word as the package's others of its kind have it.
fn palette_record(p: &Package, id: u32, colors: &Palette, wide: bool) -> Tree {
    let mut colors = *colors;
    if !wide {
        // 16-bit colours are clear only when they are black.
        for c in colors.iter_mut().filter(|c| c[3] < 0x80) {
            *c = [0; 4];
        }
    }
    let buf = encode::palette(&colors, wide);
    let like = p
        .files()
        .iter()
        .filter(|f| f.role == Role::Palettes)
        .filter_map(|f| f.zed().ok())
        .flat_map(|z| z.nodes.windows(2))
        .find(|n| n[0].name == "par" && n[1].name == "buf" && n[1].data.len() == buf.len())
        .and_then(|n| u32(&n[0].data, 4).ok());
    let kind = like.unwrap_or(if wide { 0x400 } else { 0x0002_0200 });
    let mut par = id.to_le_bytes().to_vec();
    par.extend(kind.to_le_bytes());
    let part = |name: &str, data| Tree {
        name: name.into(),
        data,
        children: Vec::new(),
    };
    Tree {
        name: format!("texpal_{id}"),
        data: Vec::new(),
        children: vec![part("par", par), part("buf", buf)],
    }
}

/// A new texture from a picture, of 256 colours.
pub fn add_texture(p: &Package, picture: &Picture, n: &New) -> Res<Added> {
    let name = texture_name(n.name)?;
    if p.has_texture(&name) {
        return Err(format!("The package already has a texture {name}."));
    }
    let (txr, pal) = pair(p, n.namespace)?;
    let size = [
        n.width.unwrap_or_else(|| power(picture.width, n.most)),
        n.height.unwrap_or_else(|| power(picture.height, n.most)),
    ];
    if size
        .iter()
        .any(|s| !s.is_power_of_two() || !(8..=512).contains(s))
    {
        return Err("A texture is 8, 16, 32, 64, 128, 256 or 512 pixels wide and high.".into());
    }
    let mut z = txr.zed()?.clone();
    let own = z
        .nodes
        .iter()
        .filter(|n| n.name == "texdat")
        .map(|n| n.data.as_slice());
    let all: Vec<&[u8]> = own
        .chain(p.textures().map(|(_, d, _)| d))
        .filter(|d| is_indexed(d))
        .collect();
    let like = n
        .like
        .filter(|d| is_indexed(d))
        .or_else(|| all.iter().copied().find(|d| !has_levels(d)))
        .or(all.first().copied())
        .ok_or("The package has no texture of 256 colours to make one like.")?;
    let with = match n.palette {
        Some(id) => Some(
            p.palette(&txr.namespace, id)
                .ok_or_else(|| format!("The package has no palette texpal_{id}."))?,
        ),
        None => None,
    };
    let wide = match &with {
        Some((_, wide)) => *wide,
        None => like[0x0F] != 0x12 || is_soft(picture),
    };
    let id = n
        .palette
        .unwrap_or_else(|| free_palette(p, &palette_numbers(p)));
    let d = shell(like, size, next_number(&z), id, wide)?;
    let (d, new) = encode::texture(&d, picture, with.as_ref().map(|w| &w.0))?;
    let record = Tree {
        name: name.clone(),
        data: Vec::new(),
        children: vec![Tree {
            name: "texdat".into(),
            data: d,
            children: Vec::new(),
        }],
    };
    append(&mut z, "textures", &record);
    let mut changed = vec![(txr.name.clone(), z.to_bytes())];
    if let Some(colors) = new {
        let mut z = pal.zed()?.clone();
        append(&mut z, "palettes", &palette_record(p, id, &colors, wide));
        changed.push((pal.name.clone(), z.to_bytes()));
    }
    Ok(Added {
        changed,
        archive: txr.name.clone(),
        name,
        size,
        palette: id,
        new_palette: n.palette.is_none(),
        wide,
    })
}

/// A palette of a picture's colours; also returns its number and file.
pub fn add_palette(
    p: &Package,
    picture: &Picture,
    namespace: Option<&str>,
    wide: Option<bool>,
) -> Res<(Changed, u32, String)> {
    let (_, pal) = pair(p, namespace)?;
    let id = free_palette(p, &palette_numbers(p));
    let wide = wide.unwrap_or_else(|| is_soft(picture));
    let mut z = pal.zed()?.clone();
    let record = palette_record(p, id, &encode::colors_of(&picture.rgba), wide);
    append(&mut z, "palettes", &record);
    Ok((vec![(pal.name.clone(), z.to_bytes())], id, pal.name.clone()))
}

fn colors_at(z: &Zed, id: u32) -> Option<usize> {
    let name = format!("texpal_{id}");
    let at = z.nodes.iter().position(|n| n.name == name)?;
    (at + 1..z.nodes.len().min(at + 4)).find(|i| z.nodes[*i].name == "buf")
}

/// Another 256 colours for a palette, kept as wide as it is.
pub fn set_palette(p: &Package, archive: &str, id: u32, colors: &Palette) -> Res<Changed> {
    let f = p.file(archive)?;
    let z = f.zed()?;
    let at = colors_at(z, id).ok_or_else(|| format!("{archive} has no palette texpal_{id}."))?;
    let old = &z.nodes[at].data;
    let mut new = encode::palette(colors, old.len() >= 1024);
    new.extend(old.iter().skip(new.len()));
    Ok(vec![(f.name.clone(), splice(&f.data, at, &new)?)])
}

/// Another picture for a texture. It gets colours of its own, unless others are drawn with its palette too.
pub fn replace(
    p: &Package,
    name: &str,
    namespace: Option<&str>,
    picture: &Picture,
) -> Res<Changed> {
    let (_, ns) = p.texture(name, namespace)?;
    let f = p.find(ns, Role::Textures).expect("it was found in one");
    let mut z = f.zed()?.clone();
    let at = z
        .find(name)
        .and_then(|i| texture::data_of(&z, i))
        .ok_or_else(|| format!("{name} has no pixels."))?;
    let old = z.nodes[at].data.clone();
    let Some(id) = parse_header(&old)?.palette else {
        z.nodes[at].data = encode::texture(&old, picture, None)?.0;
        return Ok(vec![(f.name.clone(), z.to_bytes())]);
    };
    let others = p.textures().filter(|(n, d, _)| {
        !n.eq_ignore_ascii_case(name) && parse_header(d).is_ok_and(|h| h.palette == Some(id))
    });
    let file = p
        .find(ns, Role::Palettes)
        .filter(|f| f.zed().is_ok_and(|z| colors_at(z, id).is_some()));
    let shared = others.count() > 0 || file.is_none();
    let (colors, wide) = p
        .palette(ns, id)
        .ok_or_else(|| format!("The package has no palette texpal_{id}."))?;
    let (new, own) = encode::texture(&old, picture, shared.then_some(&colors))?;
    z.nodes[at].data = new;
    let mut changed = vec![(f.name.clone(), z.to_bytes())];
    if let (Some(own), Some(f)) = (own, file) {
        let mut z = f.zed()?.clone();
        let at = colors_at(&z, id).expect("it was looked for");
        let mut new = encode::palette(&own, wide);
        new.extend(z.nodes[at].data.iter().skip(new.len()));
        z.nodes[at].data = new;
        changed.push((f.name.clone(), z.to_bytes()));
    }
    Ok(changed)
}

/// Whether a name of a texture fits where a model names those as long as `old`.
pub fn fits(name: &str, old: &str) -> bool {
    to_latin1(name).len() < (old.len() / 16 + 1) * 16
}
