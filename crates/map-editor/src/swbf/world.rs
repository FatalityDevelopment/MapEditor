//! What a Battlefront map places (`wrld`): things of a class (`inst`) and regions (`regn`), each with a turn, a place
//! and values by the FNV-1a hashes of their names. What a class draws is in `entc`, by way of the class it is made
//! from, and `gmod`, which has the model for each distance. And the map's paths (`PATH`).

use crate::matrix::{IDENTITY, Matrix, Vec3};

use super::ucfb::Piece;

#[derive(Clone, Debug)]
pub struct Record {
    /// A thing's class, or a region's shape.
    pub class: String,
    pub name: String,
    pub matrix: Matrix,
    pub size: Vec3,
    values: Vec<(u32, String)>,
    /// Where its turn and place are in the file, 12 numbers.
    pub at: usize,
}

pub struct World {
    pub name: String,
    pub terrain: Option<String>,
    pub things: Vec<Record>,
    pub regions: Vec<Record>,
}

fn hash(name: &str) -> u32 {
    let name = name.to_lowercase();
    let step = |h: u32, b: u8| (h ^ b as u32).wrapping_mul(16_777_619);
    name.bytes().fold(2_166_136_261, step)
}

fn values(of: &Piece) -> Vec<(u32, String)> {
    let all = of.all("PROP").filter(|p| p.body.len() > 4);
    all.map(|p| (p.u32(0), p.text(4))).collect()
}

impl Record {
    fn parse(p: &Piece) -> Option<Self> {
        let info = p.child("INFO")?;
        let place = info.child("XFRM").filter(|x| x.body.len() >= 48)?;
        let size = info.child("SIZE").filter(|s| s.body.len() >= 12);
        Some(Self {
            class: info.text_of("TYPE").unwrap_or_default(),
            name: info.text_of("NAME").unwrap_or_default(),
            matrix: matrix(place.body),
            size: size.map_or([1.; 3], |s| [s.f32(0), s.f32(4), s.f32(8)]),
            values: values(p),
            at: place.start(),
        })
    }

    /// A value by its name.
    pub fn value(&self, name: &str) -> Option<&str> {
        let hash = hash(name);
        let mut all = self.values.iter();
        let found = all.find(|v| v.0 == hash);
        found.map(|v| v.1.as_str()).filter(|v| !v.is_empty())
    }
}

/// From three rows of a turn and a place.
pub fn matrix(d: &[u8]) -> Matrix {
    let mut out = IDENTITY;
    for (i, b) in d.as_chunks::<4>().0.iter().take(12).enumerate() {
        out[i / 3 * 4 + i % 3] = f32::from_le_bytes(*b);
    }
    out
}

pub fn to_bytes(m: &Matrix) -> Vec<u8> {
    let numbers = (0..12).map(|i| m[i / 3 * 4 + i % 3]);
    numbers.flat_map(f32::to_le_bytes).collect()
}

impl World {
    pub fn parse(p: &Piece) -> Self {
        let all = |tag| p.all(tag).filter_map(|r| Record::parse(&r)).collect();
        Self {
            name: p.text_of("NAME").unwrap_or_default(),
            terrain: p.text_of("TNAM"),
            things: all("inst"),
            regions: all("regn"),
        }
    }
}

#[derive(Clone)]
pub struct Class {
    pub name: String,
    /// The class it is made from.
    pub base: Option<String>,
    pub geometry: Option<String>,
}

impl Class {
    pub fn parse(p: &Piece) -> Self {
        let geometry = hash("GeometryName");
        let mut all = values(p).into_iter();
        Self {
            name: p.text_of("TYPE").unwrap_or_default(),
            base: p.text_of("BASE"),
            geometry: all
                .find(|v| v.0 == geometry && !v.1.is_empty())
                .map(|v| v.1),
        }
    }
}

/// A `gmod`'s name and the model it has for up close.
pub fn geometry(p: &Piece) -> Option<(String, String)> {
    let mut all = ["LOD0", "LOD1", "LOD2", "LOWD"].into_iter();
    Some((p.text_of("NAME")?, all.find_map(|t| p.text_of(t))?))
}

pub struct Path {
    pub name: String,
    /// It goes round what of the map can be played on.
    pub is_edge: bool,
    pub points: Vec<Vec3>,
}

pub fn paths(p: &Piece) -> Vec<Path> {
    let of = |p: Piece| {
        let info = p.child("INFO").filter(|i| i.body.len() >= 4)?;
        let points = p.child("PNTS")?;
        let count = (info.u16(0) as usize).min(points.body.len() / 28);
        let at = |i: usize| [0, 4, 8].map(|k| points.f32(i * 28 + k));
        Some(Path {
            name: p.text_of("NAME").unwrap_or_default(),
            is_edge: info.u16(2) == 2,
            points: (0..count).map(at).collect(),
        })
    };
    p.all("path").filter_map(of).collect()
}
