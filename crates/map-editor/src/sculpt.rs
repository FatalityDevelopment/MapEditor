//! Working on a model by hand: what is under the mouse, what is selected in five ways, how a drag moves it, and
//! painting its colours and its textures. Everything is on a copy of the model's batches, which is what is drawn
//! meanwhile; the edit that keeps it is made when the mouse is let go.
//!
//! Vertices of several batches in the same place count as one: they are selected and moved together, or the model
//! would tear along its seams.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    matrix::{Matrix, Vec3, apply, inverse},
    mesh::{add, times, unit, weld},
    render::Camera,
    scene::{cross, dot, length, sub},
    zipper::{model::Chunk, topology::Faces, vertices::ray},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Level {
    #[default]
    Object,
    Visual,
    Batch,
    Vertex,
    Face,
}

impl Level {
    pub const ALL: [(Level, &'static str); 5] = [
        (Level::Object, "Object"),
        (Level::Visual, "Drawing"),
        (Level::Batch, "Batch"),
        (Level::Vertex, "Vertex"),
        (Level::Face, "Face"),
    ];
}

/// A batch and a vertex or triangle of it.
pub type Of = (usize, usize);

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Selection {
    pub chunks: BTreeSet<usize>,
    pub vertices: BTreeSet<Of>,
    pub faces: BTreeSet<Of>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty() && self.vertices.is_empty() && self.faces.is_empty()
    }
}

/// What the mouse is on.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub chunk: usize,
    pub triangle: usize,
    pub at: Vec3,
    /// How much each corner counts there.
    pub parts: Vec3,
}

pub struct Work {
    pub chunks: Vec<Chunk>,
    /// Each vertex's place, and the vertices in each.
    places: Vec<Vec<usize>>,
    members: Vec<Vec<Of>>,
}

/// How near the mouse has to be to a vertex, in pixels.
const NEAR: f32 = 14.;

impl Work {
    pub fn new(chunks: Vec<Chunk>) -> Self {
        let all: Vec<Vec3> = chunks.iter().flat_map(|c| c.positions.clone()).collect();
        let (ids, count) = weld(&all);
        let mut members = vec![Vec::new(); count];
        let mut places = Vec::new();
        let mut ids = ids.into_iter();
        for (c, chunk) in chunks.iter().enumerate() {
            let own: Vec<usize> = ids.by_ref().take(chunk.positions.len()).collect();
            for (v, place) in own.iter().enumerate() {
                members[*place].push((c, v));
            }
            places.push(own);
        }
        Self {
            chunks,
            places,
            members,
        }
    }

    pub fn place(&self, (c, v): Of) -> Vec3 {
        self.chunks[c].positions[v]
    }

    pub fn corners(&self, (c, t): Of) -> [Vec3; 3] {
        let c = &self.chunks[c];
        c.triangles[t].map(|i| c.positions[i as usize])
    }

    /// The first triangle in the way of a pixel.
    pub fn hit(
        &self,
        camera: &Camera,
        size: [usize; 2],
        [x, y]: [f32; 2],
        hidden: &HashSet<usize>,
    ) -> Option<Hit> {
        self.meet(camera.eye, camera.ray(x, y, size), hidden)
            .map(|(_, h)| h)
    }

    fn meet(&self, from: Vec3, way: Vec3, hidden: &HashSet<usize>) -> Option<(f32, Hit)> {
        let mut best: Option<(f32, Of)> = None;
        for (c, chunk) in self.chunks.iter().enumerate() {
            if hidden.contains(&c) {
                continue;
            }
            for t in 0..chunk.triangles.len() {
                if let Some(far) = ray(from, way, &self.corners((c, t)))
                    && far > 1e-4
                    && best.is_none_or(|(b, _)| far < b)
                {
                    best = Some((far, (c, t)));
                }
            }
        }
        best.map(|(far, of)| {
            let at = add(from, times(way, far));
            let hit = Hit {
                chunk: of.0,
                triangle: of.1,
                at,
                parts: shares(at, &self.corners(of)),
            };
            (far, hit)
        })
    }

    /// The vertex nearest to a pixel that is not behind something, unless `through`.
    pub fn vertex_at(
        &self,
        camera: &Camera,
        size: [usize; 2],
        [x, y]: [f32; 2],
        hidden: &HashSet<usize>,
        through: bool,
    ) -> Option<Of> {
        let mut near: Vec<(f32, f32, Of)> = Vec::new();
        for m in &self.members {
            let Some(of) = m.iter().find(|(c, _)| !hidden.contains(c)) else {
                continue;
            };
            let Some([px, py, far]) = camera.project(self.place(*of), size) else {
                continue;
            };
            let off = (px - x).hypot(py - y);
            if off < NEAR {
                near.push((off, far, *of));
            }
        }
        near.sort_by(|a, b| (a.0 + a.1 * 1e-4).total_cmp(&(b.0 + b.1 * 1e-4)));
        let seen = |of: &Of| {
            let way = sub(self.place(*of), camera.eye);
            self.meet(camera.eye, way, hidden)
                .is_none_or(|(far, _)| far > 0.998)
        };
        near.into_iter().map(|n| n.2).find(|of| through || seen(of))
    }

    /// All vertices in the places of some.
    fn together(&self, all: impl IntoIterator<Item = Of>) -> BTreeSet<Of> {
        let places: BTreeSet<usize> = all.into_iter().map(|(c, v)| self.places[c][v]).collect();
        let members = places.into_iter().flat_map(|p| &self.members[p]);
        members.copied().collect()
    }

    /// Selects what was clicked: another selection, or with `more` the one there is with it in or out.
    pub fn click(&self, s: &Selection, level: Level, of: Option<Of>, more: bool) -> Selection {
        let new = match (level, of) {
            (_, None) => Selection::default(),
            (Level::Object, _) => self.all(level, &HashSet::new()),
            (Level::Visual, Some((c, _))) => self.visual(&self.chunks[c].visual.clone()),
            (Level::Batch, Some((c, _))) => Selection {
                chunks: [c].into(),
                ..Selection::default()
            },
            (Level::Vertex, Some(of)) => Selection {
                vertices: self.together([of]),
                ..Selection::default()
            },
            (Level::Face, Some(of)) => Selection {
                faces: [of].into(),
                ..Selection::default()
            },
        };
        if !more {
            return new;
        }
        fn turn<T: Ord + Copy>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> BTreeSet<T> {
            if !b.is_empty() && b.is_subset(a) {
                a - b
            } else {
                a | b
            }
        }
        Selection {
            chunks: turn(&s.chunks, &new.chunks),
            vertices: turn(&s.vertices, &new.vertices),
            faces: turn(&s.faces, &new.faces),
        }
    }

    pub fn visual(&self, name: &str) -> Selection {
        let all = self.chunks.iter().enumerate();
        Selection {
            chunks: all.filter(|(_, c)| c.visual == name).map(|c| c.0).collect(),
            ..Selection::default()
        }
    }

    pub fn all(&self, level: Level, hidden: &HashSet<usize>) -> Selection {
        let mut out = Selection::default();
        for (i, c) in self.chunks.iter().enumerate() {
            if hidden.contains(&i) {
                continue;
            }
            match level {
                Level::Vertex => out.vertices.extend((0..c.positions.len()).map(|v| (i, v))),
                Level::Face => out.faces.extend((0..c.triangles.len()).map(|t| (i, t))),
                _ => {
                    out.chunks.insert(i);
                }
            }
        }
        out
    }

    /// Everything that is not selected.
    pub fn inverted(&self, s: &Selection, level: Level, hidden: &HashSet<usize>) -> Selection {
        let all = self.all(level, hidden);
        Selection {
            chunks: &all.chunks - &s.chunks,
            vertices: &all.vertices - &s.vertices,
            faces: &all.faces - &s.faces,
        }
    }

    /// What is in a rectangle of the view: vertices and faces only those in sight, unless `through`.
    #[allow(clippy::too_many_arguments)]
    pub fn in_box(
        &self,
        level: Level,
        camera: &Camera,
        size: [usize; 2],
        a: [f32; 2],
        b: [f32; 2],
        hidden: &HashSet<usize>,
        through: bool,
    ) -> Selection {
        let (low, high) = (
            [a[0].min(b[0]), a[1].min(b[1])],
            [a[0].max(b[0]), a[1].max(b[1])],
        );
        let seen = |p: Vec3| {
            through
                || self
                    .meet(camera.eye, sub(p, camera.eye), hidden)
                    .is_none_or(|(far, _)| far > 0.998)
        };
        let inside = |p: Vec3| {
            camera
                .project(p, size)
                .is_some_and(|[x, y, _]| x >= low[0] && x <= high[0] && y >= low[1] && y <= high[1])
        };
        let mut out = Selection::default();
        for (i, c) in self.chunks.iter().enumerate() {
            if hidden.contains(&i) {
                continue;
            }
            match level {
                Level::Vertex => {
                    let all = c.positions.iter().enumerate();
                    let own = all.filter(|(_, p)| inside(**p) && seen(**p));
                    out.vertices.extend(own.map(|(v, _)| (i, v)));
                }
                Level::Face => {
                    for t in 0..c.triangles.len() {
                        let [a, b, d] = self.corners((i, t));
                        let middle = times(add(add(a, b), d), 1. / 3.);
                        if inside(middle) && seen(middle) {
                            out.faces.insert((i, t));
                        }
                    }
                }
                _ => {
                    if c.positions.iter().any(|p| inside(*p)) {
                        out.chunks.insert(i);
                    }
                }
            }
        }
        match level {
            Level::Object if !out.chunks.is_empty() => self.all(level, hidden),
            Level::Visual => {
                let names: BTreeSet<&str> = out
                    .chunks
                    .iter()
                    .map(|c| self.chunks[*c].visual.as_str())
                    .collect();
                let all = self.chunks.iter().enumerate();
                out.chunks = all
                    .filter(|(_, c)| names.contains(c.visual.as_str()))
                    .map(|c| c.0)
                    .collect();
                out
            }
            Level::Vertex => {
                out.vertices = self.together(out.vertices.iter().copied());
                out
            }
            _ => out,
        }
    }

    /// The vertices a selection moves.
    pub fn vertices(&self, s: &Selection) -> BTreeSet<Of> {
        let corners = |(c, t): &Of| self.chunks[*c].triangles[*t].map(|v| (*c, v as usize));
        let mut out = s.vertices.clone();
        out.extend(self.together(s.faces.iter().flat_map(corners)));
        for c in &s.chunks {
            out.extend((0..self.chunks[*c].positions.len()).map(|v| (*c, v)));
        }
        out
    }

    /// The triangles a selection is of: those with all their corners in it.
    pub fn faces(&self, s: &Selection) -> Faces {
        let mut out: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, c) in self.chunks.iter().enumerate() {
            for (t, corners) in c.triangles.iter().enumerate() {
                let inside = corners
                    .iter()
                    .all(|v| s.vertices.contains(&(i, *v as usize)));
                if inside || s.chunks.contains(&i) || s.faces.contains(&(i, t)) {
                    out.entry(c.offset).or_default().push(t);
                }
            }
        }
        out
    }

    /// The box round some vertices.
    pub fn bounds<'a>(&self, of: impl IntoIterator<Item = &'a Of>) -> Option<[Vec3; 2]> {
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in of {
            let p = self.place(*v);
            for k in 0..3 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        (low[0] <= high[0]).then_some([low, high])
    }

    /// How much each vertex follows a move of the selected ones: those fully, others within `radius` less and less.
    /// With `mirror`, the vertices across X = 0 follow turned about.
    pub fn follow(&self, selected: &BTreeSet<Of>, radius: f32, mirror: bool) -> Follow {
        let mut near: HashMap<Of, f32> = selected.iter().map(|v| (*v, 1.)).collect();
        if radius > 0. {
            let from: BTreeSet<usize> = selected.iter().map(|(c, v)| self.places[*c][*v]).collect();
            let from: Vec<Vec3> = from
                .iter()
                .map(|p| self.place(self.members[*p][0]))
                .collect();
            for m in &self.members {
                let p = self.place(m[0]);
                let far = from
                    .iter()
                    .map(|q| length(sub(p, *q)))
                    .fold(f32::MAX, f32::min);
                if far < radius {
                    let t = 1. - far / radius;
                    for v in m {
                        near.entry(*v).or_insert(t * t * (3. - 2. * t));
                    }
                }
            }
        }
        let mut other = HashMap::new();
        if mirror {
            let key = |p: Vec3, by: f32| [p[0] * by, p[1], p[2]].map(|v| (v * 100.).round() as i32);
            let mut across: HashMap<[i32; 3], f32> = HashMap::new();
            for (v, w) in &near {
                across.insert(key(self.place(*v), -1.), *w);
            }
            for m in &self.members {
                if let Some(w) = across.get(&key(self.place(m[0]), 1.)) {
                    for v in m.iter().filter(|v| !near.contains_key(v)) {
                        other.insert(*v, *w);
                    }
                }
            }
        }
        Follow { near, other }
    }

    /// The batches with a move of some vertices made.
    pub fn moved(&self, f: &Follow, m: &Matrix) -> Vec<Chunk> {
        let mut out = self.chunks.clone();
        let mut mirrored = *m;
        for k in [1, 2, 4, 8, 12] {
            mirrored[k] = -mirrored[k];
        }
        for (all, m) in [(&f.near, m), (&f.other, &mirrored)] {
            let back = inverse(m);
            for ((c, v), w) in all {
                let (p, n) = (&mut out[*c].positions[*v], self.chunks[*c].normals[*v]);
                *p = add(*p, times(sub(apply(m, *p), *p), *w));
                if let Some(b) = &back {
                    let turned = [0, 1, 2].map(|k| dot(n, [b[k * 4], b[k * 4 + 1], b[k * 4 + 2]]));
                    out[*c].normals[*v] = unit(add(times(n, 1. - w), times(unit(turned), *w)));
                }
            }
        }
        out
    }

    /// The edit that makes the model's batches what they became; none when nothing did.
    pub fn difference(&self, now: &[Chunk]) -> Option<Value> {
        let mut chunks = Vec::new();
        for (a, b) in self.chunks.iter().zip(now) {
            let list: Vec<Value> = (0..a.positions.len())
                .filter_map(|i| {
                    let mut v = json!({ "i": i });
                    if a.positions[i] != b.positions[i] {
                        v["position"] = json!(b.positions[i]);
                    }
                    if a.normals[i] != b.normals[i] {
                        v["normal"] = json!(b.normals[i]);
                    }
                    if a.uvs[i] != b.uvs[i] {
                        v["uv"] = json!(b.uvs[i]);
                    }
                    if let (Some(a), Some(b)) = (&a.colors, &b.colors)
                        && a[i] != b[i]
                    {
                        v["color"] = json!(b[i]);
                    }
                    (v.as_object().is_some_and(|v| v.len() > 1)).then_some(v)
                })
                .collect();
            if !list.is_empty() {
                chunks.push(json!({ "geometryOffset": a.offset, "vertices": list }));
            }
        }
        (!chunks.is_empty()).then(|| json!({ "op": "setVertices", "chunks": chunks }))
    }

    /// The triangles that `before` had none of, or fewer: what an edit added.
    pub fn new_faces(&self, before: &Work) -> BTreeSet<Of> {
        let key = |w: &Work, of: Of| {
            let mut p = w.corners(of).map(|p| p.map(|v| (v * 100.).round() as i32));
            p.sort_unstable();
            p
        };
        let all = |w: &Work| -> Vec<Of> {
            let each = w.chunks.iter().enumerate();
            each.flat_map(|(c, chunk)| (0..chunk.triangles.len()).map(move |t| (c, t)))
                .collect()
        };
        let mut had: HashMap<_, usize> = HashMap::new();
        for of in all(before) {
            *had.entry(key(before, of)).or_default() += 1;
        }
        all(self)
            .into_iter()
            .filter(|of| match had.get_mut(&key(self, *of)) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            })
            .collect()
    }

    /// The triangles a selection is of, each once.
    pub fn picked(&self, s: &Selection) -> impl Iterator<Item = Of> {
        let mut faces = self.faces(s);
        let each = self.chunks.iter().enumerate();
        each.flat_map(move |(i, c)| {
            let of = faces.remove(&c.offset).unwrap_or_default();
            of.into_iter().map(move |t| (i, t))
        })
    }

    /// The way some triangles face on the whole.
    pub fn facing<'a>(&self, faces: impl IntoIterator<Item = &'a Of>) -> Vec3 {
        let sum = faces.into_iter().fold([0.; 3], |s, of| {
            let [a, b, c] = self.corners(*of);
            add(s, cross(sub(b, a), sub(c, a)))
        });
        unit(sum)
    }

    /// The edges to draw round a selection, each once.
    pub fn edges(&self, s: &Selection) -> Vec<[Vec3; 2]> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (c, t) in &s.faces {
            let corners = self.chunks[*c].triangles[*t].map(|v| v as usize);
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                let (a, b) = (corners[a], corners[b]);
                let ids = (self.places[*c][a], self.places[*c][b]);
                if seen.insert((ids.0.min(ids.1), ids.0.max(ids.1))) {
                    out.push([self.place((*c, a)), self.place((*c, b))]);
                }
            }
        }
        out
    }

    /// One vertex for each place that is not hidden, and whether it is selected.
    pub fn dots(&self, s: &Selection, hidden: &HashSet<usize>) -> Vec<(Vec3, bool)> {
        self.members
            .iter()
            .filter_map(|m| m.iter().find(|(c, _)| !hidden.contains(c)))
            .map(|of| (self.place(*of), s.vertices.contains(of)))
            .collect()
    }
}

/// The vertices that a drag moves, and how much of the way.
#[derive(Clone, Default, Debug)]
pub struct Follow {
    near: HashMap<Of, f32>,
    /// Those that go the way a mirror shows it.
    other: HashMap<Of, f32>,
}

/// How much each corner of a triangle counts at a place on it.
pub fn shares(p: Vec3, [a, b, c]: &[Vec3; 3]) -> Vec3 {
    let n = cross(sub(*b, *a), sub(*c, *a));
    let all = dot(n, n);
    if all < 1e-20 {
        return [1., 0., 0.];
    }
    let v = dot(cross(sub(*c, *b), sub(p, *b)), n) / all;
    let w = dot(cross(sub(*a, *c), sub(p, *c)), n) / all;
    [v, w, 1. - v - w]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Paint {
    /// The colour, with the picture's own light and dark.
    #[default]
    Color,
    Dirt,
    Scuff,
    Blur,
}

impl Paint {
    pub const ALL: [(Paint, &'static str); 4] = [
        (Paint::Color, "Colour"),
        (Paint::Dirt, "Dirt"),
        (Paint::Scuff, "Scuff"),
        (Paint::Blur, "Blur"),
    ];
}

#[derive(Clone, Copy, Debug)]
pub struct Brush {
    pub color: [u8; 3],
    pub radius: f32,
    pub strength: f32,
}

/// How much of a brush reaches so far from its middle.
fn reach(far: f32, radius: f32) -> f32 {
    let t = 1. - (far / radius.max(1e-6)).min(1.);
    t * t * (3. - 2. * t)
}

/// Brings the colours of the vertices round a place nearer to the brush's. `lit` is how bright full colour is.
pub fn paint_colors(now: &mut [Chunk], at: Vec3, b: &Brush, lit: f32, hidden: &HashSet<usize>) {
    for (_, c) in now
        .iter_mut()
        .enumerate()
        .filter(|(i, _)| !hidden.contains(i))
    {
        let Some(colors) = &mut c.colors else {
            continue;
        };
        for (p, color) in c.positions.iter().zip(colors) {
            let much = reach(length(sub(*p, at)), b.radius) * b.strength;
            if much > 0. {
                for (v, to) in color.iter_mut().zip(b.color) {
                    // 128 is full colour.
                    let to = to as f32 / 255. * 128. * lit;
                    *v = (*v as f32 + (to - *v as f32) * much)
                        .round()
                        .clamp(0., 255.) as u8;
                }
            }
        }
    }
}

/// A stroke of the brush on a texture. A place the brush passes twice in it is not painted twice.
pub struct Stroke {
    pub texture: String,
    size: [usize; 2],
    before: Vec<u8>,
    much: Vec<f32>,
}

impl Stroke {
    pub fn new(texture: String, size: [usize; 2], rgba: Vec<u8>) -> Self {
        Self {
            texture,
            much: vec![0.; size[0] * size[1]],
            before: rgba,
            size,
        }
    }

    pub fn size(&self) -> [usize; 2] {
        self.size
    }

    /// Paints what of the texture is on the model round a place.
    pub fn dab(&mut self, chunks: &[Chunk], at: Vec3, b: &Brush, hidden: &HashSet<usize>) {
        let [w, h] = self.size.map(|v| v as f32);
        for (i, c) in chunks.iter().enumerate() {
            let own = c.texture.as_deref();
            if hidden.contains(&i) || !own.is_some_and(|t| t.eq_ignore_ascii_case(&self.texture)) {
                continue;
            }
            for t in &c.triangles {
                let t = t.map(|v| v as usize);
                let p = t.map(|v| c.positions[v]);
                let near = (0..3).all(|k| {
                    let low = p[0][k].min(p[1][k]).min(p[2][k]) - b.radius;
                    let high = p[0][k].max(p[1][k]).max(p[2][k]) + b.radius;
                    (low..=high).contains(&at[k])
                });
                if near {
                    let uv = t.map(|v| [c.uvs[v][0] * w, (1. - c.uvs[v][1]) * h]);
                    self.triangle(&uv, &p, at, b);
                }
            }
        }
    }

    fn triangle(&mut self, uv: &[[f32; 2]; 3], p: &[Vec3; 3], at: Vec3, b: &Brush) {
        let end = |k: usize, f: fn(f32, f32) -> f32| f(f(uv[0][k], uv[1][k]), uv[2][k]);
        let low = [0, 1].map(|k| (end(k, f32::min) - 1.).floor() as i64);
        let high = [0, 1].map(|k| (end(k, f32::max) + 1.).ceil() as i64);
        if (high[0] - low[0]).max(high[1] - low[1]) > 8192 {
            return;
        }
        let flat = uv.map(|[x, y]| [x, y, 0.]);
        for y in low[1]..=high[1] {
            for x in low[0]..=high[0] {
                let s = shares([x as f32 + 0.5, y as f32 + 0.5, 0.], &flat);
                // A little over the edge, so that no line is left along the seams.
                let s = s.map(|v| v.max(0.));
                let sum = s[0] + s[1] + s[2];
                let on: [f32; 2] =
                    std::array::from_fn(|k| (0..3).map(|i| uv[i][k] * s[i]).sum::<f32>() / sum);
                let off = (on[0] - x as f32 - 0.5).hypot(on[1] - y as f32 - 0.5);
                if off > 1. {
                    continue;
                }
                let place: Vec3 =
                    std::array::from_fn(|k| (0..3).map(|i| p[i][k] * s[i]).sum::<f32>() / sum);
                let much = reach(length(sub(place, at)), b.radius) * b.strength;
                let [w, h] = self.size.map(|v| v as i64);
                let i = (y.rem_euclid(h) * w + x.rem_euclid(w)) as usize;
                self.much[i] = self.much[i].max(much);
            }
        }
    }

    /// The picture as the stroke leaves it.
    pub fn picture(&self, kind: Paint, color: [u8; 3]) -> Vec<u8> {
        let bright = |c: &[u8]| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
        let touched = || (0..self.much.len()).filter(|i| self.much[*i] > 0.);
        let count = touched().count().max(1) as f32;
        let mean = touched()
            .map(|i| bright(&self.before[i * 4..]))
            .sum::<f32>()
            / count;
        let mut out = self.before.clone();
        for i in touched() {
            let own = &self.before[i * 4..i * 4 + 3];
            let grain = || {
                let at = [(i % self.size[0]) as i32, (i / self.size[0]) as i32, 0];
                0.5 + 0.5 * crate::mesh::refine::hash(at, 5)
            };
            let to: Vec3 = match kind {
                Paint::Color => {
                    let shade = bright(own) / mean.max(1.);
                    color.map(|c| c as f32 * shade)
                }
                Paint::Dirt => {
                    let k = 0.35 + 0.35 * grain();
                    [
                        own[0] as f32 * k,
                        own[1] as f32 * k * 0.95,
                        own[2] as f32 * k * 0.85,
                    ]
                }
                Paint::Scuff => {
                    let k = 0.55 * grain();
                    [0, 1, 2].map(|c| own[c] as f32 + (225. - own[c] as f32) * k)
                }
                Paint::Blur => self.around(i),
            };
            for k in 0..3 {
                let v = own[k] as f32;
                out[i * 4 + k] = (v + (to[k] - v) * self.much[i]).round().clamp(0., 255.) as u8;
            }
        }
        out
    }

    fn around(&self, i: usize) -> Vec3 {
        let [w, h] = self.size.map(|v| v as i64);
        let (x, y) = (i as i64 % w, i as i64 / w);
        let mut sum = [0.; 3];
        for dy in -2..=2 {
            for dx in -2..=2 {
                let at = ((y + dy).rem_euclid(h) * w + (x + dx).rem_euclid(w)) as usize * 4;
                for (s, v) in sum.iter_mut().zip(&self.before[at..]) {
                    *s += *v as f32 / 25.;
                }
            }
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture::Folder, matrix::compose, models, scene::Scene, session::Session, zipper::texture,
    };

    const SIZE: [usize; 2] = [200, 200];

    /// The crate, from the front: it goes 1 to each side and 2 up.
    fn open(name: &str) -> (Folder, Session, Work, Camera) {
        let dir = Folder::new(name);
        let s = Session::open(&dir.zdb()).unwrap();
        let m = s.package.resolve("crate").unwrap();
        let w = Work::new(s.package.mesh(m).unwrap());
        let [low, high] = w
            .bounds(&w.vertices(&w.all(Level::Object, &HashSet::new())))
            .unwrap();
        let mut c = Camera::default();
        c.frame(low, high);
        (dir, s, w, c)
    }

    #[test]
    fn clicks_and_boxes_select() {
        let (_dir, _s, w, c) = open("sculpt-select");
        let none = HashSet::new();
        let hit = w.hit(&c, SIZE, [100., 100.], &none).unwrap();
        assert!((hit.parts.iter().sum::<f32>() - 1.).abs() < 1e-3);
        assert!(w.hit(&c, SIZE, [1., 1.], &none).is_none());
        assert!(w.hit(&c, SIZE, [100., 100.], &HashSet::from([0])).is_none());
        let face = w.click(
            &Selection::default(),
            Level::Face,
            Some((0, hit.triangle)),
            false,
        );
        assert_eq!((face.faces.len(), w.edges(&face).len()), (1, 3));
        assert!(
            w.click(&face, Level::Face, Some((0, hit.triangle)), true)
                .is_empty()
        );
        // A corner of a box is one place with a vertex of three sides in it.
        let corner = w.chunks[0]
            .positions
            .iter()
            .position(|p| p[2] > 0. && p[1] > 0.1)
            .unwrap();
        let [x, y, _] = c.project(w.chunks[0].positions[corner], SIZE).unwrap();
        let of = w.vertex_at(&c, SIZE, [x + 3., y], &none, false);
        let v = w.click(&Selection::default(), Level::Vertex, of, false);
        assert_eq!(v.vertices.len(), 3);
        let front = w.in_box(
            Level::Vertex,
            &c,
            SIZE,
            [0., 0.],
            [200., 200.],
            &none,
            false,
        );
        let all = w.in_box(Level::Vertex, &c, SIZE, [0., 0.], [200., 200.], &none, true);
        assert!(front.vertices.len() < all.vertices.len() && all.vertices.len() == 24);
        assert_eq!(w.inverted(&v, Level::Vertex, &none).vertices.len(), 21);
        let object = w.in_box(
            Level::Object,
            &c,
            SIZE,
            [90., 90.],
            [110., 110.],
            &none,
            false,
        );
        assert!(object.is_empty() || object.chunks.len() == w.chunks.len());
    }

    #[test]
    fn a_drag_takes_the_near_and_the_mirrored_along() {
        let (_dir, mut s, w, _) = open("sculpt-move");
        let right: BTreeSet<Of> = (0..24)
            .map(|v| (0, v))
            .filter(|v| w.place(*v)[0] > 0.)
            .collect();
        let by = compose([1., 0., 0.], 0., 1.);
        let now = w.moved(&w.follow(&right, 0., true), &by);
        let width = |c: &[Chunk]| {
            let x = c[0].positions.iter().map(|p| p[0]);
            x.clone().fold(f32::MIN, f32::max) - x.fold(f32::MAX, f32::min)
        };
        assert!((width(&now) - width(&w.chunks) - 2.).abs() < 1e-3);
        let mut op = w.difference(&now).unwrap();
        op["model"] = "crate".into();
        s.edit(&op).unwrap();
        let m = s.package.resolve("crate").unwrap();
        assert!((width(&s.package.mesh(m).unwrap()) - width(&now)).abs() < 0.01);
        assert!(w.difference(&w.chunks).is_none());
        // All of a wide brush, a part of the others.
        let one = w.follow(&BTreeSet::from([(0, 0)]), 100., false);
        assert!(one.near.len() == 24 && one.near.values().any(|v| *v < 0.999));
        assert_eq!(
            w.faces(&w.all(Level::Object, &HashSet::new()))
                .values()
                .next()
                .unwrap()
                .len(),
            12
        );
    }

    #[test]
    fn a_stroke_paints_what_is_near() {
        let (_dir, s, w, c) = open("sculpt-paint");
        let none = HashSet::new();
        let hit = w.hit(&c, SIZE, [100., 100.], &none).unwrap();
        let brush = Brush {
            color: [255, 0, 0],
            radius: 100.,
            strength: 1.,
        };
        let mut now = w.chunks.clone();
        paint_colors(&mut now, hit.at, &brush, 1., &none);
        let color = now[0].colors.as_ref().unwrap()[0];
        assert!(color[0] > 120 && color[1] < 20);
        let (t, _) = s.package.texture("wood.tif", None).unwrap();
        let texture::Header { width, height, .. } = t.header;
        let mut stroke = Stroke::new("wood.tif".into(), [width, height], t.rgba.clone());
        stroke.dab(&w.chunks, hit.at, &brush, &none);
        for (kind, _) in Paint::ALL {
            assert_ne!(stroke.picture(kind, brush.color), t.rgba, "{kind:?}");
        }
        let far = Brush {
            radius: 0.001,
            ..brush
        };
        let mut stroke = Stroke::new("wood.tif".into(), [width, height], t.rgba.clone());
        stroke.dab(&w.chunks, [500., 0., 0.], &far, &none);
        assert_eq!(stroke.picture(Paint::Color, brush.color), t.rgba);
        // Each batch is drawn by itself, and a model that was edited is made again.
        let m = s.package.resolve("crate").unwrap();
        let own = Scene::of_chunks(&s.package, m, &w.chunks, None, None);
        assert_eq!(own.items.len(), w.chunks.len());
        let map = Scene::build(&s.package, None).unwrap();
        let mut edited = s.clone();
        edited
            .edit(&json!({"op": "transformVertices", "model": "crate", "scale": 3}))
            .unwrap();
        let after = Scene::build(&edited.package, Some(&map)).unwrap();
        let size = |s: &Scene, p| {
            let m = s.mesh(p, m).unwrap();
            m.max[0] - m.min[0]
        };
        let (a, b) = (size(&map, &s.package), size(&after, &edited.package));
        assert!((b - a * 3.).abs() < 0.05);
        assert!(models::mesh_json(&s.package, &json!({"model": "crate"})).is_ok());
    }
}
