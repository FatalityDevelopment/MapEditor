//! Textures that repeat over new geometry. The game stores a texture place in 1/4096ths of a repeat in 16 bits, so it
//! reaches 8 repeats either way: here every triangle has corners of its own, those that span too many repeats are
//! divided, and each is moved by whole repeats to start near 0, which draws the same.

use crate::{Res, scene::cross, scene::sub};

use super::{Mesh, add, mix_color, times, unit};

/// The most repeats a triangle may span.
const SPAN: f32 = 6.5;

/// Lays the texture on the mesh from the side each triangle faces most, one repeat every `units`.
pub fn project(m: &Mesh, units: f32, offset: [f32; 2]) -> Res<Mesh> {
    if units.is_nan() || units <= 0. || units.is_infinite() {
        return Err("\"uvTile\" is how far one repeat of the texture goes, more than 0.".into());
    }
    let mut m = unshare(m);
    for t in &m.triangles {
        let [a, b, c] = t.map(|i| m.positions[i as usize]);
        let [x, y, z] = cross(sub(b, a), sub(c, a)).map(f32::abs);
        for i in t.map(|i| i as usize) {
            let p = m.positions[i];
            let uv = if y >= x && y >= z {
                [p[0], -p[2]]
            } else if x >= z {
                [p[2], p[1]]
            } else {
                [p[0], p[1]]
            };
            m.uvs[i] = [0, 1].map(|k| uv[k] / units + offset[k]);
        }
    }
    fit(&m)
}

/// The mesh's own texture places, times `by`.
pub fn scale(m: &Mesh, by: [f32; 2]) -> Res<Mesh> {
    if by.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return Err("\"uvScale\" is one or two numbers of repeats, more than 0.".into());
    }
    let mut m = unshare(m);
    for uv in &mut m.uvs {
        *uv = [uv[0] * by[0], uv[1] * by[1]];
    }
    fit(&m)
}

fn unshare(m: &Mesh) -> Mesh {
    let (mut all, mut out) = (m.clone(), Mesh::default());
    all.fill();
    for t in &m.triangles {
        let corners = t.map(|i| out.take(&all, i as usize));
        out.triangles.push(corners);
    }
    out
}

fn fit(m: &Mesh) -> Res<Mesh> {
    let mut out = Mesh::default();
    let mut work = m.clone();
    while let Some(t) = work.triangles.pop() {
        if work.positions.len() > 1_000_000 {
            return Err("That is too many repeats: make \"uvTile\" larger.".into());
        }
        let c = t.map(|i| i as usize);
        let uvs = c.map(|i| work.uvs[i]);
        let end =
            |k: usize, f: fn(f32, f32) -> f32| uvs[1..].iter().fold(uvs[0][k], |v, u| f(v, u[k]));
        if [0, 1]
            .iter()
            .any(|k| end(*k, f32::max) - end(*k, f32::min) > SPAN)
        {
            let long = |e: &usize| {
                let (a, b) = (uvs[*e], uvs[(e + 1) % 3]);
                (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
            };
            let e = (0..3)
                .max_by(|a, b| long(a).total_cmp(&long(b)))
                .expect("a triangle has edges");
            let (a, b) = (c[e], c[(e + 1) % 3]);
            let middle = work.vertex(
                times(add(work.positions[a], work.positions[b]), 0.5),
                unit(add(work.normals[a], work.normals[b])),
                [0, 1].map(|k| (work.uvs[a][k] + work.uvs[b][k]) / 2.),
                mix_color(work.colors[a], work.colors[b]),
            );
            let last = t[(e + 2) % 3];
            work.triangles
                .extend([[t[e], middle, last], [middle, t[(e + 1) % 3], last]]);
            continue;
        }
        let start = [0, 1].map(|k| end(k, f32::min).floor());
        let corners = c.map(|i| {
            let v = out.take(&work, i);
            let uv = &mut out.uvs[v as usize];
            *uv = [uv[0] - start[0], uv[1] - start[1]];
            v
        });
        out.triangles.push(corners);
    }
    Ok(out)
}
