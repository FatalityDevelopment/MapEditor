//! Wavefront OBJ files, read and written, and the two simplest meshes.

use std::{collections::HashMap, fmt::Write as _};

use crate::{Res, matrix::Vec3};

use super::{GREY, Mesh, add, times};

/// Triangles from the text of an OBJ, and where in them each line that is not geometry was (its groups, materials
/// and files). `up` false is for a file whose Y goes down.
pub fn parse(text: &str, up: bool, scale: f32, offset: Vec3) -> Res<(Mesh, Vec<(usize, String)>)> {
    let sign = if up { 1. } else { -1. };
    let (mut places, mut uvs, mut normals) = (Vec::<Vec3>::new(), Vec::new(), Vec::<Vec3>::new());
    let (mut out, mut other) = (Mesh::default(), Vec::new());
    let mut seen: HashMap<[Option<usize>; 3], u32> = HashMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        let bad = || format!("Line {} of the OBJ makes no sense: {line}", n + 1);
        let mut words = line.split_whitespace();
        let Some(kind) = words.next() else { continue };
        let numbers = |words: std::str::SplitWhitespace, least: usize| -> Res<Vec<f32>> {
            let all: Result<Vec<f32>, _> = words.map(str::parse).collect();
            all.ok()
                .filter(|a| a.len() >= least && a.iter().all(|v| v.is_finite()))
                .ok_or_else(bad)
        };
        match kind {
            "v" => {
                let v = numbers(words, 3)?;
                places.push([v[0], v[1], v[2]]);
            }
            "vn" => {
                let v = numbers(words, 3)?;
                normals.push([v[0], v[1], v[2]]);
            }
            "vt" => {
                let v = numbers(words, 1)?;
                uvs.push([v[0], v.get(1).copied().unwrap_or(0.)]);
            }
            "f" => {
                let mut corners = Vec::new();
                for word in words {
                    let mut parts = word.split('/');
                    let mut at = |count: usize| -> Res<Option<usize>> {
                        let Some(part) = parts.next().filter(|p| !p.is_empty()) else {
                            return Ok(None);
                        };
                        let i: i64 = part.parse().map_err(|_| bad())?;
                        let i = if i < 0 { count as i64 + i } else { i - 1 };
                        usize::try_from(i)
                            .ok()
                            .filter(|i| *i < count)
                            .map(Some)
                            .ok_or_else(bad)
                    };
                    let key = [at(places.len())?, at(uvs.len())?, at(normals.len())?];
                    let p = places[key[0].ok_or_else(bad)?];
                    let v = *seen.entry(key).or_insert_with(|| {
                        let p = add(times([p[0], p[1] * sign, p[2]], scale), offset);
                        let n = key[2].map_or([0.; 3], |i| normals[i]);
                        let uv = key[1].map_or([0.; 2], |i| uvs[i]);
                        out.vertex(p, [n[0], n[1] * sign, n[2]], uv, GREY)
                    });
                    corners.push(v);
                }
                if corners.len() < 3 {
                    return Err(bad());
                }
                for i in 1..corners.len() - 1 {
                    let [a, b, c] = [corners[0], corners[i], corners[i + 1]];
                    // Turned over, the faces would look inwards.
                    out.triangles.push(if up { [a, b, c] } else { [a, c, b] });
                }
            }
            _ => other.push((out.triangles.len(), line.to_owned())),
        }
    }
    if out.triangles.is_empty() {
        return Err("The OBJ has no faces.".into());
    }
    out.fill_normals();
    Ok((out, other))
}

/// The text of an OBJ with each part under its lines, which name its group and material.
pub fn write(library: Option<&str>, parts: &[(Vec<String>, Mesh)]) -> String {
    let mut out = String::new();
    if let Some(l) = library {
        let _ = writeln!(out, "mtllib {l}");
    }
    let mut base = 1;
    for (lines, m) in parts {
        for p in &m.positions {
            let _ = writeln!(out, "v {} {} {}", p[0], p[1], p[2]);
        }
        for uv in &m.uvs {
            let _ = writeln!(out, "vt {} {}", uv[0], uv[1]);
        }
        for n in &m.normals {
            let _ = writeln!(out, "vn {} {} {}", n[0], n[1], n[2]);
        }
        for l in lines {
            let _ = writeln!(out, "{l}");
        }
        for t in &m.triangles {
            let [a, b, c] = t.map(|v| v + base);
            let _ = writeln!(out, "f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}");
        }
        base += m.positions.len() as u32;
    }
    out
}

/// A floor or a cube, `size` across.
pub fn primitive(kind: &str, size: f32, center: Vec3) -> Res<Mesh> {
    // The way a side faces, and its right and up.
    type Side = [Vec3; 3];
    let cube: [Side; 6] = [
        [[0., 0., 1.], [1., 0., 0.], [0., 1., 0.]],
        [[0., 0., -1.], [-1., 0., 0.], [0., 1., 0.]],
        [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]],
        [[-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]],
        [[0., -1., 0.], [1., 0., 0.], [0., 0., 1.]],
        [[0., 1., 0.], [1., 0., 0.], [0., 0., -1.]],
    ];
    let (sides, out) = match kind {
        "plane" => (&cube[5..], 0.),
        "cube" => (&cube[..], size / 2.),
        _ => return Err(format!("There is no \"{kind}\": it is a plane or a cube.")),
    };
    let mut m = Mesh::default();
    for [n, right, up] in sides {
        let v = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|uv: [f32; 2]| {
            let across = add(times(*right, uv[0] - 0.5), times(*up, uv[1] - 0.5));
            let p = add(times(across, size), times(*n, out));
            m.vertex(add(center, p), *n, uv, GREY)
        });
        m.triangles.extend([[v[0], v[1], v[2]], [v[0], v[2], v[3]]]);
    }
    Ok(m)
}
