//! Textures in a `*_TXR.ZED` (`texdat` records) and their palettes in a `*_PAL.ZED`.
//!
//! A texture: width and height, the pixels' length, bits a pixel at 0x0C, the pixels from 0x20 (bottom row first),
//! then the GS registers the game sets with it. TEX0 has the pixels' form and the palette's number.

use std::collections::HashMap;

use crate::{
    Res,
    bytes::{slice, u16, u32},
};

use super::{model::alpha_blends, zed::Zed};

pub const HEADER: usize = 0x20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Rgba32,
    Rgb24,
    Rgba16,
    Index8,
    Index4,
}

impl Form {
    fn of_psm(psm: u32) -> Option<Self> {
        Some(match psm {
            0x00 => Form::Rgba32,
            0x01 => Form::Rgb24,
            0x02 | 0x0A => Form::Rgba16,
            0x13 | 0x1B => Form::Index8,
            0x14 | 0x24 | 0x2C => Form::Index4,
            _ => return None,
        })
    }

    fn of_bits(bits: usize) -> Option<Self> {
        Some(match bits {
            32 => Form::Rgba32,
            24 => Form::Rgb24,
            16 => Form::Rgba16,
            8 => Form::Index8,
            4 => Form::Index4,
            _ => return None,
        })
    }

    pub fn bits(self) -> usize {
        match self {
            Form::Rgba32 => 32,
            Form::Rgb24 => 24,
            Form::Rgba16 => 16,
            Form::Index8 => 8,
            Form::Index4 => 4,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Registers {
    psm: u32,
    palette: u32,
    clamp: [bool; 2],
    alpha_test: Option<f32>,
    blend: bool,
}

#[derive(Clone, Debug)]
pub struct Header {
    pub width: usize,
    pub height: usize,
    pub form: Form,
    /// Bytes from one pixel to the next, for 24-bit colour kept in words.
    wide: bool,
    /// The palette it is drawn with, when it needs one.
    pub palette: Option<u32>,
    /// Where the pixels end and the registers start.
    pub tail: usize,
    /// Whether it stops at its edges instead of repeating, across and up.
    pub clamp: [bool; 2],
    /// Pixels fainter than this are not drawn.
    pub alpha_test: Option<f32>,
    pub blend: bool,
}

impl Header {
    /// One of another game: opaque, and repeating.
    pub fn new(width: usize, height: usize, form: Form) -> Self {
        Self {
            width,
            height,
            form,
            wide: false,
            palette: None,
            tail: 0,
            clamp: [false; 2],
            alpha_test: None,
            blend: false,
        }
    }

    pub fn bits(&self) -> usize {
        self.form.bits()
    }
}

#[derive(Clone, Debug)]
pub struct Texture {
    pub header: Header,
    /// Red, green, blue and alpha, the top row first.
    pub rgba: Vec<u8>,
    pub transparent: bool,
    /// False when its palette is missing and it is shown in greys.
    pub palette_found: bool,
}

impl Texture {
    pub fn new(header: Header, rgba: Vec<u8>) -> Self {
        Self {
            transparent: rgba.as_chunks::<4>().0.iter().any(|c| c[3] < 255),
            header,
            rgba,
            palette_found: true,
        }
    }
}

/// 256 colours.
pub type Palette = [[u8; 4]; 256];

/// The GS's alpha has 0x80 for opaque.
fn alpha(v: u8) -> u8 {
    if v <= 0x80 { v.saturating_mul(2) } else { v }
}

fn five_bits(v: u16) -> [u8; 3] {
    [v, v >> 5, v >> 10].map(|c| {
        let c = (c & 0x1F) as u8;
        c << 3 | c >> 2
    })
}

fn registers(tail: &[u8]) -> Option<Registers> {
    let mut found: HashMap<u32, (u32, u32)> = HashMap::new();
    for r in tail.as_chunks::<16>().0.iter().take(17) {
        let at = |k| u32(r, k).unwrap_or_default();
        if at(12) == 0 && at(8) <= 0x7F {
            found.entry(at(8)).or_insert((at(0), at(4)));
        }
    }
    let (lo, hi) = *found.get(&0x06)?;
    let psm = lo >> 20 & 0x3F;
    let (width, height) = (lo >> 26 & 0xF, lo >> 30 | (hi & 3) << 2);
    Form::of_psm(psm)?;
    if width > 10 || height > 10 {
        return None;
    }
    let mut out = Registers {
        psm,
        palette: hi >> 5 & 0x3FFF,
        ..Registers::default()
    };
    if let Some((clamp, _)) = found.get(&0x08) {
        out.clamp = [clamp & 3, clamp >> 2 & 3].map(|m| m == 1 || m == 2);
    }
    if let Some((test, _)) = found.get(&0x47).filter(|t| t.0 & 1 != 0) {
        let (how, least) = (test >> 1 & 7, (test >> 4 & 0xFF) as u8);
        out.alpha_test = match how {
            5 | 6 => Some(alpha(least) as f32 / 255.),
            7 if least == 0 => Some(1. / 255.),
            _ => None,
        };
    }
    out.blend = found.get(&0x42).is_some_and(|a| alpha_blends(a.0));
    Some(out)
}

pub fn parse_header(d: &[u8]) -> Res<Header> {
    slice(d, 0, HEADER).map_err(|_| "Too short for a texture.")?;
    let (width, height) = (u16(d, 0)? as usize, u16(d, 2)? as usize);
    let declared = u32(d, 4)? as usize;
    let pixels = width * height;
    let room = d.len() - HEADER;
    let known = [4, 8, 16, 24, 32];
    let sane = declared > 0 && declared <= room && known.iter().any(|b| pixels * b / 8 == declared);

    // The registers follow the pixels; where those end is a guess when the length makes no sense.
    let mut tails = Vec::new();
    if sane {
        tails.push(HEADER + declared);
    }
    tails.extend(d.len().checked_sub(0x80).filter(|t| *t >= HEADER));
    tails.extend(
        [8, 32, 16, 4, 24]
            .iter()
            .map(|b| HEADER + pixels * b / 8)
            .filter(|t| *t > HEADER && *t <= d.len()),
    );
    let gs = tails
        .into_iter()
        .find_map(|t| Some((t, registers(&d[t..])?)));
    let tail = gs.map_or(d.len().min(HEADER + declared), |(t, _)| t);
    let gs = gs.map(|(_, gs)| gs);

    let form = match gs {
        Some(gs) => Form::of_psm(gs.psm).expect("registers() checked it"),
        None => {
            let bits = d[0x0C] as usize;
            let (indexed, direct) = (pixels + 0xA0, pixels * 4 + 0xA0);
            match Form::of_bits(bits) {
                Some(f) if sane && pixels * bits / 8 == declared => f,
                Some(f) if d[0x0D] == 6 => f,
                _ if d.len().abs_diff(direct) < d.len().abs_diff(indexed) => Form::Rgba32,
                _ => Form::Index8,
            }
        }
    };
    let gs = gs.unwrap_or(Registers {
        palette: u16(d, 8)? as u32,
        ..Registers::default()
    });
    Ok(Header {
        width,
        height,
        form,
        wide: form == Form::Rgb24 && sane && declared == pixels * 4,
        palette: matches!(form, Form::Index8 | Form::Index4).then_some(gs.palette),
        tail,
        clamp: gs.clamp,
        alpha_test: gs.alpha_test,
        blend: gs.blend,
    })
}

/// A texture's registers: where each is, its number and its value.
pub fn values(d: &[u8]) -> Res<Vec<(usize, u32, u64)>> {
    let tail = parse_header(d)?.tail;
    Ok((tail..(d.len() + 1).saturating_sub(16))
        .step_by(16)
        .filter_map(|at| {
            let word = |k| u32(d, at + k).ok();
            let number = word(8)?;
            (word(12)? == 0 && number <= 0x7F).then_some((
                at,
                number,
                word(0)? as u64 | (word(4)? as u64) << 32,
            ))
        })
        .collect())
}

/// The `texdat` of a texture's record.
pub fn data_of(z: &Zed, record: usize) -> Option<usize> {
    z.child(record, "texdat")
        .filter(|i| z.nodes[*i].data.len() >= HEADER)
}

/// The texture's number in its file, which its smaller copies are named by.
pub fn number(d: &[u8]) -> u32 {
    u32(d, 8).unwrap_or_default()
}

/// The records of a file's textures.
pub fn records(z: &Zed) -> Vec<usize> {
    (0..z.nodes.len())
        .filter(|i| z.nodes[*i].name.to_lowercase().ends_with(".tif"))
        .collect()
}

/// A texture's record with those of its smaller copies, the largest first.
pub fn with_levels(z: &Zed, record: usize) -> Vec<usize> {
    let mut out = vec![record];
    let Some(own) = data_of(z, record).map(|i| &z.nodes[i].data) else {
        return out;
    };
    let levels: Vec<u32> = values(own)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, r, _)| matches!(r, 0x34 | 0x35))
        .flat_map(|(_, _, v)| [0, 20, 40].map(|s| (v >> s & 0x3FFF) as u32))
        .filter(|n| *n != 0 && *n != number(own))
        .collect();
    if levels.is_empty() {
        return out;
    }
    let numbered: HashMap<u32, usize> = records(z)
        .into_iter()
        .filter_map(|r| Some((number(&z.nodes[data_of(z, r)?].data), r)))
        .collect();
    for r in levels.iter().filter_map(|n| numbered.get(n)) {
        if !out.contains(r) {
            out.push(*r);
        }
    }
    out
}

/// A palette's `buf`: 1024 bytes of 32-bit colours or 512 of 16-bit ones, in the order the GS keeps them.
pub fn parse_palette(d: &[u8]) -> Res<Palette> {
    let stored: Vec<[u8; 4]> = if d.len() >= 1024 {
        d[..1024]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| [c[0], c[1], c[2], alpha(c[3])])
            .collect()
    } else if d.len() >= 512 {
        let words: Vec<u16> = d[..512]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        // The top bit marks opaque black, when any colour has it.
        let marked = words.iter().any(|w| w & 0x8000 != 0);
        words
            .iter()
            .map(|w| {
                let [r, g, b] = five_bits(*w);
                let seen = [r, g, b] != [0; 3] || (marked && w & 0x8000 != 0);
                [r, g, b, if seen { 255 } else { 0 }]
            })
            .collect()
    } else {
        return Err(format!("A palette of {} bytes is too short.", d.len()));
    };
    Ok(std::array::from_fn(|i| {
        stored[i & 0xE7 | (i & 0x08) << 1 | (i & 0x10) >> 1]
    }))
}

pub fn decode(d: &[u8], palette: Option<&Palette>) -> Res<Texture> {
    let header = parse_header(d)?;
    let (w, h) = (header.width, header.height);
    let data = &d[HEADER..];
    let mut rgba = vec![0; w * h * 4];
    // In 16-bit pictures the top bit marks what is opaque, when any pixel has it.
    let marked = header.form == Form::Rgba16
        && data
            .as_chunks::<2>()
            .0
            .iter()
            .take(w * h)
            .any(|c| c[1] & 0x80 != 0);
    let indexed = |i: usize, entry: usize| match palette {
        Some(p) => p[entry],
        None => {
            let v = (if header.form == Form::Index4 {
                i * 17
            } else {
                i
            }) as u8;
            [v, v, v, 255]
        }
    };
    let pixel = |i: usize| -> Option<[u8; 4]> {
        Some(match header.form {
            Form::Rgba32 => {
                let c = data.get(i * 4..i * 4 + 4)?;
                [c[0], c[1], c[2], alpha(c[3])]
            }
            Form::Rgb24 => {
                let at = i * if header.wide { 4 } else { 3 };
                let c = data.get(at..at + 3)?;
                [c[0], c[1], c[2], 255]
            }
            Form::Rgba16 => {
                let v = u16(data, i * 2).ok()?;
                let [r, g, b] = five_bits(v);
                let seen = !marked || v & 0x8000 != 0;
                [r, g, b, if seen { 255 } else { 0 }]
            }
            Form::Index8 => {
                let n = *data.get(i)? as usize;
                indexed(n, n)
            }
            Form::Index4 => {
                let n = (*data.get(i / 2)? >> ((i & 1) * 4) & 0xF) as usize;
                // Palettes are in the order of 256 colours, where entries 8 to 15 are 16 to 23.
                indexed(n, if n >= 8 { n + 8 } else { n })
            }
        })
    };
    let palette_found = palette.is_some() || header.palette.is_none();
    let mut transparent = false;
    for y in 0..h {
        for x in 0..w {
            let c = pixel((h - 1 - y) * w + x).unwrap_or_default();
            transparent |= c[3] < 255;
            rgba[(y * w + x) * 4..][..4].copy_from_slice(&c);
        }
    }
    Ok(Texture {
        transparent: transparent && palette_found,
        header,
        rgba,
        palette_found,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, zipper::zed::Zed};

    #[test]
    fn decodes_with_the_palette_its_registers_name() {
        let z = Zed::parse(&fixture::textures()).unwrap();
        let d = &z.nodes[1].data;
        let h = parse_header(d).unwrap();
        assert_eq!((h.width, h.height, h.bits(), h.palette), (4, 4, 8, Some(7)));
        let p = Zed::parse(&fixture::palettes()).unwrap();
        let p = parse_palette(&p.nodes[1].data).unwrap();
        let t = decode(d, Some(&p)).unwrap();
        // The file's first row is the picture's last.
        assert_eq!(t.rgba[..4], [200, 100, 50, 255]);
        assert_eq!(t.rgba[4 * 4 * 3..][..4], [60, 60, 60, 255]);
        assert!(!t.transparent && t.palette_found);
        assert!(!decode(d, None).unwrap().palette_found);
    }

    #[test]
    fn entries_8_to_31_change_places() {
        let mut d = vec![0; 1024];
        d[16 * 4] = 9;
        d[16 * 4 + 3] = 0x40;
        let p = parse_palette(&d).unwrap();
        assert_eq!(p[8], [9, 0, 0, 0x80]);
        assert!(parse_palette(&d[..100]).is_err());
    }
}
