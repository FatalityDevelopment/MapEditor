//! Where a model draws a texture, and painting there. A place on a texture is `u` across and `v` up from its lowest
//! row, and goes round where it repeats.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use crate::{mesh::refine::hash, picture::Picture};

use super::model::Chunk;

/// A triangle of a model on a texture, and the part of the model it is of.
#[derive(Clone, Debug)]
pub struct Piece {
    pub part: String,
    pub uv: [[f32; 2]; 3],
}

/// Wear, each from 0 to 1: a fine cross-hatch, dark blotches of `scale` pixels, scuffed edges and a seam inside them.
#[derive(Clone, Copy, Debug)]
pub struct Grit {
    pub weave: f32,
    pub grime: f32,
    pub wear: f32,
    pub stitch: f32,
    pub scale: f32,
    pub seed: i32,
}

pub struct Region {
    pub parts: BTreeSet<String>,
    pub color: Option<[f32; 3]>,
    /// The colour as it is, instead of tinting what is there.
    pub fill: bool,
    pub strength: f32,
    /// Only within these places: the least and the most of each.
    pub within: Option<[f32; 4]>,
    pub grit: Option<Grit>,
}

pub fn pieces(mesh: &[Chunk], texture: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    for c in mesh {
        if !c
            .texture
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(texture))
        {
            continue;
        }
        for t in &c.triangles {
            let t = t.map(|i| i as usize);
            out.push(Piece {
                part: c.part(t),
                uv: t.map(|i| c.uvs[i]),
            });
        }
    }
    out
}

/// The pixels each part covers, and those within `more` of them.
pub fn masks<'a>(
    pieces: impl IntoIterator<Item = &'a Piece>,
    [w, h]: [usize; 2],
    more: f32,
) -> BTreeMap<String, HashSet<usize>> {
    let mut out: BTreeMap<String, HashSet<usize>> = BTreeMap::new();
    for p in pieces {
        let mask = out.entry(p.part.clone()).or_default();
        let at = p.uv.map(|[u, v]| [u * w as f32, (1. - v) * h as f32]);
        let end = |k: usize, f: fn(f32, f32) -> f32| f(f(at[0][k], at[1][k]), at[2][k]);
        let low = [0, 1].map(|k| (end(k, f32::min) - more).floor() as i64);
        let high = [0, 1].map(|k| (end(k, f32::max) + more).ceil() as i64);
        let area = (high[0] - low[0]).saturating_mul(high[1] - low[1]);
        // One that goes over the texture many times covers it all the same.
        if area > 16 * (w * h) as i64 {
            continue;
        }
        for y in low[1]..=high[1] {
            for x in low[0]..=high[0] {
                if covers(&at, [x as f32 + 0.5, y as f32 + 0.5], more) {
                    mask.insert(pixel([x, y], [w, h]));
                }
            }
        }
    }
    out
}

fn pixel([x, y]: [i64; 2], [w, h]: [usize; 2]) -> usize {
    y.rem_euclid(h as i64) as usize * w + x.rem_euclid(w as i64) as usize
}

fn covers(t: &[[f32; 2]; 3], p: [f32; 2], more: f32) -> bool {
    let side =
        |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let s = [side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0])];
    if (s[0] + s[1] + s[2]).abs() < 1e-9 {
        return false;
    }
    if s.iter().all(|v| *v >= 0.) || s.iter().all(|v| *v <= 0.) {
        return true;
    }
    more > 0.
        && [(0, 1), (1, 2), (2, 0)].iter().any(|(a, b)| {
            let (a, b) = (t[*a], t[*b]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let l = d[0] * d[0] + d[1] * d[1];
            let along = if l < 1e-9 {
                0.
            } else {
                (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0., 1.)
            };
            let q = [a[0] + along * d[0] - p[0], a[1] + along * d[1] - p[1]];
            q[0] * q[0] + q[1] * q[1] <= more * more
        })
}

/// Paints the regions one after the other; how many pixels each has.
pub fn paint(p: &mut Picture, pieces: &[Piece], regions: &[Region]) -> Vec<usize> {
    let size = [p.width, p.height];
    let masks = masks(pieces, size, 1.);
    let mut out = Vec::new();
    for r in regions {
        let inside = |i: &usize| {
            r.within.is_none_or(|b| {
                let u = ((i % size[0]) as f32 + 0.5) / size[0] as f32;
                let v = 1. - ((i / size[0]) as f32 + 0.5) / size[1] as f32;
                (b[0]..=b[2]).contains(&u) && (b[1]..=b[3]).contains(&v)
            })
        };
        let own = masks.iter().filter(|(k, _)| r.parts.contains(*k));
        let pixels: HashSet<usize> = own.flat_map(|(_, m)| m).copied().filter(inside).collect();
        out.push(pixels.len());
        if pixels.is_empty() {
            continue;
        }
        if let Some(c) = r.color {
            color(&mut p.rgba, &pixels, c, r);
        }
        if let Some(g) = &r.grit {
            let own = pieces.iter().filter(|p| r.parts.contains(&p.part));
            roughen(p, &pixels, own.cloned().collect(), g, r.strength);
        }
    }
    out
}

fn blend(v: &mut u8, to: f32, strength: f32) {
    let was = *v as f32;
    *v = (was + (to.clamp(0., 255.) - was) * strength).round() as u8;
}

fn color(rgba: &mut [u8], pixels: &HashSet<usize>, c: [f32; 3], r: &Region) {
    let bright = |c: &[u8]| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
    let sum: f64 = pixels.iter().map(|i| bright(&rgba[i * 4..]) as f64).sum();
    let mean = (sum / pixels.len() as f64).max(1.) as f32;
    for i in pixels {
        let own = &mut rgba[i * 4..i * 4 + 3];
        // The picture's light and dark stay in a tint.
        let shade = if r.fill { 1. } else { bright(own) / mean };
        for (v, c) in own.iter_mut().zip(c) {
            blend(v, c * shade, r.strength);
        }
    }
}

/// Smooth noise from -1 to 1, its features `size` pixels large.
fn noise(at: [usize; 2], size: f32, seed: i32) -> f32 {
    let p = at.map(|v| v as f32 / size);
    let base = p.map(|v| v.floor() as i32);
    let [x, y] = [0, 1].map(|k| {
        let t = p[k] - base[k] as f32;
        t * t * (3. - 2. * t)
    });
    let corner = |i, j| hash([base[0] + i, base[1] + j, 0], seed);
    let row = |j| corner(0, j) + (corner(1, j) - corner(0, j)) * x;
    row(0) + (row(1) - row(0)) * y
}

fn roughen(p: &mut Picture, pixels: &HashSet<usize>, own: Vec<Piece>, g: &Grit, strength: f32) {
    let edges = if g.wear > 0. || g.stitch > 0. {
        from_edges(&own, [p.width, p.height])
    } else {
        HashMap::new()
    };
    let scale = g.scale.max(1.);
    for i in pixels {
        let at = [i % p.width, i / p.width];
        let even = (at[0] + at[1]).is_multiple_of(2);
        let n = |size, seed: i32| noise(at, size, g.seed.wrapping_add(seed));
        let mut k = 1.;
        if g.weave > 0. {
            k *= 1. + g.weave * (if even { 0.1 } else { -0.1 } + 0.08 * n(1., 0));
        }
        if g.grime > 0. {
            let dark = 0.6 * n(scale, 11) + 0.4 * n((scale / 3.).max(1.), 23);
            k *= 1. - g.grime * 0.45 * dark.max(0.);
        }
        let far = edges.get(i).copied().unwrap_or(0);
        if g.stitch > 0. && far == 2 && !(at[0] + at[1]).is_multiple_of(3) {
            k *= 1. - g.stitch * 0.4;
        }
        let lift = if g.wear > 0. && far <= 1 {
            let most = if far == 0 { 0.35 } else { 0.2 };
            g.wear * most * (0.6 + n(2., 37)).max(0.)
        } else {
            0.
        };
        for v in &mut p.rgba[i * 4..i * 4 + 3] {
            let to = *v as f32 * k;
            blend(v, to + (255. - to) * lift, strength);
        }
    }
}

/// How far each pixel is from the edge of the piece of the texture it is in, up to 5. Pieces are triangles that share
/// places; where some lie over each other the nearest edge counts.
fn from_edges(own: &[Piece], [w, h]: [usize; 2]) -> HashMap<usize, u8> {
    let mut parent: Vec<usize> = (0..own.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut first: HashMap<[i32; 2], usize> = HashMap::new();
    for (i, p) in own.iter().enumerate() {
        for uv in p.uv {
            let key = uv.map(|v| (v * 4096.).round() as i32);
            let other = *first.entry(key).or_insert(i);
            let (a, b) = (root(&mut parent, i), root(&mut parent, other));
            parent[a] = b;
        }
    }
    let mut islands: HashMap<usize, Vec<Piece>> = HashMap::new();
    for (i, p) in own.iter().enumerate() {
        islands
            .entry(root(&mut parent, i))
            .or_default()
            .push(Piece {
                part: String::new(),
                uv: p.uv,
            });
    }
    let mut out: HashMap<usize, u8> = HashMap::new();
    for island in islands.values() {
        let mask = masks(island, [w, h], 0.).remove("").unwrap_or_default();
        let near = |i: usize| {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            [[x + 1, y], [x - 1, y], [x, y + 1], [x, y - 1]].map(|p| pixel(p, [w, h]))
        };
        let mut far: HashMap<usize, u8> = HashMap::new();
        let mut next: VecDeque<usize> = VecDeque::new();
        for i in &mask {
            if near(*i).iter().any(|n| !mask.contains(n)) {
                far.insert(*i, 0);
                next.push_back(*i);
            }
        }
        while let Some(i) = next.pop_front() {
            let d = far[&i];
            for n in near(i) {
                if d < 4 && mask.contains(&n) && !far.contains_key(&n) {
                    far.insert(n, d + 1);
                    next.push_back(n);
                }
            }
        }
        for i in mask {
            let d = far.get(&i).copied().unwrap_or(5);
            out.entry(i).and_modify(|o| *o = d.min(*o)).or_insert(d);
        }
    }
    out
}

/// A colour for each name, far from the others.
pub fn colors(parts: &BTreeSet<String>) -> BTreeMap<String, [u8; 3]> {
    let color = |i: usize| {
        let hue = (i as f32 * 137.508) % 360. / 60.;
        let x = 1. - (hue % 2. - 1.).abs();
        let c = match hue as usize {
            0 => [1., x, 0.],
            1 => [x, 1., 0.],
            2 => [0., 1., x],
            3 => [0., x, 1.],
            4 => [x, 0., 1.],
            _ => [1., 0., x],
        };
        c.map(|v: f32| (v * 255.) as u8)
    };
    let named = parts.iter().enumerate();
    named.map(|(i, p)| (p.clone(), color(i))).collect()
}

/// The texture, dimmed, with every part's triangles in its colour, made `least` pixels large.
pub fn layout(
    p: &Picture,
    pieces: &[Piece],
    colors: &BTreeMap<String, [u8; 3]>,
    least: usize,
) -> Picture {
    let by = least.div_ceil(p.width.max(p.height)).max(1);
    let (w, h) = (p.width * by, p.height * by);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let at = (y / by * p.width + x / by) * 4;
            rgba.extend([0, 1, 2].map(|k| (p.rgba[at + k] as f32 * 0.55) as u8));
            rgba.push(255);
        }
    }
    for (part, pixels) in masks(pieces, [w, h], 0.) {
        for i in pixels {
            for (v, c) in rgba[i * 4..].iter_mut().zip(colors[&part]) {
                *v = (*v as f32 * 0.6 + c as f32 * 0.4) as u8;
            }
        }
    }
    for p in pieces {
        let at = p.uv.map(|[u, v]| [u * w as f32, (1. - v) * h as f32]);
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let d = [at[b][0] - at[a][0], at[b][1] - at[a][1]];
            let steps = d[0].abs().max(d[1].abs()).ceil() as usize + 1;
            if steps > 4 * (w + h) {
                continue;
            }
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let q = [0, 1].map(|k| (at[a][k] + d[k] * t).floor() as i64);
                let i = pixel(q, [w, h]) * 4;
                rgba[i..i + 3].copy_from_slice(&colors[&p.part]);
            }
        }
    }
    Picture::new(w, h, rgba)
}
