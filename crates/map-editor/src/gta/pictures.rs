//! Texture dictionaries (`.TXD`): each texture is a header, then its pixels and colours in the packets that send them
//! to the console. Pixels of 8 and 4 bits are sent as if they were of 32 and 16, which the console's memory lays out
//! another way, so they are read back as it would.

use std::collections::HashMap;

use crate::{
    Res,
    zipper::texture::{Form, Header, Texture},
};

use super::files::{DICTIONARY, Piece, RASTER, half, long, text, word};

/// Blocks of a page of 32 and of 8 bits, by row and column.
const BLOCKS_32: [[u8; 8]; 4] = [
    [0, 1, 4, 5, 16, 17, 20, 21],
    [2, 3, 6, 7, 18, 19, 22, 23],
    [8, 9, 12, 13, 24, 25, 28, 29],
    [10, 11, 14, 15, 26, 27, 30, 31],
];
/// Those of 16 and of 4 bits.
const BLOCKS_16: [[u8; 4]; 8] = [
    [0, 2, 8, 10],
    [1, 3, 9, 11],
    [4, 6, 12, 14],
    [5, 7, 13, 15],
    [16, 18, 24, 26],
    [17, 19, 25, 27],
    [20, 22, 28, 30],
    [21, 23, 29, 31],
];
/// Where the pixels of a block's first rows are in it, for each number of bits. The rows after them go on alike.
const WORDS: [[u8; 8]; 2] = [[0, 1, 4, 5, 8, 9, 12, 13], [2, 3, 6, 7, 10, 11, 14, 15]];
const HALVES: [[u8; 16]; 2] = [
    [0, 2, 8, 10, 16, 18, 24, 26, 1, 3, 9, 11, 17, 19, 25, 27],
    [4, 6, 12, 14, 20, 22, 28, 30, 5, 7, 13, 15, 21, 23, 29, 31],
];
const BYTES: [[u8; 16]; 8] = [
    [0, 4, 16, 20, 32, 36, 48, 52, 2, 6, 18, 22, 34, 38, 50, 54],
    [
        8, 12, 24, 28, 40, 44, 56, 60, 10, 14, 26, 30, 42, 46, 58, 62,
    ],
    [33, 37, 49, 53, 1, 5, 17, 21, 35, 39, 51, 55, 3, 7, 19, 23],
    [
        41, 45, 57, 61, 9, 13, 25, 29, 43, 47, 59, 63, 11, 15, 27, 31,
    ],
    [
        96, 100, 112, 116, 64, 68, 80, 84, 98, 102, 114, 118, 66, 70, 82, 86,
    ],
    [
        104, 108, 120, 124, 72, 76, 88, 92, 106, 110, 122, 126, 74, 78, 90, 94,
    ],
    [
        65, 69, 81, 85, 97, 101, 113, 117, 67, 71, 83, 87, 99, 103, 115, 119,
    ],
    [
        73, 77, 89, 93, 105, 109, 121, 125, 75, 79, 91, 95, 107, 111, 123, 127,
    ],
];
/// Of 4 bits: the first 8 of a row's 32, as each 8 after them are 2, 4 and 6 more.
const NIBBLES: [[u8; 8]; 8] = [
    [0, 8, 32, 40, 64, 72, 96, 104],
    [16, 24, 48, 56, 80, 88, 112, 120],
    [65, 73, 97, 105, 1, 9, 33, 41],
    [81, 89, 113, 121, 17, 25, 49, 57],
    [192, 200, 224, 232, 128, 136, 160, 168],
    [208, 216, 240, 248, 144, 152, 176, 184],
    [129, 137, 161, 169, 193, 201, 225, 233],
    [145, 153, 177, 185, 209, 217, 241, 249],
];

/// Where a pixel is in the console's memory, counted in pixels of its own size. `wide` is how many 64 pixels a row has.
pub(super) fn place(form: Form, x: usize, y: usize, wide: usize) -> usize {
    match form {
        Form::Index8 => {
            let page = (y >> 6) * (wide / 2).max(1) + (x >> 7);
            let block = BLOCKS_32[(y & 63) >> 4][(x & 127) >> 4] as usize;
            let own = BYTES[y & 7][x & 15] as usize + (y & 8) * 16;
            page * 8192 + block * 256 + own
        }
        Form::Index4 => {
            let page = (y >> 7) * (wide / 2).max(1) + (x >> 7);
            let block = BLOCKS_16[(y & 127) >> 4][(x & 127) >> 5] as usize;
            let own = NIBBLES[y & 7][x & 7] as usize + (x & 24) / 4 + (y & 8) * 32;
            page * 16384 + block * 512 + own
        }
        Form::Rgba16 => {
            let page = (y >> 6) * wide + (x >> 6);
            let block = BLOCKS_16[(y & 63) >> 3][(x & 63) >> 4] as usize;
            let own = HALVES[y & 1][x & 15] as usize + (y & 6) * 16;
            page * 4096 + block * 128 + own
        }
        _ => {
            let page = (y >> 5) * wide + (x >> 6);
            let block = BLOCKS_32[(y & 31) >> 3][(x & 63) >> 3] as usize;
            let own = WORDS[y & 1][x & 7] as usize + (y & 6) * 8;
            page * 2048 + block * 64 + own
        }
    }
}

/// What a packet sends: what it sets first, and the data.
struct Packet<'a> {
    registers: Vec<(u64, u64)>,
    data: &'a [u8],
}

impl Packet<'_> {
    fn register(&self, which: u64) -> Option<u64> {
        self.registers.iter().rfind(|r| r.0 == which).map(|r| r.1)
    }
}

/// The first packet there; none when the data is not in one.
fn packet(d: &[u8]) -> Option<Packet<'_>> {
    let (low, high) = (long(d, 0), long(d, 8));
    if d.len() < 32 || low >> 58 & 3 != 0 || high != 0xE {
        return None;
    }
    let count = low as usize & 0x7FFF;
    let registers = (1..=count).map(|i| (long(d, i * 16 + 8), long(d, i * 16)));
    let at = (count + 1) * 16;
    let len = (long(d, at) as usize & 0x7FFF) * 16;
    let start = (at + 16).min(d.len());
    Some(Packet {
        registers: registers.collect(),
        data: &d[start..(start + len).min(d.len())],
    })
}

fn short_color(c: u16) -> [u8; 4] {
    let of = |shift: u32| ((c >> shift & 31) as u32 * 255 / 31) as u8;
    [of(0), of(5), of(10), if c & 0x8000 != 0 { 0x80 } else { 0 }]
}

#[derive(Clone, Copy)]
struct Raster {
    head: Piece,
    data: Piece,
}

/// The textures of one file, by name.
pub struct Dictionary {
    data: Vec<u8>,
    /// In the file's order, with the names as it has them.
    pub names: Vec<String>,
    rasters: HashMap<String, Raster>,
}

impl Dictionary {
    pub fn parse(data: Vec<u8>) -> Option<Self> {
        let all = Piece::whole(&data).find(&data, DICTIONARY)?;
        let (mut names, mut rasters) = (Vec::new(), HashMap::new());
        for t in all.of(&data, RASTER) {
            let own: Vec<Piece> = t.pieces(&data).collect();
            let [_, name, _, raster, ..] = own[..] else {
                continue;
            };
            let inside: Vec<Piece> = raster.pieces(&data).collect();
            let [head, body, ..] = inside[..] else {
                continue;
            };
            let name = text(&data, name.at, name.size);
            rasters.entry(name.to_lowercase()).or_insert_with(|| {
                names.push(name);
                Raster { head, data: body }
            });
        }
        Some(Self {
            data,
            names,
            rasters,
        })
    }

    pub fn has(&self, name: &str) -> bool {
        self.rasters.contains_key(&name.to_lowercase())
    }

    pub fn header(&self, name: &str) -> Res<Header> {
        self.raster(name).map(|r| r.0)
    }

    fn raster(&self, name: &str) -> Res<(Header, Raster)> {
        let none = || format!("There is no texture {name}.");
        let r = *self.rasters.get(&name.to_lowercase()).ok_or_else(none)?;
        let [w, h, bits] = [0, 4, 8].map(|k| word(&self.data, r.head.at + k) as usize);
        let fits = 1..=1024;
        let form = match bits {
            4 => Form::Index4,
            8 => Form::Index8,
            16 => Form::Rgba16,
            32 => Form::Rgba32,
            _ => {
                return Err(format!(
                    "{name} has {bits} bits a pixel, which is not known."
                ));
            }
        };
        if r.head.size < 56 || !fits.contains(&w) || !fits.contains(&h) {
            return Err(format!("{name} says it is {w} by {h}."));
        }
        Ok((Header::new(w, h, form), r))
    }

    pub fn texture(&self, name: &str) -> Res<Texture> {
        let (mut header, r) = self.raster(name)?;
        let d = &self.data;
        let (w, h) = (header.width, header.height);
        let settings = long(d, r.head.at + 16);
        let sizes = [48, 52].map(|k| word(d, r.head.at + k) as usize);
        if sizes[0] + sizes[1] > r.data.size {
            return Err(format!("{name} is cut short."));
        }
        let (pixels, colors) = d[r.data.at..][..sizes[0] + sizes[1]].split_at(sizes[0]);
        let sent = packet(pixels);
        let raw = sent.as_ref().map_or(pixels, |p| p.data);
        let byte = |i: usize| raw.get(i).copied().unwrap_or(0);
        let rgba: Vec<[u8; 4]> = match header.form {
            Form::Rgba32 => (0..w * h).map(|i| word(raw, i * 4).to_le_bytes()).collect(),
            Form::Rgba16 => (0..w * h).map(|i| short_color(half(raw, i * 2))).collect(),
            form => {
                let count = 1 << form.bits();
                let colors = packet(colors)
                    .ok_or_else(|| format!("{name} has no colours."))?
                    .data;
                // The 256 colours are in blocks of 8 by 2.
                let order = |i: usize| match count {
                    256 => i & !0x18 | (i & 8) << 1 | (i & 16) >> 1,
                    _ => i,
                };
                let wide = match settings >> 51 & 15 {
                    0 => 4,
                    2 | 10 => 2,
                    n => {
                        return Err(format!(
                            "{name} has colours of kind {n}, which is not known."
                        ));
                    }
                };
                if colors.len() < count * wide {
                    return Err(format!("{name} has too few colours."));
                }
                let color = |i: usize| match wide {
                    4 => word(colors, order(i) * 4).to_le_bytes(),
                    _ => short_color(half(colors, order(i) * 2)),
                };
                let palette: Vec<[u8; 4]> = (0..count).map(color).collect();
                let index: Vec<u8> =
                    match sent.as_ref().and_then(|p| laid_out(p, &header, settings)) {
                        Some(all) => all,
                        None if count == 256 => (0..w * h).map(byte).collect(),
                        None => (0..w * h)
                            .map(|i| byte(i / 2) >> (i % 2 * 4) & 15)
                            .collect(),
                    };
                index.into_iter().map(|i| palette[i as usize]).collect()
            }
        };
        let rgba = rgba
            .into_iter()
            .map(|[r, g, b, a]| [r, g, b, a.saturating_mul(2)]);
        let rgba: Vec<[u8; 4]> = rgba.collect();
        header.blend = rgba.iter().any(|c| (1..250).contains(&c[3]));
        if !header.blend && rgba.iter().any(|c| c[3] < 250) {
            header.alpha_test = Some(0.5);
        }
        Ok(Texture::new(header, rgba.into_flattened()))
    }
}

/// The pixels of a texture that was sent as one with larger ones; none when it was not.
fn laid_out(p: &Packet, header: &Header, settings: u64) -> Option<Vec<u8>> {
    let size = p.register(0x52)?;
    let (rw, rh) = (size as usize & 0xFFF, (size >> 32) as usize & 0xFFF);
    let own = settings >> 20 & 0x3F;
    let sent = match p.register(0x50) {
        Some(r) => r >> 56 & 0x3F,
        None if p.data.len() >= rw * rh * 4 => 0,
        None => 2,
    };
    if sent == own {
        return None;
    }
    let wide = (settings >> 14 & 0x3F).max(1) as usize;
    let (form, bytes) = match sent {
        2 => (Form::Rgba16, 2),
        _ => (Form::Rgba32, 4),
    };
    let mut memory = Vec::new();
    for (i, v) in p.data.chunks_exact(bytes).take(rw * rh).enumerate() {
        let at = place(form, i % rw, i / rw, (wide / 2).max(1)) * bytes;
        if memory.len() < at + bytes {
            memory.resize(at + bytes, 0);
        }
        memory[at..at + bytes].copy_from_slice(v);
    }
    let read = |i: usize| {
        let at = place(header.form, i % header.width, i / header.width, wide);
        let byte = |at: usize| memory.get(at).copied().unwrap_or(0);
        match header.form {
            Form::Index8 => byte(at),
            _ => byte(at / 2) >> (at % 2 * 4) & 15,
        }
    };
    Some((0..header.width * header.height).map(read).collect())
}

/// One texture over another, at the size of the larger.
pub fn over(under: &Texture, over: &Texture) -> Texture {
    let size = |t: &Texture| (t.header.width, t.header.height);
    let ((aw, ah), (bw, bh)) = (size(under), size(over));
    let (w, h) = (aw.max(bw), ah.max(bh));
    let mut rgba = Vec::with_capacity(w * h * 4);
    let pick = |t: &Texture, x: usize, y: usize| {
        let (tw, th) = size(t);
        let at = (y * th / h * tw + x * tw / w) * 4;
        std::array::from_fn::<u32, 4, _>(|k| t.rgba[at + k] as u32)
    };
    for i in 0..w * h {
        let (a, b) = (pick(under, i % w, i / w), pick(over, i % w, i / w));
        let (low, high) = (a[3] * (255 - b[3]), b[3] * 255);
        let all = low + high;
        for k in 0..3 {
            let mixed = (b[k] * high + a[k] * low + all / 2).checked_div(all);
            rgba.push(mixed.unwrap_or(0) as u8);
        }
        rgba.push(((all + 127) / 255) as u8);
    }
    let larger = if bw * bh > aw * ah { over } else { under };
    let mut header = Header::new(w, h, larger.header.form);
    let alphas = || rgba.iter().skip(3).step_by(4);
    header.blend = alphas().any(|a| (1..250).contains(a));
    if !header.blend && alphas().any(|a| *a < 250) {
        header.alpha_test = Some(0.5);
    }
    Texture::new(header, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pixel_of_a_page_has_its_own_place() {
        for (form, w, h) in [
            (Form::Index8, 128, 64),
            (Form::Index4, 128, 128),
            (Form::Rgba16, 64, 64),
            (Form::Rgba32, 64, 32),
        ] {
            let mut seen = vec![false; w * h];
            for i in 0..w * h {
                let at = place(form, i % w, i / w, w / 64);
                assert!(!std::mem::replace(&mut seen[at], true), "{form:?} {at}");
            }
            // The next page follows.
            assert_eq!(place(form, w, 0, w / 64 * 2), w * h);
        }
    }
}
