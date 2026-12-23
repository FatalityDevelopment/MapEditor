//! A save's icon on a memory card: `.ICO` models with their texture, and `icon.sys`, which has the save's title and says
//! which icons it uses.

use std::sync::Arc;

use crate::{
    Res,
    bytes::{f32, latin1, put, put_u32, u16, u32},
    matrix::Vec3,
    picture::Picture,
};

pub const SIDE: usize = 128;
const PIXELS: usize = SIDE * SIDE * 2;
const TEXTURED: u32 = 4;
const PACKED: u32 = 8;

/// An icon at rest, upright with its front to the viewer. Every three vertices are a triangle.
#[derive(Clone, Debug)]
pub struct Icon {
    pub shapes: u32,
    kind: u32,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    /// 128 is full colour.
    pub colors: Vec<[u8; 4]>,
    pub texture: Option<Arc<Picture>>,
    /// Where the texture is, or would be.
    end: usize,
}

pub fn is_icon(d: &[u8]) -> bool {
    matches!((u32(d, 0), f32(d, 12)), (Ok(0x0001_0000), Ok(1.))) && d.len() >= 20
}

impl Icon {
    pub fn is_packed(&self) -> bool {
        self.kind & PACKED != 0
    }

    pub fn parse(d: &[u8]) -> Res<Self> {
        let short = |_| "The icon is cut off.".to_owned();
        if !is_icon(d) {
            return Err("This is not an icon.".into());
        }
        let [shapes, kind, count] = [4, 8, 16].map(|at| u32(d, at).unwrap_or(0));
        if !(1..=128).contains(&shapes) || !(1..=200_000).contains(&count) {
            return Err("The icon's header makes no sense.".into());
        }
        let step = shapes as usize * 8 + 16;
        let mut at = 20;
        let all = d
            .get(at..at + count as usize * step)
            .ok_or_else(|| short(String::new()))?;
        let part = |v: &[u8], at| u16(v, at).map_or(0., |v| f32::from(v as i16) / 4096.);
        // It is stored head down and facing away: half a turn about X.
        let three = |v: &[u8], at| [part(v, at), -part(v, at + 2), -part(v, at + 4)];
        let mut out = Self {
            shapes,
            kind,
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            texture: None,
            end: 0,
        };
        for v in all.chunks_exact(step) {
            let rest = &v[shapes as usize * 8..];
            out.positions.push(three(v, 0));
            out.normals.push(three(rest, 0));
            out.uvs.push([part(rest, 8), part(rest, 10)]);
            out.colors.push([rest[12], rest[13], rest[14], rest[15]]);
        }
        at += all.len();
        // How it moves: a header, then frames with a list of times each.
        if u32(d, at).map_err(short)? != 1 {
            return Err("The icon does not say how it moves.".into());
        }
        let frames = u32(d, at + 16).map_err(short)?;
        at += 20;
        for _ in 0..frames {
            let keys = u32(d, at + 4).map_err(short)? as usize;
            at += 16 + keys.saturating_sub(1).min(d.len()) * 8;
        }
        out.end = at;
        let rest = d.get(at..).unwrap_or_default();
        let pixels = match kind & (TEXTURED | PACKED) {
            TEXTURED => rest.get(..PIXELS).map(<[u8]>::to_vec),
            k if k & TEXTURED != 0 => unpack(rest),
            _ => None,
        };
        out.texture = pixels.map(|p| Arc::new(picture(&p)));
        Ok(out)
    }

    /// The icon's file with another texture, which is brought to the size it has to have.
    pub fn with_texture(d: &[u8], new: &Picture) -> Res<Vec<u8>> {
        let icon = Self::parse(d)?;
        let new = new.resized(SIDE, SIDE);
        let mut out = d[..icon.end.min(d.len())].to_vec();
        put_u32(&mut out, 8, (icon.kind | TEXTURED) & !PACKED);
        for p in new.rgba.as_chunks::<4>().0 {
            let [r, g, b] = [p[0], p[1], p[2]].map(|v| u16::from(v >> 3));
            // Black is seen through, so what is to be black is a little lighter.
            let v = match r | g << 5 | b << 10 {
                _ if p[3] < 128 => 0,
                0 => 0x0421,
                v => v,
            };
            out.extend(v.to_le_bytes());
        }
        Ok(out)
    }
}

/// A size, then runs: a number with the highest bit set copies as many points as it lacks to 0x10000, another repeats
/// the next point as often.
fn unpack(d: &[u8]) -> Option<Vec<u8>> {
    let size = u32(d, 0).ok()? as usize;
    let mut d = d[4..].get(..size).unwrap_or(&d[4..]);
    let mut out = Vec::with_capacity(PIXELS);
    while out.len() < PIXELS && d.len() >= 2 {
        let code = u16(d, 0).ok()? as usize;
        d = &d[2..];
        if code & 0x8000 != 0 {
            let some = ((0x10000 - code) * 2).min(d.len());
            out.extend(&d[..some]);
            d = &d[some..];
        } else {
            let point = d.get(..2)?;
            (0..code).for_each(|_| out.extend(point));
            d = &d[2..];
        }
    }
    out.truncate(PIXELS);
    (out.len() == PIXELS).then_some(out)
}

fn picture(d: &[u8]) -> Picture {
    let wide = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
    let points = d.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p));
    let rgba = points.flat_map(|v| {
        let seen = if v & 0x7FFF == 0 { 0 } else { 255 };
        [wide(v), wide(v >> 5), wide(v >> 10), seen]
    });
    Picture::new(SIDE, SIDE, rgba.collect())
}

/// What an `icon.sys` says.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Title {
    pub lines: [String; 2],
    /// The icons shown at rest, while the save is copied and while it is deleted.
    pub icons: [String; 3],
}

const TITLE: usize = 0xC0;
const TITLE_SIZE: usize = 68;
const ICONS: usize = 0x104;
/// The characters a title may have besides letters and digits, and what they are in it.
const SIGNS: [(char, u8); 12] = [
    (' ', 0x40),
    (':', 0x46),
    ('.', 0x44),
    (',', 0x43),
    ('-', 0x5B),
    ('-', 0x7C),
    ('(', 0x69),
    (')', 0x6A),
    ('&', 0x95),
    ('/', 0x5E),
    ('!', 0x49),
    ('?', 0x48),
];

/// The wide letters of a title as plain ones.
fn from_wide(mut d: &[u8]) -> String {
    let mut out = String::new();
    while let [a, rest @ ..] = d {
        match (a, rest) {
            (0, _) => break,
            (0x80.., [b, rest @ ..]) => {
                let sign = SIGNS.iter().find(|s| s.1 == *b);
                out.push(match (a, b) {
                    (0x81, _) => sign.map_or('?', |s| s.0),
                    (0x82, 0x4F..=0x58) => (b'0' + b - 0x4F) as char,
                    (0x82, 0x60..=0x79) => (b'A' + b - 0x60) as char,
                    (0x82, 0x81..=0x9A) => (b'a' + b - 0x81) as char,
                    _ => '?',
                });
                d = rest;
            }
            (0x80.., []) => break,
            _ => {
                out.push(*a as char);
                d = rest;
            }
        }
    }
    out.trim().to_owned()
}

fn to_wide(text: &str) -> Res<Vec<u8>> {
    let one = |c: char| match c {
        '0'..='9' => Some([0x82, 0x4F + (c as u8 - b'0')]),
        'A'..='Z' => Some([0x82, 0x60 + (c as u8 - b'A')]),
        'a'..='z' => Some([0x82, 0x81 + (c as u8 - b'a')]),
        _ => SIGNS.iter().find(|s| s.0 == c).map(|s| [0x81, s.1]),
    };
    let all = text.chars().map(|c| {
        one(c).ok_or_else(|| format!("A save's title cannot have {c}: only letters, digits, spaces and : . , - ( ) & / ! ?"))
    });
    Ok(all.collect::<Res<Vec<_>>>()?.concat())
}

impl Title {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 0x1C4 || !d.starts_with(b"PS2D") {
            return None;
        }
        let title = &d[TITLE..TITLE + TITLE_SIZE];
        let cut = match u16(d, 6).ok()? as usize {
            c @ 1..TITLE_SIZE => c,
            _ => TITLE_SIZE,
        };
        let icon = |i: usize| latin1(&d[ICONS + i * 64..][..64]);
        Some(Self {
            lines: [from_wide(&title[..cut]), from_wide(&title[cut..])],
            icons: [icon(0), icon(1), icon(2)],
        })
    }

    pub fn write(&self, d: &[u8]) -> Res<Vec<u8>> {
        Self::parse(d).ok_or("This is not a save's icon.sys.")?;
        let [first, second] = [to_wide(&self.lines[0])?, to_wide(&self.lines[1])?];
        if first.len() + second.len() > TITLE_SIZE - 2 {
            return Err("A save's title has up to 33 letters in both lines.".into());
        }
        let mut out = d.to_vec();
        out[TITLE..TITLE + TITLE_SIZE].fill(0);
        put(&mut out, TITLE, &first);
        put(&mut out, TITLE + first.len(), &second);
        put(&mut out, 6, &(first.len() as u16).to_le_bytes());
        for (i, name) in self.icons.iter().enumerate() {
            if name.len() > 63 || !name.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                return Err(format!(
                    "{name} is not the name of a file on a memory card."
                ));
            }
            let at = ICONS + i * 64;
            out[at..at + 64].fill(0);
            put(&mut out, at, name.as_bytes());
        }
        Ok(out)
    }
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use super::*;

    /// A triangle with two shapes and, when asked, a packed texture of one colour.
    pub fn icon(textured: bool) -> Vec<u8> {
        let mut d = Vec::new();
        let kind = if textured { TEXTURED | PACKED | 3 } else { 3 };
        for v in [0x0001_0000, 2, kind, 1f32.to_bits(), 3] {
            d.extend(u32::to_le_bytes(v));
        }
        for (x, y) in [(0, 0), (4096, 0), (0, -4096)] {
            let shape = [x, y, 0, 0i16];
            let rest = [0, 0, -4096, 0, x, 0];
            let all = [&shape[..], &shape, &rest].concat();
            d.extend(all.iter().flat_map(|v| v.to_le_bytes()));
            d.extend([128, 64, 128, 128]);
        }
        for v in [1u32, 60, 0, 0, 1, 0, 2, 0, 0, 0, 0] {
            d.extend(v.to_le_bytes());
        }
        if textured {
            // All but the last two points are red, one is green and one black.
            let runs = [(PIXELS / 2 - 2) as u16, 0x001F, 0xFFFE, 0x03E0, 0];
            d.extend((runs.len() as u32 * 2).to_le_bytes());
            d.extend(runs.iter().flat_map(|v| v.to_le_bytes()));
        }
        d
    }

    pub fn title() -> Vec<u8> {
        let mut d = vec![0; 0x3C4];
        put(&mut d, 0, b"PS2D");
        let t = Title {
            lines: ["Navy (2)".into(), "Save-1".into()],
            icons: ["a.ico".into(), "b.ico".into(), String::new()],
        };
        t.write(&d).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_read_and_given_a_texture() {
        let d = sample::icon(true);
        let i = Icon::parse(&d).unwrap();
        assert_eq!((i.shapes, i.positions.len()), (2, 3));
        assert_eq!(i.positions[2], [0., 1., 0.]);
        assert_eq!((i.normals[0], i.uvs[1]), ([0., 0., 1.], [1., 0.]));
        let t = i.texture.as_ref().unwrap();
        assert_eq!(t.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(t.rgba[PIXELS * 2 - 8..], [0, 255, 0, 255, 0, 0, 0, 0]);
        assert!(i.is_packed());

        let mut new = Picture::new(2, 1, vec![0, 0, 0, 255, 255, 255, 255, 0]);
        let made = Icon::with_texture(&sample::icon(false), &new).unwrap();
        let t = Icon::parse(&made).unwrap().texture.unwrap();
        assert_eq!(t.rgba[..4], [8, 8, 8, 255]);
        assert_eq!(t.rgba[SIDE * 4 - 1], 0);
        new.rgba[0] = 255;
        assert_eq!(Icon::with_texture(&made, &new).unwrap().len(), made.len());
        assert!(Icon::parse(&d[..60]).is_err() && Icon::parse(b"nothing").is_err());
    }

    #[test]
    fn a_title_is_read_and_written() {
        let d = sample::title();
        let mut t = Title::parse(&d).unwrap();
        assert_eq!(t.lines, ["Navy (2)", "Save-1"]);
        assert_eq!(t.icons, ["a.ico", "b.ico", ""]);
        t.lines[0] = "Other".into();
        assert_eq!(Title::parse(&t.write(&d).unwrap()).unwrap(), t);
        t.lines[0] = "é".into();
        assert!(t.write(&d).is_err());
        t.lines[0] = "a".repeat(34);
        assert!(t.write(&d).is_err());
        assert!(Title::parse(&[0; 0x400]).is_none());
    }
}
