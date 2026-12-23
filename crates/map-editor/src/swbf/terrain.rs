//! Battlefront's ground (`tern`): a square grid of heights, stored in blocks of 16 by 16, and light for each of its
//! corners. It is drawn in patches, of which some are left out and some have triangles of their own, where a cave or a
//! hangar goes in.

use crate::{
    Res,
    matrix::Vec3,
    mesh::unit,
    scene::{cross, sub},
    zipper::model::Chunk,
};

use super::{
    model::triangles,
    ucfb::{Piece, unpack},
};

/// How many squares of the grid a chunk has across.
const BLOCK: usize = 32;

struct Own {
    patch: usize,
    positions: Vec<Vec3>,
    colors: Option<Vec<[u8; 4]>>,
    triangles: Vec<[u16; 3]>,
}

pub struct Terrain {
    size: usize,
    /// How far a corner of the grid is from the next.
    unit: f32,
    heights: Vec<f32>,
    light: Option<Vec<[u8; 4]>>,
    texture: Option<String>,
    /// Times the texture repeats in each unit of the world.
    repeats: f32,
    /// How many squares a patch has across.
    edge: usize,
    drawn: Vec<bool>,
    own: Vec<Own>,
}

pub fn has_heights(tern: &Piece) -> bool {
    let info = tern.child("INFO").is_some_and(|i| i.body.len() >= 20);
    info && ["HGT8", "HEXP"].iter().all(|t| tern.child(t).is_some())
}

/// 5 bits a colour; 16 of 31 is full.
fn lit(v: u16) -> [u8; 4] {
    let part = |by: u16| ((v >> by & 31) << 3) as u8;
    [part(0), part(5), part(10), 0x80]
}

fn words(d: &[u8]) -> impl Iterator<Item = u16> + '_ {
    d.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b))
}

impl Terrain {
    pub fn parse(tern: &Piece) -> Res<Self> {
        let damaged = || "The ground is damaged.".to_owned();
        let info = tern.child("INFO").filter(|i| i.body.len() >= 20);
        let info = info.ok_or_else(damaged)?;
        let (unit, by) = (info.f32(0), info.f32(4));
        let (n, edge) = (info.u16(16) as usize, info.u16(18) as usize);
        if n == 0 || n % 16 != 0 || n > 1024 {
            return Err(damaged());
        }
        let edge = if edge == 0 || n % edge != 0 { 8 } else { edge };
        let steps = unpack(tern.child("HGT8").ok_or_else(damaged)?.body, 1, n * n);
        let blocks = tern.child("HEXP").ok_or_else(damaged)?;
        let across = n / 16;
        if blocks.body.len() < across * across * 8 {
            return Err(damaged());
        }
        let height = |i: usize| {
            let (x, z) = (i % n, i / n);
            let block = x / 16 + z / 16 * across;
            let step = steps[x % 16 + z % 16 * 16 + block * 256] as i32;
            let shift = blocks.body[block * 8] & 31;
            (step.wrapping_shl(shift as u32) + blocks.i16(block * 8 + 2) as i32) as f32 * by
        };
        let mut out = Self {
            size: n,
            unit,
            heights: (0..n * n).map(height).collect(),
            light: None,
            texture: tern
                .child("LTEX")
                .and_then(|t| t.texts().find(|t| !t.is_empty())),
            repeats: 1. / (n as f32 * unit),
            edge,
            drawn: Vec::new(),
            own: Vec::new(),
        };
        let each = tern.child("SCAL").map_or(0., |s| s.f32(0));
        if each > 0. && each.is_finite() {
            out.repeats = (unit / each * 2048. + 0.5).floor() / 2048. / unit;
        }
        let patches = tern.child("PCHS");
        for p in patches.iter().flat_map(|p| p.all("PTCH")) {
            let info = p.child("INFO").filter(|i| i.body.len() >= 8);
            let drawn = info.is_some_and(|i| i.u16(0) != 0);
            if let Some(info) = info.filter(|i| i.body.len() >= 14 && i.u32(10) != 0)
                && let Some(own) = out.replaced(&p, &info, by)
            {
                if drawn {
                    out.own.push(own);
                }
                out.drawn.push(false);
            } else {
                out.drawn.push(drawn);
            }
        }
        out.light = patches
            .and_then(|p| p.child("COLR"))
            .map(|c| out.baked(c.body));
        if out.light.is_none()
            && let Some(l) = tern.child("LUMI").filter(|l| l.body.len() >= n * n)
        {
            // Grey, a column after the other.
            let grey = |i: usize| l.body[i / n + i % n * n] >> 1;
            let all = (0..n * n).map(grey).map(|v| [v, v, v, 0x80]);
            out.light = Some(all.collect());
        }
        Ok(out)
    }

    /// The light of the grid's corners from that of each patch's, which has those at its edges too.
    fn baked(&self, packed: &[u8]) -> Vec<[u8; 4]> {
        let (n, side, row) = (self.size, self.size / self.edge, self.edge + 1);
        let d = unpack(packed, 2, side * side * row * row * 2);
        let mut out = vec![[0x80; 4]; n * n];
        for (i, v) in words(&d).enumerate() {
            let (patch, at) = (i / (row * row), i % (row * row));
            let x = patch % side * self.edge + at % row;
            let z = patch / side * self.edge + at / row;
            if x < n && z < n {
                out[z * n + x] = lit(v);
            }
        }
        out
    }

    /// The triangles a patch has in place of the grid's.
    fn replaced(&self, p: &Piece, info: &Piece, by: f32) -> Option<Own> {
        let patch = self.drawn.len();
        let (places, strips) = (p.child("POSI")?, p.child("STRP")?);
        let count = places.body.len() / 6;
        let side = self.size / self.edge;
        let corner = [patch % side, patch / side].map(|k| k * self.edge);
        let (x, z) = (self.x(corner[0]), self.z(corner[1]));
        let span = self.edge as f32 * self.unit / 65535.;
        let (low, shift) = (info.i16(4) as f32, info.u16(8));
        let step = 65536u32.checked_shr(shift as u32).unwrap_or(0) as f32 / 65536.;
        let at = |v: usize| {
            let of = |k: usize| places.u16(v * 6 + k * 2) as f32;
            [
                x + of(0) * span,
                (low + of(1) * step) * by,
                z + of(2) * span,
            ]
        };
        let triangles = triangles(&strips, count.min(u16::MAX as usize));
        let colors = p.child("COLR").map(|c| {
            let d = unpack(c.body, 2, count * 2);
            words(&d).map(lit).collect()
        });
        (!triangles.is_empty()).then(|| Own {
            patch,
            positions: (0..count).map(at).collect(),
            colors,
            triangles,
        })
    }

    fn x(&self, x: usize) -> f32 {
        (x as f32 - self.size as f32 / 2.) * self.unit
    }

    fn z(&self, z: usize) -> f32 {
        (z as f32 - (self.size as f32 / 2. - 1.)) * self.unit
    }

    /// Half of how wide it is.
    pub fn reach(&self) -> f32 {
        self.size as f32 * self.unit / 2.
    }

    fn is_drawn(&self, x: usize, z: usize) -> bool {
        let patch = z / self.edge * (self.size / self.edge) + x / self.edge;
        self.drawn
            .get(patch)
            .copied()
            .unwrap_or(self.drawn.is_empty())
    }

    fn height(&self, x: isize, z: isize) -> f32 {
        let [x, z] = [x, z].map(|v| v.clamp(0, self.size as isize - 1) as usize);
        self.heights[z * self.size + x]
    }

    pub fn chunks(&self) -> Vec<Chunk> {
        let last = self.size - 1;
        let starts = || (0..last).step_by(BLOCK);
        let grid = starts().flat_map(|z| starts().map(move |x| (x, z)));
        let grid = grid.filter_map(|(x, z)| self.block(x, z));
        grid.chain(self.own.iter().map(|o| self.patch(o))).collect()
    }

    fn block(&self, left: usize, top: usize) -> Option<Chunk> {
        let last = self.size - 1;
        let (w, d) = (BLOCK.min(last - left), BLOCK.min(last - top));
        let row = w + 1;
        let mut out = Chunk {
            visual: format!("terrain{}_{}", left / BLOCK, top / BLOCK),
            texture: self.texture.clone(),
            ..Chunk::default()
        };
        for (z, x) in (0..d).flat_map(|z| (0..w).map(move |x| (z, x))) {
            if !self.is_drawn(left + x, top + z) {
                continue;
            }
            let a = z * row + x;
            let [a, b, c, e] = [a, a + 1, a + row, a + row + 1].map(|v| v as u16);
            // How a square is cut goes the other way in every second row.
            out.triangles.extend(if (top + z).is_multiple_of(2) {
                [[a, c, e], [a, e, b]]
            } else {
                [[a, c, b], [b, c, e]]
            });
        }
        if out.triangles.is_empty() {
            return None;
        }
        let mut colors = Vec::new();
        for (z, x) in (0..=d).flat_map(|z| (0..=w).map(move |x| (top + z, left + x))) {
            let (i, k) = (x as isize, z as isize);
            let slope = |a: f32, b: f32| (a - b) / (2. * self.unit);
            out.positions
                .push([self.x(x), self.height(i, k), self.z(z)]);
            out.normals.push(unit([
                slope(self.height(i - 1, k), self.height(i + 1, k)),
                1.,
                slope(self.height(i, k - 1), self.height(i, k + 1)),
            ]));
            let uv = [x, z].map(|v| v as f32 * self.unit * self.repeats);
            out.uvs.push(uv);
            colors.extend(self.light.as_ref().map(|l| l[z * self.size + x]));
        }
        out.colors = self.light.is_some().then_some(colors);
        Some(out)
    }

    fn patch(&self, o: &Own) -> Chunk {
        let (x, z) = (self.x(0), self.z(0));
        let mut normals = vec![[0f32; 3]; o.positions.len()];
        for t in &o.triangles {
            let [a, b, c] = t.map(|v| o.positions[v as usize]);
            let way = cross(sub(b, a), sub(c, a));
            for v in t {
                let n = &mut normals[*v as usize];
                (0..3).for_each(|k| n[k] += way[k]);
            }
        }
        let uv = |p: &Vec3| [(p[0] - x) * self.repeats, (p[2] - z) * self.repeats];
        Chunk {
            visual: format!("patch{}", o.patch),
            texture: self.texture.clone(),
            uvs: o.positions.iter().map(uv).collect(),
            normals: normals.into_iter().map(unit).collect(),
            positions: o.positions.clone(),
            colors: o.colors.clone(),
            triangles: o.triangles.clone(),
            ..Chunk::default()
        }
    }
}
