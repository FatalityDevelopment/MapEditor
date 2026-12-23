//! Makes a mesh softer: Loop subdivision that keeps creases, and wrinkles along the normals.
//!
//! Vertices in the same place are one for this, so that where a texture or a normal changes nothing tears. An edge is
//! a crease where its faces meet at more than an angle, or where there are not two of them; creases stay sharp, and
//! the corners they meet in stay where they are.

use std::collections::HashMap;

use crate::{
    matrix::Vec3,
    scene::{dot, length},
};

use super::{Mesh, add, mix_color, times, unit, weld};

#[derive(Clone, Copy)]
pub struct Noise {
    pub amount: f32,
    /// The size of a wrinkle.
    pub scale: f32,
    pub seed: i32,
}

/// Each time makes four triangles of one. `strength` below 1 goes only a part of the way to the smooth surface.
pub fn refine(mut m: Mesh, times: usize, crease: f32, noise: Option<Noise>, strength: f32) -> Mesh {
    let limit = crease.to_radians().cos();
    m.fill();
    for _ in 0..times {
        m = subdivide(&m, limit, strength);
    }
    if let Some(n) = noise.filter(|n| n.amount != 0.) {
        wrinkle(&mut m, n, limit);
    }
    renormal(&mut m, limit);
    m
}

fn edge(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

fn subdivide(m: &Mesh, limit: f32, strength: f32) -> Mesh {
    let (ids, count) = weld(&m.positions);
    let mut places = vec![[0.; 3]; count];
    for (i, p) in ids.iter().zip(&m.positions) {
        places[*i] = *p;
    }
    // For every edge, what is across it in each of its faces.
    let mut faces: HashMap<(usize, usize), Vec<(usize, Vec3)>> = HashMap::new();
    for t in &m.triangles {
        let n = unit(m.face(*t));
        let [a, b, c] = t.map(|i| ids[i as usize]);
        for (x, y, across) in [(a, b, c), (b, c, a), (c, a, b)] {
            faces.entry(edge(x, y)).or_default().push((across, n));
        }
    }
    let sharp = |f: &[(usize, Vec3)]| f.len() != 2 || dot(f[0].1, f[1].1) < limit;
    let mut near = vec![Vec::new(); count];
    let mut creases = vec![Vec::new(); count];
    for ((a, b), f) in &faces {
        near[*a].push(*b);
        near[*b].push(*a);
        if sharp(f) {
            creases[*a].push(*b);
            creases[*b].push(*a);
        }
    }
    let blend = |from: Vec3, to: Vec3| add(times(from, 1. - strength), times(to, strength));
    let sum = |of: &[usize]| of.iter().fold([0.; 3], |s, i| add(s, places[*i]));
    let moved: Vec<Vec3> = (0..count)
        .map(|v| {
            let p = places[v];
            let to = match creases[v].len() {
                2 => add(times(p, 0.75), times(sum(&creases[v]), 0.125)),
                0 if !near[v].is_empty() => {
                    let n = near[v].len() as f32;
                    let beta = if n == 3. { 3. / 16. } else { 3. / (8. * n) };
                    add(times(p, 1. - n * beta), times(sum(&near[v]), beta))
                }
                _ => p,
            };
            blend(p, to)
        })
        .collect();
    let mut out = m.clone();
    out.triangles.clear();
    for (p, i) in out.positions.iter_mut().zip(&ids) {
        *p = moved[*i];
    }
    let mut middles: HashMap<(usize, usize), u32> = HashMap::new();
    for t in &m.triangles {
        let [a, b, c] = t.map(|v| v as usize);
        let [ab, bc, ca] = [(a, b), (b, c), (c, a)].map(|(a, b)| {
            *middles.entry(edge(a, b)).or_insert_with(|| {
                let (pa, pb) = (places[ids[a]], places[ids[b]]);
                let middle = times(add(pa, pb), 0.5);
                let f = &faces[&edge(ids[a], ids[b])];
                let to = if sharp(f) {
                    middle
                } else {
                    let across = add(places[f[0].0], places[f[1].0]);
                    add(times(add(pa, pb), 0.375), times(across, 0.125))
                };
                out.vertex(
                    blend(middle, to),
                    unit(add(m.normals[a], m.normals[b])),
                    [0, 1].map(|k| (m.uvs[a][k] + m.uvs[b][k]) / 2.),
                    mix_color(m.colors[a], m.colors[b]),
                )
            })
        });
        let [a, b, c] = *t;
        out.triangles
            .extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
    }
    out
}

fn wrinkle(m: &mut Mesh, n: Noise, limit: f32) {
    renormal(m, limit);
    let (ids, count) = weld(&m.positions);
    let mut ways = vec![[0.; 3]; count];
    for (i, normal) in ids.iter().zip(&m.normals) {
        ways[*i] = add(ways[*i], *normal);
    }
    let s = n.scale.max(1e-3);
    for (p, i) in m.positions.iter_mut().zip(&ids) {
        let coarse = value(p.map(|v| v / s), n.seed);
        let fine = value(p.map(|v| v * 2.3 / s), n.seed.wrapping_add(7919));
        let high = n.amount * (0.7 * coarse + 0.3 * fine);
        *p = add(*p, times(unit(ways[*i]), high));
    }
}

/// Smooth noise from -1 to 1.
fn value(p: Vec3, seed: i32) -> f32 {
    let base = p.map(f32::floor);
    let [x, y, z] = [0, 1, 2].map(|k| {
        let t = p[k] - base[k];
        t * t * (3. - 2. * t)
    });
    let base = base.map(|v| v as i32);
    let at = |i: i32, j: i32, k: i32| {
        hash(
            [
                base[0].wrapping_add(i),
                base[1].wrapping_add(j),
                base[2].wrapping_add(k),
            ],
            seed,
        )
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let flat = |k| {
        mix(
            mix(at(0, 0, k), at(1, 0, k), x),
            mix(at(0, 1, k), at(1, 1, k), x),
            y,
        )
    };
    mix(flat(0), flat(1), z)
}

/// A number from -1 to 1 for a corner of the noise's lattice.
pub fn hash(p: [i32; 3], seed: i32) -> f32 {
    let mul = |v: i32, by: u32| (v as u32).wrapping_mul(by);
    let mut h = mul(p[0], 73_856_093)
        ^ mul(p[1], 19_349_663)
        ^ mul(p[2], 83_492_791)
        ^ mul(seed, 2_654_435_761);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 0x7F_FFFF as f32 - 1.
}

/// Every vertex's normal again, from the faces round its place that are not across a crease from its own.
pub fn renormal(m: &mut Mesh, limit: f32) {
    let (ids, count) = weld(&m.positions);
    let mut own: Vec<Option<Vec3>> = vec![None; m.positions.len()];
    let mut round = vec![Vec::new(); count];
    for t in &m.triangles {
        let n = m.face(*t);
        for i in t.map(|i| i as usize) {
            own[i] = Some(own[i].map_or(n, |o| add(o, n)));
            round[ids[i]].push(n);
        }
    }
    m.normals.resize(m.positions.len(), [0., 1., 0.]);
    for (i, own) in own.into_iter().enumerate() {
        let Some(own) = own.map(unit) else { continue };
        let sum = round[ids[i]]
            .iter()
            .filter(|n| dot(unit(**n), own) >= limit)
            .fold([0.; 3], |s, n| add(s, *n));
        m.normals[i] = if length(sum) > 1e-12 { unit(sum) } else { own };
    }
}
