//! Meshes from a list of shapes: turned profiles, cylinders, rings, spheres, boxes and straps, each of a material.
//!
//! Materials are columns of a small texture (`skin`) whose rows go from dark to light. Every vertex takes its row from
//! how its normal faces a light, so what is made reads as shaded without any. A shape with `uvRect` lies on a part of
//! a painted texture instead.

use std::f32::consts::PI;

use serde_json::Value;

use crate::{
    Res,
    matrix::Vec3,
    scene::{cross, dot, length, sub},
};

use super::{
    GREY, Mesh, add,
    refine::{self, Noise},
    times, unit,
};

pub const MATERIALS: usize = 8;
/// The skin's width and height.
pub const SKIN: usize = 64;
const COLUMN: usize = SKIN / MATERIALS;
const SHADES: usize = 32;
const LIGHT: Vec3 = [0.35, 0.85, 0.45];

type Rect = [f32; 4];

/// A shape being read, for what is said when it is wrong.
struct Shape<'a> {
    v: &'a Value,
    at: usize,
}

impl Shape<'_> {
    fn wrong<T>(&self, what: &str) -> Res<T> {
        Err(format!("shapes[{}] {what}", self.at))
    }

    fn number(&self, key: &str) -> Option<f32> {
        self.v[key].as_f64().map(|v| v as f32)
    }

    fn need(&self, key: &str) -> Res<f32> {
        self.number(key)
            .map_or_else(|| self.wrong(&format!("needs \"{key}\", a number.")), Ok)
    }

    fn whole(&self, key: &str, default: usize, from: usize, to: usize) -> usize {
        let v = self.v[key].as_f64().map_or(default, |v| v.max(0.) as usize);
        v.clamp(from, to)
    }

    fn many<const N: usize>(&self, v: &Value, key: &str) -> Res<Option<[f32; N]>> {
        if v.is_null() {
            return Ok(None);
        }
        let list: Option<Vec<f32>> = v
            .as_array()
            .and_then(|l| l.iter().map(|v| Some(v.as_f64()? as f32)).collect());
        list.and_then(|l| <[f32; N]>::try_from(l).ok()).map_or_else(
            || self.wrong(&format!("has {N} numbers in \"{key}\".")),
            |v| Ok(Some(v)),
        )
    }

    fn list<const N: usize>(&self, key: &str) -> Res<Option<[f32; N]>> {
        self.many(&self.v[key], key)
    }

    fn path<const N: usize>(&self, key: &str) -> Res<Vec<[f32; N]>> {
        let list = self.v[key].as_array().filter(|l| l.len() > 1);
        let Some(list) = list else {
            return self.wrong(&format!(
                "needs \"{key}\", a list of points of {N} numbers."
            ));
        };
        list.iter()
            .map(|p| Ok(self.many(p, key)?.unwrap_or([0.; N])))
            .collect()
    }

    fn rect(&self, v: &Value, key: &str) -> Res<Option<Rect>> {
        let r = self.many::<4>(v, key)?;
        let good =
            |r: &Rect| r[0] < r[2] && r[1] < r[3] && r.iter().all(|v| (0. ..=1.).contains(v));
        match r {
            Some(r) if !good(&r) => self.wrong(&format!(
                "has \"{key}\" as [u0, v0, u1, v1] from 0 to 1, the first two smaller."
            )),
            r => Ok(r),
        }
    }

    fn caps(&self, default: bool) -> Res<[bool; 2]> {
        match &self.v["caps"] {
            Value::Null => Ok([default; 2]),
            Value::Bool(b) => Ok([*b; 2]),
            v if v == "start" => Ok([true, false]),
            v if v == "end" => Ok([false, true]),
            _ => self.wrong("has true, false, \"start\" or \"end\" for \"caps\"."),
        }
    }

    fn noise(&self) -> Res<Option<Noise>> {
        let seed = self.at as i32;
        match &self.v["noise"] {
            Value::Null => Ok(None),
            Value::Number(n) => Ok(Some(Noise {
                amount: n.as_f64().unwrap_or_default() as f32,
                scale: 0.4,
                seed,
            })),
            v => match v["amount"].as_f64() {
                Some(amount) => Ok(Some(Noise {
                    amount: amount as f32,
                    scale: v["scale"].as_f64().unwrap_or(0.4) as f32,
                    seed: v["seed"].as_i64().map_or(seed, |s| s as i32),
                })),
                None => self.wrong("has \"noise\" as an amount or {amount, scale?, seed?}."),
            },
        }
    }
}

/// The mesh of a list of shapes; its texture places are in the skin of `skin`.
pub fn build(shapes: &Value, light: Option<Vec3>) -> Res<Mesh> {
    let list = shapes
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or("\"shapes\" is a list with a shape at least.")?;
    let mut out = Mesh::default();
    for (at, v) in list.iter().enumerate() {
        out.append(&one(&Shape { v, at }, unit(light.unwrap_or(LIGHT)))?);
    }
    Ok(out)
}

fn one(s: &Shape, light: Vec3) -> Res<Mesh> {
    let material = s.v["material"].as_f64().unwrap_or(0.);
    if !(0. ..MATERIALS as f64).contains(&material) {
        return s.wrong(&format!("has a \"material\" from 0 to {}.", MATERIALS - 1));
    }
    let axes = match s.v["axis"].as_str().unwrap_or("x") {
        "x" => [0, 1, 2],
        "y" => [1, 2, 0],
        "z" => [2, 0, 1],
        _ => return s.wrong("has x, y or z for \"axis\"."),
    };
    let rect = s.rect(&s.v["uvRect"], "uvRect")?;
    let mut b = Builder {
        mesh: Mesh::default(),
        light,
        material: material as usize,
        rect,
        axes,
        center: s.list("center")?.unwrap_or_default(),
        segments: s.whole("segments", 16, 3, 64),
        squash: s.list("squash")?.unwrap_or([1.; 2]),
    };
    match s.v["kind"].as_str().unwrap_or_default() {
        "lathe" => {
            let mut profile = s.path::<2>("profile")?;
            profile.iter_mut().for_each(|p| p[1] = p[1].max(0.));
            b.lathe(&profile, s.caps(false)?);
        }
        "cylinder" => {
            let r = s.need("radius")?;
            let ends = [
                [s.need("start")?, r],
                [s.need("end")?, s.number("radiusEnd").unwrap_or(r)],
            ];
            b.lathe(&ends, s.caps(true)?);
        }
        "ring" => {
            let (at, inner, outer) = (s.need("at")?, s.need("inner")?, s.need("outer")?);
            let half = s.number("thickness").unwrap_or(0.05) / 2.;
            let (low, high) = (at - half, at + half);
            let round = [
                [low, inner],
                [low, outer],
                [high, outer],
                [high, inner],
                [low, inner],
            ];
            b.lathe(&round, [false; 2]);
        }
        "sphere" => {
            let rings = s.whole("rings", (b.segments / 2).max(4), 3, 32);
            let scale = s.list("scale")?.unwrap_or([1.; 3]);
            b.sphere(s.need("radius")?, rings, scale);
        }
        "box" => {
            let (Some(low), Some(high)) = (s.list("min")?, s.list("max")?) else {
                return s.wrong("needs \"min\" and \"max\", [x, y, z].");
            };
            let radius = s.number("radius").unwrap_or(0.).max(0.);
            let puff = s.number("puff").unwrap_or(0.);
            let mut sides = [None; 6];
            if let Some(f) = s.v["faceUv"].as_object() {
                for (key, r) in f {
                    let Some(i) = SIDES.iter().position(|side| side.key == key) else {
                        return s.wrong("has +x, -x, +y, -y, +z and -z in \"faceUv\".");
                    };
                    sides[i] = s.rect(r, key)?;
                }
            }
            b.solid(&Solid {
                low,
                high,
                lean: s.number("lean").unwrap_or(0.),
                radius,
                puff,
                bevel: s.whole("bevelSegments", 1, 1, 4),
                divisions: s.whole("divisions", if puff == 0. { 1 } else { 2 }, 1, 8),
                sides,
            });
        }
        "strap" => {
            let (around, outward) = (s.list("around")?, s.list("outward")?);
            if around.is_none() && outward.is_none() {
                return s.wrong(
                    "needs \"around\", a point it goes round, or \"outward\", the way it faces.",
                );
            }
            let path = smooth(s.path("path")?, s.whole("steps", 1, 1, 8));
            let size = [s.need("width")?, s.number("thickness").unwrap_or(0.05)];
            b.strap(&path, size, around, outward, s.v["caps"] != false);
        }
        _ => return s.wrong("needs a \"kind\": lathe, cylinder, ring, sphere, box or strap."),
    }
    let atlas = rect.is_some() || !s.v["faceUv"].is_null();
    let (more, noise) = (s.whole("subdivide", 0, 0, 2), s.noise()?);
    if more > 0 || noise.is_some() {
        let crease = s.number("crease").unwrap_or(60.);
        b.mesh = refine::refine(b.mesh, more, crease, noise, 1.);
        if !atlas {
            for (uv, n) in b.mesh.uvs.iter_mut().zip(&b.mesh.normals) {
                uv[1] = shade(*n, light);
            }
        }
    }
    Ok(b.mesh)
}

/// The place in a column of the skin for a normal.
fn shade(n: Vec3, light: Vec3) -> f32 {
    let v = dot(n, light).max(0.) * 0.8 + 0.2;
    let k = ((v * (SHADES - 1) as f32) as usize).min(SHADES - 1);
    (2 * k + 1) as f32 / SKIN as f32
}

/// The skin of a list of materials, `{color}` or `{light, dark?}`, as red, green, blue and alpha.
pub fn skin(materials: &Value) -> Res<Vec<u8>> {
    let list = materials
        .as_array()
        .filter(|l| (1..=MATERIALS).contains(&l.len()))
        .ok_or_else(|| format!("\"materials\" is a list of 1 to {MATERIALS}."))?;
    let mut colors = Vec::new();
    for (at, v) in list.iter().enumerate() {
        let s = Shape { v, at };
        let light = match s.list::<3>("light")? {
            Some(c) => c,
            None => s
                .list("color")?
                .ok_or_else(|| format!("materials[{at}] needs \"color\", [r, g, b]."))?,
        };
        colors.push((light, s.list("dark")?.unwrap_or(light.map(|c| c * 0.25))));
    }
    let mut out = Vec::with_capacity(SKIN * SKIN * 4);
    for y in 0..SKIN {
        let t = ((y / 2) as f32 / (SHADES - 1) as f32).powf(0.8);
        for x in 0..SKIN {
            let (light, dark) = colors[(x / COLUMN).min(colors.len() - 1)];
            for k in 0..3 {
                out.push((dark[k] + (light[k] - dark[k]) * t).round().clamp(0., 255.) as u8);
            }
            out.push(255);
        }
    }
    Ok(out)
}

struct Side {
    key: &'static str,
    normal: Vec3,
    /// The way its part of a texture goes right, and down.
    right: Vec3,
    down: Vec3,
}

const fn side(key: &'static str, normal: Vec3, right: Vec3, down: Vec3) -> Side {
    Side {
        key,
        normal,
        right,
        down,
    }
}

const SIDES: [Side; 6] = [
    side("-z", [0., 0., -1.], [1., 0., 0.], [0., -1., 0.]),
    side("+z", [0., 0., 1.], [-1., 0., 0.], [0., -1., 0.]),
    side("+x", [1., 0., 0.], [0., 0., 1.], [0., -1., 0.]),
    side("-x", [-1., 0., 0.], [0., 0., -1.], [0., -1., 0.]),
    side("+y", [0., 1., 0.], [1., 0., 0.], [0., 0., 1.]),
    side("-y", [0., -1., 0.], [1., 0., 0.], [0., 0., -1.]),
];

struct Solid {
    low: Vec3,
    high: Vec3,
    /// How far X goes along for every unit below the top.
    lean: f32,
    radius: f32,
    puff: f32,
    bevel: usize,
    divisions: usize,
    sides: [Option<Rect>; 6],
}

struct Builder {
    mesh: Mesh,
    light: Vec3,
    material: usize,
    rect: Option<Rect>,
    /// Along the shape, and the two across it.
    axes: [usize; 3],
    center: Vec3,
    segments: usize,
    squash: [f32; 2],
}

impl Builder {
    /// `s` and `t` go across the shape's part of a texture, `t` down from its top.
    fn vertex(&mut self, p: Vec3, n: Vec3, [s, t]: [f32; 2], rect: Option<Rect>) -> u32 {
        let n = unit(n);
        let uv = match rect.or(self.rect) {
            Some(r) => [r[0] + (r[2] - r[0]) * s, r[3] - (r[3] - r[1]) * t],
            None => {
                let middle = (COLUMN * self.material) as f32 + COLUMN as f32 / 2.;
                [middle / SKIN as f32, shade(n, self.light)]
            }
        };
        self.mesh.vertex(p, n, uv, GREY)
    }

    /// A triangle that faces the way its corners' normals do.
    fn triangle(&mut self, a: u32, b: u32, c: u32) {
        let m = &mut self.mesh;
        let face = m.face([a, b, c]);
        if dot(face, face) < 1e-14 {
            return;
        }
        let n = [a, b, c].map(|i| m.normals[i as usize]);
        let out = dot(face, add(add(n[0], n[1]), n[2])) >= 0.;
        m.triangles.push(if out { [a, b, c] } else { [a, c, b] });
    }

    /// Joins rows of vertices with squares.
    fn grid(&mut self, rows: &[Vec<u32>], closed: bool) {
        for r in rows.windows(2) {
            let n = r[0].len();
            for k in 0..if closed { n } else { n - 1 } {
                let next = (k + 1) % n;
                self.triangle(r[0][k], r[1][k], r[0][next]);
                self.triangle(r[0][next], r[1][k], r[1][next]);
            }
        }
    }

    /// How many vertices go round: on a part of a texture, the last is where the first is.
    fn round(&self) -> usize {
        self.segments + usize::from(self.rect.is_some())
    }

    fn angle(&self, k: usize) -> (f32, f32) {
        (2. * PI * k as f32 / self.segments as f32).sin_cos()
    }

    fn lathe(&mut self, profile: &[[f32; 2]], caps: [bool; 2]) {
        let [along, u, w] = self.axes;
        let last = profile.len() - 1;
        let forth = if profile[last][0] < profile[0][0] {
            -1.
        } else {
            1.
        };
        let mut rows = Vec::new();
        for (i, [at, r]) in profile.iter().enumerate() {
            let (before, after) = (profile[i.saturating_sub(1)], profile[(i + 1).min(last)]);
            // Across the way the profile goes: a ring's comes back on its inside.
            let (far, wider) = (
                (after[0] - before[0]) * forth,
                (after[1] - before[1]) * forth,
            );
            let row = (0..self.round())
                .map(|k| {
                    let (sin, cos) = self.angle(k);
                    let (mut p, mut n) = (self.center, [0.; 3]);
                    p[along] += at;
                    p[u] += r * cos * self.squash[0];
                    p[w] += r * sin * self.squash[1];
                    n[along] = -wider;
                    n[u] = far * cos / self.squash[0];
                    n[w] = far * sin / self.squash[1];
                    let st = [k as f32 / self.segments as f32, i as f32 / last as f32];
                    self.vertex(p, n, st, None)
                })
                .collect();
            rows.push(row);
        }
        self.grid(&rows, self.rect.is_none());
        for (row, cap, end, sign) in [(0, caps[0], 0, -1.), (last, caps[1], last, 1.)] {
            if cap {
                self.cap(&rows[row].clone(), profile[end][0], sign);
            }
        }
    }

    fn cap(&mut self, ring: &[u32], at: f32, sign: f32) {
        let along = self.axes[0];
        let (mut n, mut middle) = ([0.; 3], self.center);
        n[along] = sign;
        middle[along] += at;
        let middle = self.vertex(middle, n, [0.5; 2], None);
        let edge: Vec<u32> = (0..ring.len())
            .map(|k| {
                let (sin, cos) = self.angle(k);
                let p = self.mesh.positions[ring[k] as usize];
                self.vertex(p, n, [0.5 + 0.5 * cos, 0.5 + 0.5 * sin], None)
            })
            .collect();
        for k in 0..edge.len() {
            self.triangle(middle, edge[k], edge[(k + 1) % edge.len()]);
        }
    }

    fn sphere(&mut self, r: f32, rings: usize, scale: Vec3) {
        let rows: Vec<Vec<u32>> = (0..=rings)
            .map(|i| {
                let (high, low) = (PI * i as f32 / rings as f32).sin_cos();
                (0..self.round())
                    .map(|k| {
                        let (sin, cos) = self.angle(k);
                        let u = [-low, high * cos, high * sin];
                        let p: Vec3 = std::array::from_fn(|k| self.center[k] + u[k] * r * scale[k]);
                        let n = std::array::from_fn(|k| u[k] / scale[k]);
                        let st = [k as f32 / self.segments as f32, i as f32 / rings as f32];
                        self.vertex(p, n, st, None)
                    })
                    .collect()
            })
            .collect();
        self.grid(&rows, self.rect.is_none());
    }

    /// A box, with rounded edges inside its size when it has a radius, and sides that swell by `puff`.
    fn solid(&mut self, b: &Solid) {
        let c: Vec3 = std::array::from_fn(|k| (b.low[k] + b.high[k]) / 2.);
        let half: Vec3 = std::array::from_fn(|k| ((b.high[k] - b.low[k]).abs() / 2.).max(1e-4));
        let r = b
            .radius
            .min(half.iter().fold(f32::MAX, |a, v| a.min(*v)) * 0.95);
        for (side, rect) in SIDES.iter().zip(b.sides) {
            let size = |axis: Vec3| dot(axis.map(f32::abs), half);
            let (out, across, down) = (size(side.normal), size(side.right), size(side.down));
            let columns = steps(r / across, b.bevel, b.divisions);
            let lines = steps(r / down, b.bevel, b.divisions);
            let rows: Vec<Vec<u32>> = lines
                .iter()
                .map(|t| {
                    columns
                        .iter()
                        .map(|s| {
                            let p: Vec3 = std::array::from_fn(|k| {
                                side.normal[k] * out
                                    + side.right[k] * s * across
                                    + side.down[k] * t * down
                            });
                            let inner: Vec3 =
                                std::array::from_fn(|k| p[k].clamp(r - half[k], half[k] - r));
                            let d = sub(p, inner);
                            let mut n = if length(d) > 1e-6 {
                                unit(d)
                            } else {
                                side.normal
                            };
                            let mut q = add(add(c, inner), times(n, r));
                            if b.puff != 0. {
                                let (ds, dt) = (1. - s * s, 1. - t * t);
                                q = add(q, times(side.normal, b.puff * ds * dt));
                                n = add(n, times(side.right, 2. * s * b.puff * dt / across));
                                n = add(n, times(side.down, 2. * t * b.puff * ds / down));
                            }
                            q[0] += b.lean * (q[1] - b.high[1]);
                            // What leans turns its sides too.
                            n[1] -= b.lean * n[0];
                            self.vertex(q, n, [(s + 1.) / 2., (t + 1.) / 2.], rect)
                        })
                        .collect()
                })
                .collect();
            self.grid(&rows, false);
        }
    }

    /// A flat band along a path. Its outer side looks away from `around`, or along `outward`.
    fn strap(
        &mut self,
        path: &[Vec3],
        [width, thick]: [f32; 2],
        around: Option<Vec3>,
        outward: Option<Vec3>,
        caps: bool,
    ) {
        let last = path.len() - 1;
        let mut far = vec![0.; path.len()];
        for i in 1..path.len() {
            far[i] = far[i - 1] + length(sub(path[i], path[i - 1]));
        }
        let ahead = |i: usize| unit(sub(path[(i + 1).min(last)], path[i.saturating_sub(1)]));
        let mut before = outward.unwrap_or([0., 1., 0.]);
        // The way out, the way across and how far along, at every point.
        let frames: Vec<(Vec3, Vec3, f32)> = (0..path.len())
            .map(|i| {
                let way = ahead(i);
                let o = around.map_or(before, |a| sub(path[i], a));
                let o = if around.is_none() {
                    outward.unwrap_or(o)
                } else {
                    o
                };
                let o = sub(o, times(way, dot(o, way)));
                let n = if length(o) > 1e-5 { unit(o) } else { before };
                before = n;
                (n, unit(cross(way, n)), far[i] / far[last].max(1e-6))
            })
            .collect();
        let at = |i: usize, across: f32, out: f32| {
            let (n, side, _) = frames[i];
            let p = add(path[i], times(side, across * width / 2.));
            add(p, times(n, out * thick / 2.))
        };
        // The two faces, then the two edges on a sliver of the texture.
        for sign in [1., -1.] {
            let rows: Vec<Vec<u32>> = (0..path.len())
                .map(|i| {
                    let (n, _, t) = frames[i];
                    [-1., 1.]
                        .map(|s| {
                            let st = [(s + 1.) / 2., t];
                            self.vertex(at(i, s, sign), times(n, sign), st, None)
                        })
                        .to_vec()
                })
                .collect();
            self.grid(&rows, false);
        }
        for sign in [1f32, -1.] {
            let edge = if sign > 0. { [1., 0.92] } else { [0., 0.08] };
            let rows: Vec<Vec<u32>> = (0..path.len())
                .map(|i| {
                    let (_, side, t) = frames[i];
                    [(1., edge[0]), (-1., edge[1])]
                        .map(|(out, s)| {
                            self.vertex(at(i, sign, out), times(side, sign), [s, t], None)
                        })
                        .to_vec()
                })
                .collect();
            self.grid(&rows, false);
        }
        if caps {
            for (i, sign) in [(0, -1.), (last, 1.)] {
                let (n, t) = (times(ahead(i), sign), frames[i].2);
                let v = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                    .map(|(s, out)| self.vertex(at(i, s, out), n, [(s + 1.) / 2., t], None));
                self.triangle(v[0], v[1], v[2]);
                self.triangle(v[0], v[2], v[3]);
            }
        }
    }
}

/// Places across a side from -1 to 1: `edge` of it at either end for the rounding.
fn steps(edge: f32, bevel: usize, divisions: usize) -> Vec<f32> {
    let e = edge.clamp(0., 0.95);
    let mut out = vec![-1.];
    if e > 0. {
        out.extend((1..=bevel).map(|i| -1. + e * i as f32 / bevel as f32));
    }
    out.extend((1..divisions).map(|i| -1. + e + (2. - 2. * e) * i as f32 / divisions as f32));
    if e > 0. {
        out.extend((1..=bevel).rev().map(|i| 1. - e * i as f32 / bevel as f32));
    }
    out.push(1.);
    out
}

/// A curve through the points, with `steps` pieces between two.
fn smooth(path: Vec<Vec3>, steps: usize) -> Vec<Vec3> {
    if steps <= 1 || path.len() < 3 {
        return path;
    }
    let last = path.len() - 1;
    let mut out = Vec::new();
    for i in 0..last {
        let p = [i.saturating_sub(1), i, i + 1, (i + 2).min(last)].map(|i| path[i]);
        for k in 0..steps {
            let t = k as f32 / steps as f32;
            out.push(std::array::from_fn(|c| {
                let [a, b, d, e] = p.map(|p| p[c]);
                0.5 * (2. * b
                    + (d - a) * t
                    + (2. * a - 5. * b + 4. * d - e) * t * t
                    + (3. * b - a - 3. * d + e) * t * t * t)
            }));
        }
    }
    out.push(path[last]);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::mesh::{decimate, obj, tiling, weld};

    /// Every edge has two faces, and they look outwards.
    fn is_closed(m: &Mesh) -> bool {
        let (ids, _) = weld(&m.positions);
        let mut edges = std::collections::HashMap::new();
        for t in &m.triangles {
            let t = t.map(|i| ids[i as usize]);
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((a, b)).or_insert(0) += 1;
            }
        }
        edges
            .iter()
            .all(|((a, b), n)| edges.get(&(*b, *a)) == Some(n))
    }

    fn volume(m: &Mesh) -> f32 {
        m.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| m.positions[i as usize]);
                dot(a, cross(b, c)) / 6.
            })
            .sum()
    }

    #[test]
    fn shapes_are_closed_and_as_large_as_asked() {
        for (shape, size) in [
            (json!({"kind": "box", "min": [0,0,0], "max": [2,3,4]}), 24.),
            (
                json!({"kind": "box", "min": [0,0,0], "max": [2,3,4], "lean": 0.3}),
                24.,
            ),
            (
                json!({"kind": "box", "min": [0,0,0], "max": [2,2,2], "radius": 0.2, "puff": 0.1}),
                8.5,
            ),
            (
                json!({"kind": "cylinder", "start": 0, "end": 5, "radius": 1, "segments": 48}),
                15.7,
            ),
            (
                json!({"kind": "sphere", "radius": 2, "segments": 48, "rings": 24}),
                33.5,
            ),
            (
                json!({"kind": "ring", "at": 0, "inner": 1, "outer": 2, "thickness": 1, "segments": 64}),
                9.4,
            ),
            (
                json!({"kind": "strap", "path": [[0,0,0],[4,0,0],[8,0,0]], "width": 1, "thickness": 0.5,
                    "outward": [0,1,0]}),
                4.,
            ),
        ] {
            let m = build(&json!([shape]), None).unwrap();
            assert!(is_closed(&m), "{shape}");
            let v = volume(&m);
            assert!((v - size).abs() < size * 0.06, "{shape}: {v}");
        }
        for bad in [
            json!([]),
            json!([{"kind": "cone"}]),
            json!([{"kind": "box", "min": [0, 0]}]),
        ] {
            assert!(build(&bad, None).is_err());
        }
    }

    #[test]
    fn softening_and_simplifying_keep_the_form() {
        let ball = json!([{"kind": "sphere", "radius": 2, "segments": 12, "rings": 8}]);
        let m = build(&ball, None).unwrap();
        let soft = refine::refine(m.clone(), 1, 60., None, 1.);
        assert_eq!(soft.triangles.len(), m.triangles.len() * 4);
        assert!(is_closed(&soft));
        let few = decimate::simplify(&soft, 0.25);
        assert!(few.triangles.len() <= m.triangles.len() + 2 && is_closed(&few));
        assert!((volume(&few) - volume(&soft)).abs() < volume(&soft) * 0.1);
        // A cube's creases keep it a cube.
        let cube = obj::primitive("cube", 2., [0.; 3]).unwrap();
        let more = refine::refine(cube, 2, 60., None, 1.);
        assert!((volume(&more) - 8.).abs() < 0.8);
        assert!(more.normals.iter().all(|n| length(*n) > 0.99));
    }

    #[test]
    fn an_obj_reads_back_as_it_was_written() {
        let cube = obj::primitive("cube", 2., [1., 0., 0.]).unwrap();
        let text = obj::write(Some("a.mtl"), &[(vec!["usemtl a".into()], cube.clone())]);
        let (m, lines) = obj::parse(&text, true, 1., [0.; 3]).unwrap();
        assert_eq!((m.positions, m.triangles), (cube.positions, cube.triangles));
        assert_eq!(lines, [(0, "mtllib a.mtl".into()), (0, "usemtl a".into())]);
        let (down, _) = obj::parse(&text, false, 2., [0.; 3]).unwrap();
        assert!((volume(&down) - 64.).abs() < 1e-3);
        assert!(obj::parse("v 0 0 0\nf 1 2 3", true, 1., [0.; 3]).is_err());
    }

    #[test]
    fn repeats_stay_within_what_the_game_stores() {
        let floor = obj::primitive("plane", 400., [0.; 3]).unwrap();
        let m = tiling::project(&floor, 10., [0.; 2]).unwrap();
        assert!(m.triangles.len() > 8);
        assert!(m.uvs.iter().flatten().all(|v| (0. ..8.).contains(v)));
        assert!(tiling::project(&floor, 0., [0.; 2]).is_err());
    }

    #[test]
    fn a_skin_goes_from_dark_to_light() {
        let s = skin(&json!([{"color": [200, 100, 0]}])).unwrap();
        assert_eq!(s.len(), SKIN * SKIN * 4);
        assert_eq!(s[..4], [50, 25, 0, 255]);
        assert_eq!(s[(SKIN * SKIN - 1) * 4..], [200, 100, 0, 255]);
    }
}
