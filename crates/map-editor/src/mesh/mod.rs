//! Triangles in a model's space, before they are divided into a model's batches: what is made from shapes, read from
//! a file, softened or made simpler.

pub mod decimate;
pub mod obj;
pub mod refine;
pub mod shapes;
pub mod tiling;

use std::collections::HashMap;

use crate::{
    matrix::Vec3,
    scene::{cross, length, sub},
};

/// The colour of a vertex that leaves its texture as it is.
pub const GREY: [u8; 4] = [128; 4];

#[derive(Clone, Default, Debug)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[u8; 4]>,
    pub triangles: Vec<[u32; 3]>,
}

impl Mesh {
    pub fn vertex(&mut self, p: Vec3, n: Vec3, uv: [f32; 2], color: [u8; 4]) -> u32 {
        self.positions.push(p);
        self.normals.push(n);
        self.uvs.push(uv);
        self.colors.push(color);
        self.positions.len() as u32 - 1
    }

    /// Adds another's vertex as it is.
    pub fn take(&mut self, from: &Mesh, i: usize) -> u32 {
        self.vertex(
            from.positions[i],
            from.normals[i],
            from.uvs[i],
            from.colors[i],
        )
    }

    /// Gives every vertex what it lacks, so that all have a normal, a texture place and a colour.
    pub fn fill(&mut self) {
        self.uvs.resize(self.positions.len(), [0.; 2]);
        self.colors.resize(self.positions.len(), GREY);
        self.fill_normals();
    }

    /// Gives every vertex without a normal the mean of its faces'.
    pub fn fill_normals(&mut self) {
        let mut sums = vec![[0f32; 3]; self.positions.len()];
        for t in &self.triangles {
            let n = self.face(*t);
            for i in t {
                sums[*i as usize] = add(sums[*i as usize], n);
            }
        }
        self.normals.resize(self.positions.len(), [0.; 3]);
        for (n, sum) in self.normals.iter_mut().zip(sums) {
            if *n == [0.; 3] {
                *n = unit(sum);
            }
        }
    }

    /// A face's normal, as long as twice its area.
    pub fn face(&self, t: [u32; 3]) -> Vec3 {
        let [a, b, c] = t.map(|i| self.positions[i as usize]);
        cross(sub(b, a), sub(c, a))
    }

    pub fn append(&mut self, other: &Mesh) {
        let base = self.positions.len() as u32;
        self.positions.extend(&other.positions);
        self.normals.extend(&other.normals);
        self.uvs.extend(&other.uvs);
        self.colors.extend(&other.colors);
        let moved = other.triangles.iter().map(|t| t.map(|v| v + base));
        self.triangles.extend(moved);
    }
}

pub fn unit(v: Vec3) -> Vec3 {
    let l = length(v);
    if l > 1e-12 {
        v.map(|v| v / l)
    } else {
        [0., 1., 0.]
    }
}

pub fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn times(a: Vec3, k: f32) -> Vec3 {
    a.map(|v| v * k)
}

/// A number for each place, the same for vertices in the same place, and how many places there are.
pub fn weld(positions: &[Vec3]) -> (Vec<usize>, usize) {
    let mut seen: HashMap<[i32; 3], usize> = HashMap::new();
    let ids = positions
        .iter()
        .map(|p| {
            let next = seen.len();
            let key = p.map(|v| (v * 1e4).round_ties_even() as i32);
            *seen.entry(key).or_insert(next)
        })
        .collect();
    (ids, seen.len())
}

pub fn mix_color(a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    std::array::from_fn(|k| (a[k] as u16 + b[k] as u16).div_ceil(2) as u8)
}
