//! Models in a `*_MDL.ZED`: a record's data holds batches of geometry for the PS2's vector unit, and the record's
//! children point at DMA chains in it, which say what is drawn with which texture and colours.
//!
//! A batch: a 0x50 byte header (counts at 0x30, origin at 0x38, scale at 0x44), 16 bytes a vertex (x, y, z, nx, u, v,
//! ny, nz as 16-bit integers), 8 bytes, then 4 bytes a triangle (its corners times three).

use std::{collections::HashSet, sync::Arc};

use crate::{
    Res,
    bytes::{f32, slice, u32},
    matrix::{Matrix, Vec3, apply, apply_direction},
};

use super::{character::Skin, zed::Zed};

pub const HEADER: usize = 0x50;
pub const VERTEX: usize = 0x10;
const MAGIC: [u32; 2] = [0x0100_0101, 0x6C04_8000];

/// How a batch's integers become lengths.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Unit {
    /// `scale / 32768`: weapons.
    Normalised,
    /// `scale / 16`: maps, props and vehicles.
    #[default]
    Sixteenth,
}

impl Unit {
    pub fn of_flags(vparams: u32) -> Self {
        if vparams & 0x20000 != 0 {
            Unit::Normalised
        } else {
            Unit::Sixteenth
        }
    }
}

/// Where a drawing's chain is in the model's data.
#[derive(Clone, Debug)]
pub struct ChainAt {
    pub key: String,
    pub offset: usize,
}

#[derive(Clone, Debug)]
pub struct Chain {
    pub key: String,
    offset: usize,
    pub sections: Vec<Section>,
}

/// What is drawn with one texture.
#[derive(Clone, Debug, Default)]
pub struct Section {
    pub texture: Option<String>,
    /// Whether its material blends with what is behind, when it says.
    pub blend: Option<bool>,
    pub batches: Vec<Batch>,
}

#[derive(Clone, Debug)]
pub struct Batch {
    pub offset: usize,
    pub colors: Option<(usize, usize)>,
}

/// A part of a model, in the model's space.
#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub visual: String,
    /// Where its geometry is in the model's data, which edits name it by.
    pub offset: usize,
    /// What its own space is moved by to the model's, and the size of its steps.
    pub matrix: Matrix,
    pub unit: Unit,
    /// The scene node that places it.
    pub node: Option<String>,
    pub texture: Option<String>,
    pub blend: Option<bool>,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// V goes up.
    pub uvs: Vec<[f32; 2]>,
    /// 0x80 is full brightness.
    pub colors: Option<Vec<[u8; 4]>>,
    pub triangles: Vec<[u16; 3]>,
    /// The bones a character's vertices follow.
    pub skin: Option<Arc<Skin>>,
}

impl Chunk {
    /// The part of the model a triangle is of, for painting: a character's bone, else its drawing.
    pub fn part(&self, triangle: [usize; 3]) -> String {
        match &self.skin {
            Some(s) => s.of_triangle(triangle).to_owned(),
            None => self.visual.clone(),
        }
    }
}

/// The chains of the model at `index`: its children that hold an offset.
pub fn chains_of(z: &Zed, index: usize) -> Vec<ChainAt> {
    z.children(index)
        .into_iter()
        .map(|c| &z.nodes[c])
        .filter(|n| n.data.len() == 4)
        .map(|n| ChainAt {
            key: n.name.clone(),
            offset: u32(&n.data, 0).unwrap_or_default() as usize,
        })
        .collect()
}

/// Reads the chains; one that makes no sense is left out.
pub fn parse_chains(data: &[u8], at: &[ChainAt]) -> Vec<Chain> {
    let mut seen = HashSet::new();
    let mut out: Vec<Chain> = at
        .iter()
        .filter(|c| seen.insert(c.offset))
        .filter_map(|c| parse_chain(data, c))
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key).then(a.offset.cmp(&b.offset)));
    out
}

fn parse_chain(data: &[u8], c: &ChainAt) -> Option<Chain> {
    let count = u32(data, c.offset).ok()? as usize & 0xFFFF;
    if !(1..=8192).contains(&count) {
        return None;
    }
    let tags = slice(data, c.offset + 16, count * 16).ok()?;
    let mut sections: Vec<Section> = Vec::new();
    let mut colors = None;
    for t in tags.as_chunks::<16>().0.iter() {
        let (lo, at) = (u32(t, 0).ok()?, u32(t, 4).ok()? as usize);
        let len = (lo & 0xFFFF) as usize * 16;
        match lo >> 16 & 0xFF {
            // The texture's name starts a section.
            6 => {
                sections.push(Section {
                    texture: texture_name(data.get(at..)?),
                    ..Section::default()
                });
                colors = None;
            }
            3 => sections.last_mut()?.blend = blends(slice(data, at, len).ok()?),
            4 => {
                slice(data, at, len).ok()?;
                colors = Some((at, len));
            }
            2 => {
                slice(data, at, len.max(HEADER)).ok()?;
                counts(data, at)?;
                if sections.is_empty() {
                    sections.push(Section::default());
                }
                sections.last_mut()?.batches.push(Batch {
                    offset: at,
                    colors: colors.take(),
                });
            }
            _ => return None,
        }
    }
    sections
        .iter()
        .any(|s| !s.batches.is_empty())
        .then(|| Chain {
            key: c.key.clone(),
            offset: c.offset,
            sections,
        })
}

/// A batch's vertices and triangles, when it is one.
fn counts(data: &[u8], at: usize) -> Option<(usize, usize)> {
    if [u32(data, at).ok()?, u32(data, at + 4).ok()?] != MAGIC {
        return None;
    }
    let vertices = u32(data, at + 0x30).ok()? as usize;
    let triangles = u32(data, at + 0x34).ok()? as usize;
    let fits = (1..=4096).contains(&vertices)
        && triangles <= 4096
        && at + HEADER + vertices * VERTEX + 8 + triangles * 4 <= data.len();
    fits.then_some((vertices, triangles))
}

fn texture_name(data: &[u8]) -> Option<String> {
    let name: Vec<u8> = data
        .iter()
        .take(64)
        .copied()
        .take_while(|b| *b != 0)
        .collect();
    let name = name
        .iter()
        .all(|b| (0x20..0x7F).contains(b))
        .then(|| String::from_utf8_lossy(&name).trim().to_lowercase())?;
    let name = name.rsplit(['/', '\\']).next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// What a model's chains send, in one of its drawings or all: the kind, where it is and how many bytes.
pub fn sent(z: &Zed, index: usize, visual: Option<&str>) -> Vec<(u32, usize, usize)> {
    let data = &z.nodes[index].data;
    let mut out = Vec::new();
    for c in chains_of(z, index) {
        if visual.is_some_and(|v| !v.eq_ignore_ascii_case(&c.key)) {
            continue;
        }
        let count = u32(data, c.offset).unwrap_or_default() as usize & 0xFFFF;
        let tags = data.get(c.offset + 16..).unwrap_or_default();
        for t in tags.as_chunks::<16>().0.iter().take(count) {
            let (lo, at) = (u32(t, 0).unwrap_or_default(), u32(t, 4).unwrap_or_default());
            if (at as usize) < data.len() {
                out.push((lo >> 16 & 0xFF, at as usize, (lo as usize & 0xFFFF) * 16));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether the ALPHA register among a material's reads the picture behind.
fn blends(registers: &[u8]) -> Option<bool> {
    registers
        .as_chunks::<16>()
        .0
        .iter()
        .find(|r| u32(*r, 8) == Ok(0x42) && u32(*r, 12) == Ok(0))
        .and_then(|r| u32(r, 0).ok())
        .map(alpha_blends)
}

/// The GS blends (A - B) * C + D: whether A, B or D is the picture behind.
pub fn alpha_blends(alpha: u32) -> bool {
    let (a, b, d) = (alpha & 3, alpha >> 2 & 3, alpha >> 6 & 3);
    b == 1 || d == 1 || a == 1
}

/// A batch's geometry, moved by `matrix`.
pub fn read_batch(data: &[u8], b: &Batch, unit: Unit, matrix: &Matrix) -> Res<Chunk> {
    let at = b.offset;
    let (count, triangles) = counts(data, at).ok_or("The model's geometry is damaged.")?;
    let scale = f32(data, at + 0x44)?;
    let scale = if scale.is_finite() && scale != 0. {
        scale
    } else {
        1.
    };
    let divisor = match unit {
        Unit::Sixteenth => 16.,
        Unit::Normalised => 32768.,
    };
    let origin = [0x38, 0x3C, 0x40].map(|k| {
        f32(data, at + k)
            .ok()
            .filter(|v| v.is_finite() && v.abs() < 1e6)
            .unwrap_or(0.)
    });
    let mut out = Chunk {
        offset: at,
        matrix: *matrix,
        unit,
        ..Chunk::default()
    };
    let start = at + HEADER;
    for v in data[start..start + count * VERTEX]
        .as_chunks::<VERTEX>()
        .0
        .iter()
    {
        let i = |k: usize| i16::from_le_bytes([v[k * 2], v[k * 2 + 1]]) as f32;
        let p = [0, 1, 2].map(|k| i(k) * scale / divisor + origin[k]);
        out.positions.push(apply(matrix, p));
        let n = [i(3), i(6), i(7)].map(|n| n / 32767.);
        out.normals.push(apply_direction(matrix, n));
        out.uvs.push([i(4) / 4096., i(5) / 4096.]);
    }
    let start = start + count * VERTEX + 8;
    for t in data[start..start + triangles * 4].as_chunks::<4>().0.iter() {
        let t = [t[0], t[1], t[2]].map(|v| v as u16 / 3);
        if t.iter().all(|v| (*v as usize) < count) {
            out.triangles.push(t);
        }
    }
    out.colors = b
        .colors
        .filter(|(_, len)| *len >= count * 4)
        .map(|(at, _)| {
            data[at..at + count * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| [c[0], c[1], c[2], c[3]])
                .collect()
        });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, matrix::IDENTITY};

    #[test]
    fn reads_what_a_chain_draws() {
        let z = Zed::parse(&fixture::models()).unwrap();
        let data = &z.nodes[0].data;
        let chains = parse_chains(data, &chains_of(&z, 0));
        assert_eq!((chains.len(), chains[0].key.as_str()), (1, "N0_0"));
        let s = &chains[0].sections[0];
        assert_eq!((s.texture.as_deref(), s.blend), (Some("wood.tif"), None));
        let c = read_batch(data, &s.batches[0], Unit::Sixteenth, &IDENTITY).unwrap();
        assert_eq!((c.positions.len(), c.triangles.len()), (24, 12));
        assert_eq!(c.positions[0], [-1., 0., -1.]);
        assert_eq!(c.colors.unwrap()[0], [0x80; 4]);
    }

    #[test]
    fn damaged_chains_are_left_out() {
        let z = Zed::parse(&fixture::models()).unwrap();
        let (data, at) = (&z.nodes[0].data, chains_of(&z, 0));
        for len in 0..data.len() {
            for c in parse_chains(&data[..len], &at) {
                for b in c.sections.iter().flat_map(|s| &s.batches) {
                    let _ = read_batch(&data[..len], b, Unit::Sixteenth, &IDENTITY);
                }
            }
        }
    }
}
