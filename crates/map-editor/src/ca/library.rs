//! A library: an `ASST` resource (characters, vehicles, props, skies, weapons) or an `ISLE` (an island, the world of a
//! map). Vectors in its header, a begin and an end each, list its models, mesh objects, textures and palettes.
//!
//! A model is a tree of nodes: the hash of its name at 4, its place at 0x10, its children at 0x50 and what it draws at
//! 0x98. A mesh object has DMA chains, whose tags of kind 6 set a material, 3 send colours and 2 a batch like SOCOM
//! II's. The materials take the object's textures in the order they first come.

use std::sync::Arc;

use crate::{
    Res,
    bytes::{f32, slice, u16, u32},
    matrix::{IDENTITY, Matrix, multiply},
    zipper::{
        model::{Batch, Chunk, Unit, alpha_blends, read_batch},
        texture::{Form, Header, Texture},
    },
};

use super::ge;

const OBJECT: u32 = 0x0084_1398;
const GEOMETRY: [u32; 2] = [0x0100_0101, 0x6C04_8000];
/// Registers of the PS2's graphics chip a material sets.
const TEX0: u64 = 0x06;
const CLAMP: u64 = 0x08;
const ALPHA: u64 = 0x42;
const TEST: u64 = 0x47;
/// What in a `TEX0` tells one texture from another.
const TEX0_OWN: u64 = 0x3FFF | 0x3F << 14 | 0x3F << 20 | 0xFF << 26 | 0x3FFF << 37 | 0xF << 51;

pub fn texture_name(hash: u32) -> String {
    format!("ca_{hash:08x}")
}

#[derive(Clone, Debug)]
pub struct Node {
    pub at: usize,
    pub hash: u32,
    pub parent: Option<usize>,
    pub local: Matrix,
    pub world: Matrix,
    pub objects: Vec<usize>,
}

/// Something an island has many of: a rock, a tree, a crate.
#[derive(Clone, Debug)]
pub struct Scattered {
    /// Its record.
    pub at: usize,
    /// The model it is of, or on the PSP the mesh object.
    pub what: usize,
    pub matrix: Matrix,
}

#[derive(Clone)]
pub struct Library {
    pub data: Arc<[u8]>,
    vectors: usize,
    pub psp: bool,
}

impl Library {
    pub fn new(data: Arc<[u8]>, psp: bool) -> Option<Self> {
        let version = u32(&data, 0).ok()? as usize;
        if data.len() < 0x60 || !(1..=4).contains(&version) {
            return None;
        }
        let out = Self {
            data,
            vectors: 0x20 + 4 * version,
            psp,
        };
        (!out.models().is_empty() || !out.textures().is_empty()).then_some(out)
    }

    /// The second library in one of version 3 or 4: in `global_assets`, the weapons.
    pub fn nested(&self) -> Option<Self> {
        let at = self.word(0x0C);
        let out = Self {
            vectors: at + 0x18,
            ..self.clone()
        };
        let there = self.word(0) >= 3 && at > 0 && at + 0x58 < self.data.len();
        (there && !out.models().is_empty()).then_some(out)
    }

    pub fn u32(&self, at: usize) -> u32 {
        u32(&self.data, at).unwrap_or(0)
    }

    pub fn word(&self, at: usize) -> usize {
        self.u32(at) as usize
    }

    fn u64(&self, at: usize) -> u64 {
        self.u32(at) as u64 | (self.u32(at + 4) as u64) << 32
    }

    pub fn f32(&self, at: usize) -> f32 {
        f32(&self.data, at).unwrap_or(f32::NAN)
    }

    pub fn matrix(&self, at: usize) -> Option<Matrix> {
        let m: Matrix = std::array::from_fn(|i| self.f32(at + i * 4));
        m.iter().all(|v| v.is_finite()).then_some(m)
    }

    /// The offsets a vector at `at` holds.
    fn vector(&self, at: usize) -> Vec<usize> {
        let (begin, end) = (self.word(at), self.word(at + 4));
        if begin == 0 || end < begin || end > self.data.len() || end - begin > 4_000_000 {
            return Vec::new();
        }
        (begin..end)
            .step_by(4)
            .filter(|p| p + 4 <= end)
            .map(|p| self.word(p))
            .collect()
    }

    pub fn models(&self) -> Vec<usize> {
        self.vector(self.vectors)
    }

    pub fn objects(&self) -> Vec<usize> {
        self.vector(self.vectors + 0x10)
    }

    pub fn textures(&self) -> Vec<usize> {
        self.vector(self.vectors + 0x20)
    }

    pub fn is_mesh(&self, object: usize) -> bool {
        if self.psp {
            ge::is_mesh(self.u32(object))
        } else {
            self.u32(object) == OBJECT
        }
    }

    /// The hash of a model's name.
    pub fn hash_of(&self, model: usize) -> u32 {
        self.u32(model + 4)
    }

    /// A model's nodes, its root first and each after its parent.
    pub fn nodes(&self, model: usize) -> Vec<Node> {
        let mut out: Vec<Node> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut left = vec![(model, None)];
        while let Some((at, parent)) = left.pop() {
            if at == 0 || at + 0xA0 > self.data.len() || !seen.insert(at) {
                continue;
            }
            let local = self.matrix(at + 0x10).unwrap_or(IDENTITY);
            let above = parent.map_or(IDENTITY, |p: usize| out[p].world);
            let index = out.len();
            out.push(Node {
                at,
                hash: self.hash_of(at),
                parent,
                local,
                world: multiply(&above, &local),
                objects: self.vector(at + if self.psp { 0x9C } else { 0x98 }),
            });
            let children = self.vector(at + 0x50);
            left.extend(children.into_iter().rev().map(|c| (c, Some(index))));
        }
        out
    }

    // -- meshes

    /// What a mesh object draws, moved by `world`.
    pub fn chunks(&self, object: usize, world: &Matrix, visual: &str, unit: Unit) -> Vec<Chunk> {
        if self.psp {
            return ge::chunks(self, object, world, visual);
        }
        if self.u32(object) != OBJECT {
            return Vec::new();
        }
        let textures = self.vector(object + 0x40);
        let mut packets: Vec<usize> = Vec::new();
        let (mut texture, mut blend) = (None, None);
        let mut out = Vec::new();
        for chain in self.vector(object + 0x30) {
            let mut colors = None;
            for tag in 1..=self.word(chain) & 0xFFFF {
                let tag = chain + tag * 16;
                if tag + 16 > self.data.len() {
                    break;
                }
                let (word, at) = (self.word(tag), self.word(tag + 4));
                let (kind, len) = (word >> 16 & 0xFF, (word & 0xFFFF) * 16);
                if at + len > self.data.len() {
                    continue;
                }
                match kind {
                    6 => {
                        let place = packets.iter().position(|p| *p == at);
                        let place = place.unwrap_or_else(|| {
                            packets.push(at);
                            packets.len() - 1
                        });
                        let set = self.registers(at, len);
                        let own = |t: &&usize| {
                            let (a, b) = (set.get(TEX0), self.tex0(**t));
                            a.is_some() && a.map(|v| v & TEX0_OWN) == b.map(|v| v & TEX0_OWN)
                        };
                        let found = textures.get(place).or_else(|| textures.iter().find(own));
                        texture = found.copied().or(texture);
                        blend = set.get(ALPHA).map(|a| alpha_blends(a as u32));
                    }
                    3 => colors = Some((at, len)),
                    2 => {
                        let starts = |o: &usize| [self.u32(*o), self.u32(o + 4)] == GEOMETRY;
                        if let Some(offset) = (at..at + len).step_by(16).find(starts) {
                            let batch = Batch { offset, colors };
                            if let Ok(mut c) = read_batch(&self.data, &batch, unit, world) {
                                // V goes down in these games.
                                c.uvs.iter_mut().for_each(|uv| uv[1] = 1. - uv[1]);
                                c.visual = visual.to_owned();
                                c.texture = texture.map(|t| texture_name(self.texture_hash(t)));
                                c.blend = blend;
                                out.push(c);
                            }
                        }
                        colors = None;
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// The registers the first packet from `at` sets.
    fn registers(&self, at: usize, len: usize) -> Set {
        let end = (at + len).min(self.data.len());
        for p in (at..end.saturating_sub(15)).step_by(16) {
            let (low, high) = (self.u64(p), self.u64(p + 8));
            let count = (low & 0x7FFF) as usize;
            if high == 0xE && low >> 60 == 1 && (1..=32).contains(&count) {
                let all = (0..count).filter(|i| p + 32 + 16 * i <= self.data.len());
                return Set(all
                    .map(|i| (self.u64(p + 24 + 16 * i), self.u64(p + 16 + 16 * i)))
                    .collect());
            }
        }
        Set(Vec::new())
    }

    // -- things strewn over an island

    pub fn scattered(&self) -> Vec<Scattered> {
        if self.psp {
            return ge::scattered(self);
        }
        const SIZE: usize = 0x70;
        const NONE: u32 = 0xBF80_0000;
        let models: std::collections::HashSet<usize> = self.models().into_iter().collect();
        if models.len() < 2 {
            return Vec::new();
        }
        let is_one = |r: usize| {
            models.contains(&self.word(r + 0x60))
                && self.u32(r + 0x64) == 0
                && self.u32(r + 0x68) == NONE
                && self.u32(r + 0x6C) == NONE
        };
        // They are where some vector of whole records says, all of models of this library.
        let mut found = std::collections::BTreeSet::new();
        for o in (0..self.data.len().saturating_sub(7)).step_by(4) {
            let (begin, end) = (self.word(o), self.word(o + 4));
            if begin == 0
                || end <= begin
                || end > self.data.len()
                || begin & 15 != 0
                || (end - begin) % SIZE != 0
                || found.contains(&begin) && found.contains(&(end - SIZE))
            {
                continue;
            }
            if (begin..end).step_by(SIZE).all(is_one) {
                found.extend((begin..end).step_by(SIZE));
            }
        }
        let of = |at: usize| {
            Some(Scattered {
                at,
                what: self.word(at + 0x60),
                matrix: self.placed(at)?,
            })
        };
        found.into_iter().filter_map(of).collect()
    }

    /// A record's place: a matrix, or a turn, a position and a scale.
    fn placed(&self, r: usize) -> Option<Matrix> {
        if self.u32(r + 0x4C) & 2 == 0 {
            let mut m = self.matrix(r)?;
            (m[3], m[7], m[11], m[15]) = (0., 0., 0., 1.);
            return Some(m);
        }
        let q = [0, 4, 8, 12].map(|k| self.f32(r + k));
        let scale = self.f32(r + 0x2C);
        let len = q.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !(len > 1e-6 && scale.is_finite() && scale != 0.) {
            return None;
        }
        let at = [0x20, 0x24, 0x28].map(|k| self.f32(r + k));
        let mut m = crate::zipper::motion::matrix(at, q.map(|v| v / len));
        m[..12].iter_mut().for_each(|v| *v *= scale);
        m.iter().all(|v| v.is_finite()).then_some(m)
    }

    // -- textures

    pub fn texture_hash(&self, record: usize) -> u32 {
        self.u32(record + if self.psp { 0x08 } else { 0x4C })
    }

    fn own_registers(&self, record: usize) -> Set {
        match self.word(record + 0x14) {
            0 => Set(Vec::new()),
            at => self.registers(at, self.data.len().saturating_sub(at)),
        }
    }

    pub fn tex0(&self, record: usize) -> Option<u64> {
        if self.psp {
            return None;
        }
        self.own_registers(record).get(TEX0)
    }

    /// A texture's size and how it is drawn; an error when its pixels are in another library.
    pub fn header(&self, record: usize) -> Res<Header> {
        if self.psp {
            return ge::header(self, record);
        }
        let set = self.own_registers(record);
        let tex0 = set.get(TEX0).ok_or("The texture does not say its size.")?;
        let form = match tex0 >> 20 & 0x3F {
            0x13 => Form::Index8,
            0x14 => Form::Index4,
            0x02 => Form::Rgba16,
            0x00 => Form::Rgba32,
            other => return Err(format!("The texture is of an unknown kind, 0x{other:X}.")),
        };
        let [w, h] = [26, 30].map(|s| 1usize << (tex0 >> s & 0xF));
        let at = self.word(record + 0x54);
        if at == 0 || w > 4096 || h > 4096 || at + w * h * form.bits() / 8 > self.data.len() {
            return Err("The texture's pixels are not here.".into());
        }
        let mut out = Header::new(w, h, form);
        let clamp = set.get(CLAMP).unwrap_or(0);
        out.clamp = [clamp & 3, clamp >> 2 & 3].map(|m| m == 1 || m == 2);
        out.blend = set.get(ALPHA).is_some_and(|a| alpha_blends(a as u32));
        out.alpha_test = set.get(TEST).and_then(alpha_test);
        if set.0.iter().all(|r| ![ALPHA, TEST, CLAMP].contains(&r.0)) {
            out.alpha_test = Some(0.5);
        }
        Ok(out)
    }

    pub fn texture(&self, record: usize) -> Res<Texture> {
        if self.psp {
            return ge::texture(self, record);
        }
        let header = self.header(record)?;
        let count = header.width * header.height;
        let wide = self.tex0(record).unwrap_or(0) >> 51 & 0xF == 0;
        let palette = |count: usize| -> Res<Vec<[u8; 4]>> {
            let record = self.word(record + 0x58);
            let at = self.word(record + 0x14);
            if record == 0 || at == 0 {
                return Err("The texture's palette is not here.".into());
            }
            (0..count)
                .map(|i| {
                    // 8 to 15 and 16 to 23 of every 32 have changed places.
                    let i = i & !0x18 | (i & 8) << 1 | (i & 16) >> 1;
                    if wide {
                        Ok(of_32(
                            *slice(&self.data, at + i * 4, 4)?.first_chunk().unwrap(),
                        ))
                    } else {
                        Ok(of_16(u16(&self.data, at + i * 2)?))
                    }
                })
                .collect()
        };
        let d = &self.data[self.word(record + 0x54)..];
        let rgba: Vec<u8> = match header.form {
            Form::Index8 => {
                let colors = palette(256)?;
                d[..count]
                    .iter()
                    .flat_map(|i| colors[*i as usize])
                    .collect()
            }
            Form::Index4 => {
                let colors = palette(16)?;
                let at = |i: usize| (d[i / 2] >> ((i & 1) * 4) & 15) as usize;
                (0..count).flat_map(|i| colors[at(i)]).collect()
            }
            Form::Rgba16 => {
                let all = d[..count * 2].as_chunks::<2>().0.iter();
                all.flat_map(|c| of_16(u16::from_le_bytes(*c))).collect()
            }
            _ => {
                let all = d[..count * 4].as_chunks::<4>().0.iter();
                all.flat_map(|c| of_32(*c)).collect()
            }
        };
        Ok(Texture::new(header, rgba))
    }
}

/// Registers and what they are set to.
struct Set(Vec<(u64, u64)>);

impl Set {
    fn get(&self, register: u64) -> Option<u64> {
        self.0.iter().find(|r| r.0 == register).map(|r| r.1)
    }
}

/// How opaque a pixel has to be to be drawn.
fn alpha_test(test: u64) -> Option<f32> {
    let (how, least) = (test >> 1 & 7, test >> 4 & 0xFF);
    match how {
        _ if test & 1 == 0 => None,
        5 | 6 => Some((least as f32 / 128.).min(1.)),
        7 if least == 0 => Some(1. / 255.),
        _ => None,
    }
}

/// The top bit is not used, so all are opaque.
fn of_16(c: u16) -> [u8; 4] {
    let [r, g, b] = [c, c >> 5, c >> 10].map(|v| ((v & 31) as u32 * 255 / 31) as u8);
    [r, g, b, 255]
}

fn of_32([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    [r, g, b, a.saturating_mul(2)]
}
