//! A model's data taken apart so that it can be put together again with more or less in it. A drawing is a chain of
//! blocks: for each section the texture's name and the material, then for each batch its vertices' colours and its
//! geometry. Blocks that several drawings share stay shared.

use std::collections::{BTreeSet, HashMap};

use crate::{
    Res,
    bytes::{f32, latin1, put_u32, slice, u32},
};

use super::zed::Zed;

/// More than this does not fit in the memory of the unit that draws a batch.
const MOST_VERTICES: usize = 85;
const MOST_TRIANGLES: usize = 255;

#[derive(Clone, Debug)]
pub struct Block {
    pub data: Vec<u8>,
    /// The tag's kind and flags, and the two words after its address.
    high: u32,
    upper: [u32; 2],
    /// Where it was.
    pub source: Option<usize>,
}

impl Block {
    /// The same kind of block with other data.
    pub fn with(&self, data: Vec<u8>) -> Self {
        Self {
            data,
            source: None,
            ..*self
        }
    }
}

/// Blocks by their place in [`Layout::blocks`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Batch {
    pub colors: Option<usize>,
    pub geometry: usize,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: usize,
    pub material: Option<usize>,
    pub batches: Vec<Batch>,
}

#[derive(Clone, Debug)]
pub struct Visual {
    pub key: String,
    /// The record with the chain's place.
    stub: usize,
    header: [u32; 3],
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub blocks: Vec<Block>,
    pub visuals: Vec<Visual>,
}

impl Layout {
    /// None when the model has something in its chains that is not understood.
    pub fn parse(z: &Zed, model: usize) -> Option<Self> {
        let d = &z.nodes[model].data;
        let stubs: Vec<(usize, usize)> = z
            .children(model)
            .into_iter()
            .filter(|i| z.nodes[*i].data.len() == 4)
            .map(|i| Some((i, u32(&z.nodes[i].data, 0).ok()? as usize)))
            .collect::<Option<_>>()?;
        if stubs.is_empty() {
            return None;
        }
        // A name's length is not stored: it runs to where the next block starts.
        let mut starts = BTreeSet::new();
        let mut chains = Vec::new();
        for (stub, at) in stubs {
            let count = u32(d, at).ok()? as usize & 0xFFFF;
            let tags = slice(d, at + 16, count * 16).ok()?.as_chunks::<16>().0;
            starts.insert(at);
            starts.extend(
                tags.iter()
                    .filter_map(|t| u32(t, 4).ok())
                    .map(|a| a as usize),
            );
            chains.push((stub, at, tags));
        }
        let mut out = Self {
            blocks: Vec::new(),
            visuals: Vec::new(),
        };
        let mut known: HashMap<(usize, usize), usize> = HashMap::new();
        for (stub, at, tags) in chains {
            let mut v = Visual {
                key: z.nodes[stub].name.clone(),
                stub,
                header: [4, 8, 12].map(|k| u32(d, at + k).unwrap_or_default()),
                sections: Vec::new(),
            };
            let mut colors = None;
            for t in tags {
                let [lo, from, a, b] = [0, 4, 8, 12].map(|k| u32(t, k).unwrap_or_default());
                let from = from as usize;
                let kind = lo >> 16 & 0xFF;
                let len = if kind == 6 {
                    let next = starts.range(from + 1..).next();
                    next.map_or(d.len(), |n| (*n).min(d.len()))
                        .checked_sub(from)?
                } else {
                    (lo & 0xFFFF) as usize * 16
                };
                let data = slice(d, from, len).ok()?;
                let block = *known.entry((from, len)).or_insert_with(|| {
                    out.blocks.push(Block {
                        data: data.to_vec(),
                        high: lo & 0xFFFF_0000,
                        upper: [a, b],
                        source: Some(from),
                    });
                    out.blocks.len() - 1
                });
                match kind {
                    6 => {
                        v.sections.push(Section {
                            name: block,
                            material: None,
                            batches: Vec::new(),
                        });
                        colors = None;
                    }
                    3 => v.sections.last_mut()?.material = Some(block),
                    4 => colors = Some(block),
                    2 => v.sections.last_mut()?.batches.push(Batch {
                        colors: colors.take(),
                        geometry: block,
                    }),
                    _ => return None,
                }
            }
            out.visuals.push(v);
        }
        Some(out)
    }

    pub fn texture(&self, s: &Section) -> String {
        latin1(&self.blocks[s.name].data)
    }

    pub fn add(&mut self, b: Block) -> usize {
        self.blocks.push(b);
        self.blocks.len() - 1
    }

    /// The first batch whose geometry was at `offset`.
    pub fn batch_at(&self, offset: usize) -> Option<Batch> {
        self.visuals
            .iter()
            .flat_map(|v| &v.sections)
            .flat_map(|s| &s.batches)
            .find(|b| self.blocks[b.geometry].source == Some(offset))
            .copied()
    }

    /// Puts the model together again in its record and its drawings'.
    pub fn write(&self, z: &mut Zed, model: usize) {
        fn put(l: &Layout, d: &mut Vec<u8>, at: &mut HashMap<usize, u32>, block: usize) -> u32 {
            *at.entry(block).or_insert_with(|| {
                let start = d.len();
                d.extend(&l.blocks[block].data);
                d.resize(d.len().next_multiple_of(16), 0);
                start as u32
            })
        }
        let (mut d, mut at) = (Vec::new(), HashMap::new());
        for v in &self.visuals {
            for b in v.sections.iter().flat_map(|s| &s.batches) {
                put(self, &mut d, &mut at, b.geometry);
            }
            for s in &v.sections {
                for b in s.material.into_iter().chain([s.name]) {
                    put(self, &mut d, &mut at, b);
                }
            }
        }
        for v in &self.visuals {
            let mut tags: Vec<[u32; 4]> = Vec::new();
            for s in &v.sections {
                let batches = s.batches.iter().flat_map(|b| [b.colors, Some(b.geometry)]);
                for block in [Some(s.name), s.material]
                    .into_iter()
                    .chain(batches)
                    .flatten()
                {
                    let place = put(self, &mut d, &mut at, block);
                    let b = &self.blocks[block];
                    let len = if block == s.name {
                        0
                    } else {
                        b.data.len() / 16
                    };
                    tags.push([b.high | len as u32, place, b.upper[0], b.upper[1]]);
                }
            }
            let start = d.len() as u32;
            let words = [tags.len() as u32].into_iter().chain(v.header);
            for w in words.chain(tags.into_iter().flatten()) {
                d.extend(w.to_le_bytes());
            }
            z.nodes[v.stub].data = start.to_le_bytes().to_vec();
        }
        z.nodes[model].data = d;
    }

    /// A block of colours for as many vertices as `rgba` has.
    pub fn colors(&self, rgba: &[u8], like: Option<usize>) -> Block {
        let mut data = rgba.to_vec();
        data.resize(data.len().next_multiple_of(16), 0);
        let count = (rgba.len() / 4) as u32;
        match like {
            Some(like) => {
                let mut b = self.blocks[like].with(data);
                b.upper[1] = b.upper[1] & 0xFF00_FFFF | count << 16;
                b
            }
            None => Block {
                data,
                high: 0x3004_0000,
                upper: [0x0100_0103, 0x6E00_C006 | count << 16],
                source: None,
            },
        }
    }
}

/// A batch's geometry as it is stored: 16 bytes a vertex (place, normal and texture place in whole steps), and for a
/// triangle its corners, a flag and its normal.
#[derive(Clone, Debug)]
pub struct Geometry {
    head: Vec<u8>,
    index_word: u32,
    pub origin: [f32; 3],
    pub scale: f32,
    pub vertices: Vec<[u8; 16]>,
    pub triangles: Vec<[u8; 3]>,
    pub flags: Vec<u8>,
    pub normals: Vec<[u8; 6]>,
}

impl Geometry {
    /// With nothing in it, and vertices in steps of `scale / 32768`, or of a sixteenth where the scale is 1.
    pub fn new(scale: f32) -> Self {
        let head = [
            0x0100_0101u32,
            0x6C04_8000,
            0x8000,
            0x303E_C000,
            0x412,
            0,
            0x8000,
            0x303D_C000,
            0x412,
            0,
        ];
        Self {
            head: head.iter().flat_map(|w| w.to_le_bytes()).collect(),
            index_word: 0,
            origin: [0.; 3],
            scale,
            vertices: Vec::new(),
            triangles: Vec::new(),
            flags: Vec::new(),
            normals: Vec::new(),
        }
    }

    pub fn read(d: &[u8]) -> Res<Self> {
        let (count, triangles) = (u32(d, 0x30)? as usize, u32(d, 0x34)? as usize);
        let at = 0x50 + count * 16 + 8;
        let list = slice(d, at, triangles * 4)?.as_chunks::<4>().0;
        let normals = at + triangles * 4 + 8;
        Ok(Self {
            head: slice(d, 0, 0x28)?.to_vec(),
            index_word: u32(d, 0x2C)?,
            origin: [f32(d, 0x38)?, f32(d, 0x3C)?, f32(d, 0x40)?],
            scale: f32(d, 0x44)?,
            vertices: slice(d, 0x50, count * 16)?.as_chunks::<16>().0.to_vec(),
            triangles: list
                .iter()
                .map(|t| [t[0] / 3, t[1] / 3, t[2] / 3])
                .collect(),
            flags: list.iter().map(|t| t[3]).collect(),
            normals: (0..triangles)
                .map(|i| {
                    let n = d.get(normals + i * 6..normals + i * 6 + 6);
                    n.map_or([0; 6], |n| n.try_into().expect("6 bytes"))
                })
                .collect(),
        })
    }

    /// The same with nothing in it.
    pub fn empty(&self) -> Self {
        Self {
            head: self.head.clone(),
            vertices: Vec::new(),
            triangles: Vec::new(),
            flags: Vec::new(),
            normals: Vec::new(),
            ..*self
        }
    }

    pub fn to_bytes(&self) -> Res<Vec<u8>> {
        let (nv, nt) = (self.vertices.len(), self.triangles.len());
        if nv == 0 || nt == 0 {
            return Err("A batch needs vertices and triangles.".into());
        }
        if nv > MOST_VERTICES || nt > MOST_TRIANGLES {
            return Err(format!(
                "A batch holds at most {MOST_VERTICES} vertices and {MOST_TRIANGLES} triangles."
            ));
        }
        let (n, t) = (nv as u32, nt as u32);
        let index = 4 + 3 * n;
        let mut d = self.head.clone();
        let loops = u32(&d, 0x18)?;
        put_u32(&mut d, 0x18, loops & 0xFFFF_8000 | n);
        let words = |d: &mut Vec<u8>, w: &[u32]| {
            for w in w {
                d.extend(w.to_le_bytes());
            }
        };
        words(&mut d, &[index, self.index_word, n, t]);
        words(&mut d, &self.origin.map(f32::to_bits));
        let vertices = 0x6D00_8004 | (2 * n) << 16;
        words(&mut d, &[self.scale.to_bits(), 0x0100_0203, vertices]);
        d.extend(self.vertices.iter().flatten());
        words(&mut d, &[0x0100_0102, 0x6E00_C000 | t << 16 | index]);
        for (i, c) in self.triangles.iter().enumerate() {
            d.extend(c.map(|c| c * 3));
            d.push(self.flags.get(i).copied().unwrap_or(3));
        }
        words(&mut d, &[0x0100_0102, 0x6900_8000 | t << 16 | (index + 1)]);
        d.extend(self.normals.iter().flatten());
        d.resize(d.len().next_multiple_of(4), 0);
        words(&mut d, &[0x1700_0000]);
        d.resize(d.len().next_multiple_of(16), 0);
        Ok(d)
    }

    /// Adds a triangle with the normal its corners give it.
    pub fn triangle(&mut self, corners: [u8; 3]) {
        self.normals.push(self.normal(corners));
        self.triangles.push(corners);
        self.flags.push(3);
    }

    pub fn normal(&self, corners: [u8; 3]) -> [u8; 6] {
        let [a, b, c] = corners.map(|i| {
            let v = &self.vertices[i as usize];
            [0, 2, 4].map(|k| i16::from_le_bytes([v[k], v[k + 1]]) as f32)
        });
        let n = crate::scene::cross(crate::scene::sub(b, a), crate::scene::sub(c, a));
        let len = crate::scene::length(n);
        let len = if len == 0. { 1. } else { len };
        let mut out = [0; 6];
        for (k, v) in n.iter().enumerate() {
            put_i16(&mut out, k * 2, v / len * 32766.);
        }
        out
    }
}

/// A number in whole steps, as near as they go.
pub fn put_i16(d: &mut [u8], at: usize, v: f32) {
    let v = v.round_ties_even().clamp(-32767., 32767.) as i16;
    d[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn a_model_put_together_draws_the_same() {
        use super::super::model::{Unit, chains_of, parse_chains, read_batch};
        let mut z = Zed::parse(&fixture::models()).unwrap();
        let read = |z: &Zed| {
            let d = &z.nodes[0].data;
            let c = parse_chains(d, &chains_of(z, 0)).remove(0);
            let b = &c.sections[0].batches[0];
            let c2 = read_batch(d, b, Unit::Sixteenth, &crate::matrix::IDENTITY).unwrap();
            (
                c.sections[0].texture.clone(),
                c2.positions,
                c2.triangles,
                c2.colors,
            )
        };
        let before = read(&z);
        let mut l = Layout::parse(&z, 0).unwrap();
        let g = l.visuals[0].sections[0].batches[0].geometry;
        l.blocks[g].data = Geometry::read(&l.blocks[g].data)
            .unwrap()
            .to_bytes()
            .unwrap();
        l.write(&mut z, 0);
        assert_eq!(read(&z), before);
        let again = Layout::parse(&z, 0).unwrap();
        let mut z2 = z.clone();
        again.write(&mut z2, 0);
        assert_eq!(z2.nodes, z.nodes);
    }
}
