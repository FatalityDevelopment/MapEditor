//! Edits of a model's vertices where they are: places, texture places, colours and normals, and light baked into the
//! colours. The number of vertices stays, so nothing else of the model moves.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{
    Res,
    bytes::{f32, put, put_f32},
    matrix::{Matrix, Vec3, apply, apply_direction, inverse},
    mesh::unit,
    scene::{cross, dot, length, sub},
};

use super::{
    edits::Changed,
    layout::put_i16,
    model::{Chunk, HEADER, Unit, VERTEX, chains_of, parse_chains, sent},
    package::{Model, Package},
    zed::Zed,
};

/// What of a vertex changes; the rest stays.
#[derive(Clone, Copy, Default, Debug)]
pub struct Change {
    pub index: usize,
    /// In the model's space, as the normal is.
    pub position: Option<Vec3>,
    pub uv: Option<[f32; 2]>,
    pub color: Option<[u8; 4]>,
    pub normal: Option<Vec3>,
}

/// Changes by their batch.
pub type Changes = BTreeMap<usize, Vec<Change>>;

/// Which vertices: whole batches, or some of a batch's. Empty is all of the model.
#[derive(Clone, Default, Debug)]
pub struct Which {
    pub batches: Vec<usize>,
    pub vertices: BTreeMap<usize, Vec<usize>>,
}

impl Which {
    /// The model's batches it means, each once, with the vertices in it.
    pub fn of<'a>(&self, mesh: &'a [Chunk]) -> Res<Vec<(&'a Chunk, Vec<usize>)>> {
        let mut seen = HashSet::new();
        let any = self.batches.is_empty() && self.vertices.is_empty();
        let mut out = Vec::new();
        for c in mesh.iter().filter(|c| seen.insert(c.offset)) {
            if let Some(v) = self.vertices.get(&c.offset) {
                if v.iter().any(|v| *v >= c.positions.len()) {
                    return Err(format!(
                        "The batch at {} has {} vertices.",
                        c.offset,
                        c.positions.len()
                    ));
                }
                out.push((c, v.clone()));
            } else if any || self.batches.contains(&c.offset) {
                out.push((c, (0..c.positions.len()).collect()));
            }
        }
        if out.is_empty() {
            return Err("The model has none of those batches.".into());
        }
        Ok(out)
    }

    /// The middle of the room they take.
    pub fn middle(&self, mesh: &[Chunk]) -> Res<Vec3> {
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (c, vertices) in self.of(mesh)? {
            for v in vertices {
                for k in 0..3 {
                    low[k] = low[k].min(c.positions[v][k]);
                    high[k] = high[k].max(c.positions[v][k]);
                }
            }
        }
        Ok(std::array::from_fn(|k| (low[k] + high[k]) / 2.))
    }
}

/// A model's record, open to be changed where it is.
struct Data {
    z: Zed,
    model: Model,
    /// Where each batch's colours are.
    colors: HashMap<usize, usize>,
    /// Where each batch ends.
    ends: HashMap<usize, usize>,
}

impl Data {
    fn new(p: &Package, model: &Model) -> Res<Self> {
        let z = p.file(&model.archive)?.zed()?.clone();
        let chains = parse_chains(&z.nodes[model.index].data, &chains_of(&z, model.index));
        let colors = chains
            .iter()
            .flat_map(|c| &c.sections)
            .flat_map(|s| &s.batches)
            .filter_map(|b| Some((b.offset, b.colors?.0)))
            .collect();
        let ends = sent(&z, model.index, None)
            .into_iter()
            .filter(|s| s.0 == 2)
            .map(|(_, at, len)| (at, at + len))
            .collect();
        Ok(Self {
            ends,
            z,
            model: model.clone(),
            colors,
        })
    }

    fn bytes(&mut self) -> &mut [u8] {
        &mut self.z.nodes[self.model.index].data
    }

    fn finish(self) -> Changed {
        vec![(self.model.archive, self.z.to_bytes())]
    }

    fn change(&mut self, c: &Chunk, changes: &[Change]) -> Res<()> {
        let to = inverse(&c.matrix).ok_or("The drawing's place flattens it.")?;
        let divisor = match c.unit {
            Unit::Sixteenth => 16.,
            Unit::Normalised => 32768.,
        };
        let at = c.offset;
        let first = at + HEADER;
        let colors = self.colors.get(&at).copied();
        let d = self.bytes();
        let origin = [f32(d, at + 0x38)?, f32(d, at + 0x3C)?, f32(d, at + 0x40)?];
        if changes.iter().any(|v| v.position.is_some()) {
            // All are written again, for the scale may have to grow.
            let was = f32(d, at + 0x44)?;
            let mut places: Vec<Vec3> = (0..c.positions.len())
                .map(|v| {
                    let at = first + v * VERTEX;
                    [0, 2, 4].map(|k| {
                        i16::from_le_bytes([d[at + k], d[at + k + 1]]) as f32 * was / divisor
                    })
                })
                .collect();
            for v in changes {
                if let Some(p) = v.position {
                    places[v.index] = sub(apply(&to, p), origin);
                }
            }
            let most = places.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
            let scale = if most * divisor / was > 32767. {
                most * divisor / 32000.
            } else {
                was
            };
            put_f32(d, at + 0x44, scale);
            for (v, p) in places.iter().enumerate() {
                for (k, p) in p.iter().enumerate() {
                    put_i16(d, first + v * VERTEX + k * 2, p * divisor / scale);
                }
            }
        }
        for v in changes {
            let at = first + v.index * VERTEX;
            if let Some(uv) = v.uv {
                put_i16(d, at + 8, uv[0] * 4096.);
                put_i16(d, at + 10, uv[1] * 4096.);
            }
            if let Some(n) = v.normal {
                let n = unit(apply_direction(&to, n));
                for (k, n) in [6, 12, 14].into_iter().zip(n) {
                    put_i16(d, at + k, n * 32767.);
                }
            }
            if let Some(color) = v.color {
                let from = colors.ok_or("This part of the model has no colours of its own.")?;
                put(d, from + v.index * 4, &color);
            }
        }
        Ok(())
    }
}

pub fn set(p: &Package, model: &Model, changes: &Changes) -> Res<Changed> {
    let mesh = p.mesh(model)?;
    let mut data = Data::new(p, model)?;
    for (offset, list) in changes {
        let c = mesh
            .iter()
            .find(|c| c.offset == *offset)
            .ok_or_else(|| format!("The model has no batch at {offset}."))?;
        if let Some(v) = list.iter().find(|v| v.index >= c.positions.len()) {
            return Err(format!("The batch at {offset} has no vertex {}.", v.index));
        }
        data.change(c, list)?;
    }
    Ok(data.finish())
}

/// Moves vertices by a matrix in the model's space, and turns their normals with them. Whole batches that are
/// mirrored get their faces turned over, so that they still look outwards.
/// The changes that move vertices by a matrix, and whether it mirrors them.
pub fn moved(mesh: &[Chunk], m: &Matrix, which: &Which) -> Res<(Changes, bool)> {
    let back = inverse(m).ok_or("The change flattens what it moves.")?;
    // A normal is moved by the inverse the other way round.
    let normal =
        |n: Vec3| unit([0, 1, 2].map(|k| dot(n, [back[k * 4], back[k * 4 + 1], back[k * 4 + 2]])));
    let axes = [0, 4, 8].map(|k| [m[k], m[k + 1], m[k + 2]]);
    let mirrored = dot(cross(axes[0], axes[1]), axes[2]) < 0.;
    let of = |(c, vertices): (&Chunk, Vec<usize>)| {
        let all = vertices.into_iter().map(|v| Change {
            index: v,
            position: Some(apply(m, c.positions[v])),
            normal: Some(normal(c.normals[v])),
            ..Change::default()
        });
        (c.offset, all.collect())
    };
    Ok((which.of(mesh)?.into_iter().map(of).collect(), mirrored))
}

pub fn transform(p: &Package, model: &Model, m: &Matrix, which: &Which) -> Res<Changed> {
    let mesh = p.mesh(model)?;
    let (changes, mirrored) = moved(&mesh, m, which)?;
    let mut data = Data::new(p, model)?;
    for (offset, changes) in &changes {
        let mut all = mesh.iter();
        let c = all
            .find(|c| c.offset == *offset)
            .ok_or("There is no such batch.")?;
        data.change(c, changes)?;
        if mirrored && changes.len() == c.positions.len() {
            turn_over(&mut data, c);
        }
    }
    Ok(data.finish())
}

/// Turns a batch's faces, and their own normals when it has them.
fn turn_over(data: &mut Data, c: &Chunk) {
    let end = data.ends.get(&c.offset).copied().unwrap_or_default();
    let d = data.bytes();
    let first = c.offset + HEADER + c.positions.len() * VERTEX + 8;
    let count = crate::bytes::u32(d, c.offset + 0x34).unwrap_or_default() as usize;
    for t in 0..count {
        d.swap(first + t * 4 + 1, first + t * 4 + 2);
    }
    let normals = first + count * 4 + 8;
    if normals + count * 6 <= end.min(d.len()) {
        for n in d[normals..normals + count * 6].as_chunks_mut::<2>().0 {
            *n = i16::from_le_bytes(*n).saturating_neg().to_le_bytes();
        }
    }
}

/// Turns whole batches inside out.
pub fn flip(p: &Package, model: &Model, which: &Which) -> Res<Changed> {
    let mesh = p.mesh(model)?;
    let mut data = Data::new(p, model)?;
    for (c, _) in which.of(&mesh)? {
        let changes: Vec<Change> = c
            .normals
            .iter()
            .enumerate()
            .map(|(index, n)| Change {
                index,
                normal: Some(n.map(|v| -v)),
                ..Change::default()
            })
            .collect();
        data.change(c, &changes)?;
        turn_over(&mut data, c);
    }
    Ok(data.finish())
}

/// Multiplies the colours, then adds to them; of one drawing or texture only, when one is given.
pub struct Tint<'a> {
    pub times: [f32; 3],
    pub plus: [f32; 3],
    pub alpha: f32,
    pub visual: Option<&'a str>,
    pub texture: Option<&'a str>,
}

pub fn tint(p: &Package, model: &Model, t: &Tint) -> Res<Changed> {
    set(p, model, &tinted(&p.mesh(model)?, t)?)
}

/// The changes that tint the colours of a mesh.
pub fn tinted(mesh: &[Chunk], t: &Tint) -> Res<Changes> {
    let is = |want: Option<&str>, has: Option<&str>| {
        want.is_none_or(|w| has.is_some_and(|h| h.eq_ignore_ascii_case(w)))
    };
    let mut changes = Changes::new();
    for c in mesh {
        let Some(colors) = &c.colors else { continue };
        if !is(t.visual, Some(&c.visual)) || !is(t.texture, c.texture.as_deref()) {
            continue;
        }
        let list = colors.iter().enumerate().map(|(index, c)| Change {
            index,
            color: Some(std::array::from_fn(|k| {
                let v = match k {
                    3 => c[3] as f32 * t.alpha,
                    k => c[k] as f32 * t.times[k] + t.plus[k],
                };
                v.round_ties_even().clamp(0., 255.) as u8
            })),
            ..Change::default()
        });
        changes.insert(c.offset, list.collect());
    }
    if changes.is_empty() {
        return Err("The model has no colours there to change.".into());
    }
    Ok(changes)
}

/// The sections drawn with one texture, drawn with another. The name has to fit where the old one is.
pub fn retexture(
    p: &Package,
    model: &Model,
    from: &str,
    to: &str,
    visual: Option<&str>,
) -> Res<Changed> {
    if !p.has_texture(to) {
        return Err(format!("The package has no texture {to}."));
    }
    let mut data = Data::new(p, model)?;
    let fields = sent(&data.z, model.index, visual);
    let d = data.bytes();
    let mut any = false;
    for (_, at, _) in fields.into_iter().filter(|s| s.0 == 6) {
        let old = crate::bytes::latin1(&d[at..]);
        if !old.eq_ignore_ascii_case(from) {
            continue;
        }
        let room = (old.len() / 16 + 1) * 16;
        let new = crate::bytes::to_latin1(to);
        if new.len() >= room {
            return Err(format!(
                "{to} is too long: where {from} is named there is room for {} characters.",
                room - 1
            ));
        }
        let end = (at + room).min(d.len());
        d[at..end].fill(0);
        put(d, at, &new);
        any = true;
    }
    if !any {
        return Err(format!("{} draws nothing with {from}.", model.name));
    }
    Ok(data.finish())
}

/// The map's light, as its table has it.
#[derive(Clone, Debug, Default)]
pub struct Lighting {
    pub ambient: Vec3,
    /// Each light's colour, and the way it goes.
    pub lights: Vec<(Vec3, Vec3)>,
}

/// Colours as the game's own props have them: half of the light that falls on each normal.
pub fn bake_light(
    mesh: &[Chunk],
    light: &Lighting,
    scale: f32,
    tint: Vec3,
    batches: &[usize],
) -> Changes {
    let mut out = Changes::new();
    for c in mesh {
        let Some(colors) = &c.colors else { continue };
        if !batches.is_empty() && !batches.contains(&c.offset) {
            continue;
        }
        // The game's own are lit by the normals as they are stored, not as the drawing turns them.
        let to = inverse(&c.matrix).unwrap_or(c.matrix);
        let list = c.normals.iter().enumerate().map(|(index, n)| {
            let n = unit(apply_direction(&to, *n));
            let falls = |k: usize| {
                let own = light.lights.iter();
                light.ambient[k]
                    + own
                        .map(|(rgb, way)| rgb[k] * (-dot(n, *way)).max(0.))
                        .sum::<f32>()
            };
            let color = std::array::from_fn(|k| match k {
                3 => colors[index][3],
                k => (falls(k) * scale * tint[k])
                    .round_ties_even()
                    .clamp(0., 255.) as u8,
            });
            Change {
                index,
                color: Some(color),
                ..Change::default()
            }
        });
        out.insert(c.offset, list.collect());
    }
    out
}

pub struct Shade {
    pub rays: usize,
    /// How far something still darkens; 0 is a part of the model's size.
    pub distance: f32,
    pub strength: f32,
}

/// Darkens the colours where the model itself is in the way of the light from all round. Also returns the mean of how
/// much was in the way, and the distance.
pub fn bake_shade(mesh: &[Chunk], s: &Shade, batches: &[usize]) -> Res<(Changes, f32, f32)> {
    let triangles: Vec<[Vec3; 3]> = mesh
        .iter()
        .flat_map(|c| {
            c.triangles
                .iter()
                .map(|t| t.map(|i| c.positions[i as usize]))
        })
        .collect();
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in triangles.iter().flatten() {
        for k in 0..3 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    if triangles.is_empty() {
        return Err("The model has no triangles.".into());
    }
    let size = length(sub(high, low));
    let far = if s.distance > 0. {
        s.distance
    } else {
        size * 0.3
    };
    let near = (size * 1e-4).max(1e-4);
    let tree = Tree::new(triangles);
    let rays = s.rays.clamp(4, 256);
    // Even over the half of a ball, more towards its top.
    let golden = std::f32::consts::PI * (3. - 5f32.sqrt());
    let ways: Vec<Vec3> = (0..rays)
        .map(|i| {
            let u = (i as f32 + 0.5) / rays as f32;
            let (sin, cos) = (golden * i as f32).sin_cos();
            [u.sqrt() * cos, u.sqrt() * sin, (1. - u).sqrt()]
        })
        .collect();
    let hidden = |p: Vec3, n: Vec3| {
        let side = if n[0].abs() < 0.9 {
            [1., 0., 0.]
        } else {
            [0., 1., 0.]
        };
        let a = unit(cross(side, n));
        let b = cross(n, a);
        let from: Vec3 = std::array::from_fn(|k| p[k] + n[k] * near * 4.);
        let hits = ways.iter().filter(|w| {
            let way = std::array::from_fn(|k| a[k] * w[0] + b[k] * w[1] + n[k] * w[2]);
            tree.hits(from, way, near, far)
        });
        hits.count() as f32 / rays as f32
    };
    let (mut out, mut sum, mut count) = (Changes::new(), 0., 0);
    for c in mesh {
        let Some(colors) = &c.colors else { continue };
        if !batches.is_empty() && !batches.contains(&c.offset) {
            continue;
        }
        let mut list = Vec::new();
        for (index, color) in colors.iter().enumerate() {
            let much = hidden(c.positions[index], unit(c.normals[index]));
            sum += much;
            count += 1;
            let f = 1. - s.strength.clamp(0., 1.) * much;
            let mut color = *color;
            for v in &mut color[..3] {
                *v = (*v as f32 * f).round_ties_even() as u8;
            }
            list.push(Change {
                index,
                color: Some(color),
                ..Change::default()
            });
        }
        out.insert(c.offset, list);
    }
    if count == 0 {
        return Err("The model has no colours of its own to darken.".into());
    }
    Ok((out, sum / count as f32, far))
}

/// Triangles in boxes in boxes, to find quickly what is in a ray's way.
struct Tree {
    triangles: Vec<[Vec3; 3]>,
    /// Each box, and its two halves or the triangles in it.
    boxes: Vec<(Vec3, Vec3, Inside)>,
}

enum Inside {
    Halves(usize, usize),
    Triangles(usize, usize),
}

impl Tree {
    fn new(triangles: Vec<[Vec3; 3]>) -> Self {
        let mut t = Self {
            boxes: Vec::new(),
            triangles,
        };
        t.divide(0, t.triangles.len());
        t
    }

    fn divide(&mut self, from: usize, to: usize) -> usize {
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in self.triangles[from..to].iter().flatten() {
            for k in 0..3 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        let at = self.boxes.len();
        self.boxes.push((low, high, Inside::Triangles(from, to)));
        if to - from > 4 {
            let long = |k: &usize| high[*k] - low[*k];
            let axis = (0..3)
                .max_by(|a, b| long(a).total_cmp(&long(b)))
                .unwrap_or(0);
            let place = |t: &[Vec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
            self.triangles[from..to].sort_by(|a, b| place(a).total_cmp(&place(b)));
            let middle = (from + to) / 2;
            let halves = (self.divide(from, middle), self.divide(middle, to));
            self.boxes[at].2 = Inside::Halves(halves.0, halves.1);
        }
        at
    }

    fn hits(&self, from: Vec3, way: Vec3, near: f32, far: f32) -> bool {
        let mut left = vec![0];
        while let Some(i) = left.pop() {
            let (low, high, inside) = &self.boxes[i];
            let (mut a, mut b) = (0f32, far);
            for k in 0..3 {
                let by = 1. / way[k];
                let (x, y) = ((low[k] - from[k]) * by, (high[k] - from[k]) * by);
                a = a.max(x.min(y));
                b = b.min(x.max(y));
            }
            if a > b {
                continue;
            }
            match *inside {
                Inside::Halves(x, y) => left.extend([x, y]),
                Inside::Triangles(x, y) => {
                    let hit =
                        |t: &[Vec3; 3]| ray(from, way, t).is_some_and(|t| t > near && t < far);
                    if self.triangles[x..y].iter().any(hit) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// How far along a ray a triangle is, from either side.
pub fn ray(from: Vec3, way: Vec3, [a, b, c]: &[Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (sub(*b, *a), sub(*c, *a));
    let p = cross(way, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let s = sub(from, *a);
    let u = dot(s, p) / det;
    let q = cross(s, e1);
    let v = dot(way, q) / det;
    (u >= 0. && v >= 0. && u + v <= 1.).then(|| dot(e2, q) / det)
}
