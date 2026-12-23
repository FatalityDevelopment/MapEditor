//! Edits that give a model more or fewer triangles: deleting, copying and extruding faces, adding a mesh, hiding a
//! drawing. Faces are named by their batch (where its geometry is in the model's data) and their place in it.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, Vec3, apply, apply_direction, compose, inverse, multiply},
    mesh::{GREY, Mesh, unit},
    scene::{cross, dot, length, sub},
};

use super::{
    edits::Changed,
    layout::{Batch, Geometry, Layout, Section, put_i16},
    model::{Chunk, Unit},
    package::{Model, Package},
    zed::Zed,
};

/// New geometry is divided so that a batch has no more than this.
const VERTICES: usize = 72;
const TRIANGLES: usize = 48;

/// Triangles by their batch.
pub type Faces = BTreeMap<usize, Vec<usize>>;

/// A model open for changes.
pub struct Open {
    z: Zed,
    file: String,
    record: usize,
    pub layout: Layout,
    pub mesh: Vec<Chunk>,
}

impl Open {
    pub fn new(p: &Package, model: &Model) -> Res<Self> {
        let z = p.file(&model.archive)?.zed()?.clone();
        let layout = Layout::parse(&z, model.index)
            .ok_or_else(|| format!("{}'s geometry cannot be changed here.", model.name))?;
        Ok(Self {
            z,
            file: model.archive.clone(),
            record: model.index,
            layout,
            mesh: p.mesh(model)?,
        })
    }

    pub fn finish(mut self) -> Changed {
        self.layout.write(&mut self.z, self.record);
        vec![(self.file, self.z.to_bytes())]
    }

    fn visual(&self, key: &str) -> Res<usize> {
        self.layout
            .visuals
            .iter()
            .position(|v| v.key.eq_ignore_ascii_case(key))
            .ok_or_else(|| {
                let all: Vec<_> = self.layout.visuals.iter().map(|v| v.key.as_str()).collect();
                format!("The model has no drawing {key}. It has {}.", all.join(", "))
            })
    }

    fn chunk_of(&self, key: &str) -> Res<Chunk> {
        let c = self
            .mesh
            .iter()
            .find(|c| c.visual.eq_ignore_ascii_case(key));
        let c = c.ok_or_else(|| format!("{key} draws nothing, so its place is not known."))?;
        Ok(Chunk {
            offset: c.offset,
            matrix: c.matrix,
            unit: c.unit,
            ..Chunk::default()
        })
    }

    pub fn chunk(&self, offset: usize) -> Res<(&Chunk, Batch)> {
        self.mesh
            .iter()
            .find(|c| c.offset == offset)
            .zip(self.layout.batch_at(offset))
            .ok_or_else(|| format!("The model has no batch at {offset}."))
    }

    fn geometry(&self, b: Batch) -> Res<Geometry> {
        Geometry::read(&self.layout.blocks[b.geometry].data)
    }

    /// A batch with only some of its triangles, or none.
    fn part(&mut self, b: Batch, keep: &[usize]) -> Res<Option<Batch>> {
        if keep.is_empty() {
            return Ok(None);
        }
        let old = self.geometry(b)?;
        let colors = b.colors.map(|c| self.layout.blocks[c].data.clone());
        let (mut new, mut rgba) = (old.empty(), Vec::new());
        let mut at: HashMap<u8, u8> = HashMap::new();
        for t in keep {
            let corners = old.triangles[*t].map(|v| {
                *at.entry(v).or_insert_with(|| {
                    new.vertices.push(old.vertices[v as usize]);
                    let from = v as usize * 4;
                    let c = colors.as_ref().and_then(|c| c.get(from..from + 4));
                    rgba.extend(c.unwrap_or(&GREY));
                    new.vertices.len() as u8 - 1
                })
            });
            new.triangles.push(corners);
            new.flags.push(old.flags[*t]);
            new.normals.push(old.normals[*t]);
        }
        self.batch(&new, &rgba, b).map(Some)
    }

    fn batch(&mut self, g: &Geometry, rgba: &[u8], like: Batch) -> Res<Batch> {
        let block = self.layout.blocks[like.geometry].with(g.to_bytes()?);
        let geometry = self.layout.add(block);
        let colors = like.colors.map(|c| {
            let block = self.layout.colors(rgba, Some(c));
            self.layout.add(block)
        });
        Ok(Batch { colors, geometry })
    }

    /// Puts another batch, or none, where one is drawn.
    fn swap(&mut self, with: &HashMap<usize, Option<Batch>>) -> Res<()> {
        for v in &mut self.layout.visuals {
            // Only sections this empties go: some of the game's have no batches.
            v.sections.retain_mut(|s| {
                let had = !s.batches.is_empty();
                s.batches = std::mem::take(&mut s.batches)
                    .into_iter()
                    .filter_map(|b| with.get(&b.geometry).copied().unwrap_or(Some(b)))
                    .collect();
                !had || !s.batches.is_empty()
            });
            if v.sections.iter().all(|s| s.batches.is_empty()) {
                return Err(format!(
                    "That would leave {} with nothing. Hide it instead.",
                    v.key
                ));
            }
        }
        Ok(())
    }

    /// A mesh in the model's space as batches, drawn the way one there is.
    fn encode(&mut self, m: &Mesh, like: &Chunk, b: Batch) -> Res<Vec<Batch>> {
        let to = inverse(&like.matrix).ok_or("The drawing's place flattens it.")?;
        let sixteenth = like.unit == Unit::Sixteenth;
        let divisor = if sixteenth { 16. } else { 32768. };
        let head = self.geometry(b)?;
        let mut out = Vec::new();
        let mut left = m.triangles.as_slice();
        while !left.is_empty() {
            let mut at: HashMap<u32, u8> = HashMap::new();
            let (mut order, mut triangles) = (Vec::new(), Vec::new());
            while let [t, rest @ ..] = left
                && triangles.len() < TRIANGLES
            {
                let new: HashSet<u32> = t.iter().copied().filter(|v| !at.contains_key(v)).collect();
                if order.len() + new.len() > VERTICES {
                    break;
                }
                triangles.push(t.map(|v| {
                    *at.entry(v).or_insert_with(|| {
                        order.push(v as usize);
                        order.len() as u8 - 1
                    })
                }));
                left = rest;
            }
            let places: Vec<Vec3> = order.iter().map(|v| apply(&to, m.positions[*v])).collect();
            let end = |f: fn(f32, f32) -> f32, from: f32| {
                [0, 1, 2].map(|k| places.iter().map(|p| p[k]).fold(from, f))
            };
            let (min, max) = (end(f32::min, f32::MAX), end(f32::max, f32::MIN));
            let origin = if sixteenth {
                [0, 1, 2].map(|k| ((min[k] + max[k]) / 2.).round_ties_even())
            } else {
                [0.; 3]
            };
            let most = places
                .iter()
                .flat_map(|p| [0, 1, 2].map(|k| (p[k] - origin[k]).abs()))
                .fold(0., f32::max);
            let scale = if sixteenth {
                (most * divisor / 32000.).max(1.)
            } else {
                (most * 1.0001).max(1e-4)
            };
            let mut g = head.empty();
            (g.origin, g.scale) = (origin, scale);
            let mut rgba = Vec::new();
            for (v, p) in order.iter().zip(places) {
                let mut r = [0; 16];
                for k in 0..3 {
                    put_i16(&mut r, k * 2, (p[k] - origin[k]) * divisor / scale);
                }
                let n = m
                    .normals
                    .get(*v)
                    .map_or([0., 1., 0.], |n| unit(apply_direction(&to, *n)));
                let uv = m.uvs.get(*v).copied().unwrap_or_default();
                for (at, v) in [(6, n[0]), (12, n[1]), (14, n[2])] {
                    put_i16(&mut r, at, v * 32767.);
                }
                put_i16(&mut r, 8, uv[0] * 4096.);
                put_i16(&mut r, 10, uv[1] * 4096.);
                g.vertices.push(r);
                rgba.extend(m.colors.get(*v).unwrap_or(&GREY));
            }
            for t in triangles {
                g.triangle(t);
            }
            out.push(self.batch(&g, &rgba, b)?);
        }
        Ok(out)
    }

    /// The sections a batch is drawn in, as drawing and section.
    fn sections(&self, geometry: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (v, visual) in self.layout.visuals.iter().enumerate() {
            for (s, section) in visual.sections.iter().enumerate() {
                if section.batches.iter().any(|b| b.geometry == geometry) {
                    out.push((v, s));
                }
            }
        }
        out
    }
}

fn color(c: &Chunk, v: usize) -> [u8; 4] {
    c.colors.as_ref().map_or(GREY, |c| c[v])
}

fn picked(c: &Chunk, triangles: &[usize]) -> Vec<usize> {
    let mut out: Vec<usize> = triangles
        .iter()
        .copied()
        .filter(|t| *t < c.triangles.len())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn rest(c: &Chunk, gone: &[usize]) -> Vec<usize> {
    (0..c.triangles.len())
        .filter(|t| !gone.contains(t))
        .collect()
}

/// Takes triangles out, and the vertices, batches and sections left without any.
pub fn delete(p: &Package, model: &Model, faces: &Faces) -> Res<Changed> {
    let mut o = Open::new(p, model)?;
    let mut with = HashMap::new();
    for (offset, triangles) in faces {
        let (c, b) = o.chunk(*offset)?;
        let keep = rest(c, &picked(c, triangles));
        with.insert(b.geometry, o.part(b, &keep)?);
    }
    o.swap(&with)?;
    Ok(o.finish())
}

/// Makes a drawing one point, so that it shows nothing: a chain cannot be empty.
pub fn hide(p: &Package, model: &Model, visuals: &[String]) -> Res<Changed> {
    let mut o = Open::new(p, model)?;
    for key in visuals {
        let v = o.visual(key)?;
        let place = o.chunk_of(key)?;
        let sections = std::mem::take(&mut o.layout.visuals[v].sections);
        let mut s = sections
            .into_iter()
            .find(|s| !s.batches.is_empty())
            .ok_or_else(|| format!("{key} draws nothing."))?;
        let mut speck = Mesh::default();
        let at = [place.matrix[12], place.matrix[13], place.matrix[14]];
        for _ in 0..3 {
            speck.vertex(at, [0., 1., 0.], [0.; 2], GREY);
        }
        speck.triangles.push([0, 1, 2]);
        s.batches = o.encode(&speck, &place, s.batches[0])?;
        o.layout.visuals[v].sections = vec![s];
    }
    Ok(o.finish())
}

/// Adds a mesh to a drawing, with a texture: into the section that has it, or a new one made like the first.
/// `replace` takes out what the drawing had.
pub fn add(
    p: &Package,
    model: &Model,
    visual: &str,
    texture: &str,
    mesh: &Mesh,
    replace: bool,
) -> Res<Changed> {
    if mesh.triangles.is_empty() {
        return Err("The mesh has no triangles.".into());
    }
    let mut o = Open::new(p, model)?;
    add_to(&mut o, visual, texture, mesh, replace)?;
    Ok(o.finish())
}

pub fn add_to(o: &mut Open, visual: &str, texture: &str, mesh: &Mesh, replace: bool) -> Res<()> {
    let v = o.visual(visual)?;
    let place = o.chunk_of(visual)?;
    let all = |o: &Open| -> Vec<Section> {
        let l = &o.layout;
        let own = l.visuals[v].sections.iter();
        own.chain(l.visuals.iter().flat_map(|v| &v.sections))
            .cloned()
            .collect()
    };
    let sections = all(o);
    let like = sections
        .iter()
        .find(|s| !s.batches.is_empty())
        .ok_or("The model draws nothing.")?
        .clone();
    let has = |o: &Open, s: &Section| o.layout.texture(s).eq_ignore_ascii_case(texture);
    let material = sections
        .iter()
        .skip(o.layout.visuals[v].sections.len())
        .find(|s| has(o, s))
        .unwrap_or(&like)
        .material;
    if replace {
        o.layout.visuals[v].sections.clear();
    }
    let batches = o.encode(mesh, &place, like.batches[0])?;
    let at = o.layout.visuals[v].sections.iter().position(|s| has(o, s));
    match at {
        Some(at) => o.layout.visuals[v].sections[at].batches.extend(batches),
        None => {
            let name = o.layout.blocks[like.name].with(name_field(texture));
            let name = o.layout.add(name);
            let material = material.map(|m| {
                let b = &o.layout.blocks[m];
                let b = b.with(b.data.clone());
                o.layout.add(b)
            });
            o.layout.visuals[v].sections.push(Section {
                name,
                material,
                batches,
            });
        }
    }
    Ok(())
}

pub fn name_field(texture: &str) -> Vec<u8> {
    let mut d = crate::bytes::to_latin1(texture);
    d.push(0);
    d.resize(d.len().next_multiple_of(16), 0);
    d
}

/// Some of a batch's triangles moved by `m`, and where their vertices are now.
fn lift(c: &Chunk, triangles: &[usize], m: &Matrix) -> (Mesh, HashMap<u16, u32>) {
    let (mut out, mut at) = (Mesh::default(), HashMap::new());
    for t in triangles {
        let corners = c.triangles[*t].map(|v| {
            *at.entry(v).or_insert_with(|| {
                let i = v as usize;
                let n = apply_direction(m, c.normals[i]);
                out.vertex(apply(m, c.positions[i]), n, c.uvs[i], color(c, i))
            })
        });
        out.triangles.push(corners);
    }
    (out, at)
}

/// Copies triangles, moved by `matrix` in the model's space.
pub fn duplicate(p: &Package, model: &Model, faces: &Faces, matrix: &Matrix) -> Res<Changed> {
    let mut o = Open::new(p, model)?;
    let mut any = false;
    for (offset, triangles) in faces {
        let (c, b) = o.chunk(*offset)?;
        let c = c.clone();
        let (m, _) = lift(&c, &picked(&c, triangles), matrix);
        if m.triangles.is_empty() {
            continue;
        }
        any = true;
        let batches = o.encode(&m, &c, b)?;
        if let Some((v, s)) = o.sections(b.geometry).first() {
            o.layout.visuals[*v].sections[*s].batches.extend(batches);
        }
    }
    if !any {
        return Err("Pick the faces to copy.".into());
    }
    Ok(o.finish())
}

/// Pulls triangles out by `distance` along their normal, then by `matrix`, with walls from where they were. With no
/// distance and a matrix that makes them smaller it is an inset.
pub fn extrude(
    p: &Package,
    model: &Model,
    faces: &Faces,
    distance: f32,
    matrix: Option<Matrix>,
) -> Res<Changed> {
    let mut o = Open::new(p, model)?;
    let mut with = HashMap::new();
    for (offset, triangles) in faces {
        let (c, b) = o.chunk(*offset)?;
        let c = c.clone();
        let picked = picked(&c, triangles);
        if picked.is_empty() {
            continue;
        }
        let at = |v: u16| c.positions[v as usize];
        let mut way = [0f32; 3];
        for t in &picked {
            let [p, q, r] = c.triangles[*t].map(at);
            for (w, n) in way.iter_mut().zip(cross(sub(q, p), sub(r, p))) {
                *w += n;
            }
        }
        if length(way) < 1e-12 {
            return Err("The picked faces have no area to pull out.".into());
        }
        let way = unit(way);
        let out = compose(way.map(|w| w * distance), 0., 1.);
        let to = multiply(&matrix.unwrap_or(IDENTITY), &out);
        let (mut m, cap) = lift(&c, &picked, &to);

        // The open edges: those only one of the picked faces has, corners in the same place being one.
        let key = |v: u16| at(v).map(|x| (x * 1e4).round_ties_even() as i64);
        let edge = |a: u16, b: u16| {
            let (a, b) = (key(a), key(b));
            if a < b { (a, b) } else { (b, a) }
        };
        let edges: Vec<(u16, u16)> = picked
            .iter()
            .flat_map(|t| {
                let [p, q, r] = c.triangles[*t];
                [(p, q), (q, r), (r, p)]
            })
            .collect();
        let mut used: HashMap<_, usize> = HashMap::new();
        for (a, b) in &edges {
            *used.entry(edge(*a, *b)).or_default() += 1;
        }
        let mut middle = [0f32; 3];
        for v in cap.keys() {
            for (m, x) in middle.iter_mut().zip(at(*v)) {
                *m += x / cap.len() as f32;
            }
        }
        // Pushed in instead of pulled out, the walls face the other way.
        let inward = dot(sub(apply(&to, middle), middle), way) < 0.;
        for (a, b) in edges {
            if used[&edge(a, b)] != 1 {
                continue;
            }
            let n = cross(sub(at(b), at(a)), way);
            let ends = [(a, at(a)), (b, at(b))];
            let tops = [a, b].map(|v| (v, m.positions[cap[&v] as usize]));
            let [a0, b0, a1, b1] = [ends[0], ends[1], tops[0], tops[1]].map(|(v, p)| {
                let v = v as usize;
                m.vertex(p, n, c.uvs[v], color(&c, v))
            });
            m.triangles.extend(if inward {
                [[a0, b1, b0], [a0, a1, b1]]
            } else {
                [[a0, b0, b1], [a0, b1, a1]]
            });
        }
        let batches = o.encode(&m, &c, b)?;
        for (v, s) in o.sections(b.geometry) {
            o.layout.visuals[v].sections[s].batches.extend(&batches);
        }
        with.insert(b.geometry, o.part(b, &rest(&c, &picked))?);
    }
    if with.is_empty() {
        return Err("Pick the faces to pull out.".into());
    }
    o.swap(&with)?;
    Ok(o.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    fn count(p: &Package, name: &str) -> usize {
        let mesh = p.mesh(p.resolve(name).unwrap()).unwrap();
        mesh.iter().map(|c| c.triangles.len()).sum()
    }

    #[test]
    fn faces_go_come_and_move() {
        let dir = Folder::new("topology");
        let p = Package::open(&dir.zdb()).unwrap();
        let model = p.resolve("crate").unwrap();
        let mesh = p.mesh(model).unwrap();
        let faces = Faces::from([(mesh[0].offset, vec![2, 3])]);
        let after = |c: Changed| {
            let mut q = p.clone();
            for (n, d) in c {
                q.replace(&n, d.into()).unwrap();
            }
            q
        };
        assert_eq!(count(&p, "crate"), 12);
        let q = after(delete(&p, model, &faces).unwrap());
        assert_eq!((count(&q, "crate"), count(&q, "tree")), (10, 12));
        let up = compose([0., 5., 0.], 0., 1.);
        let q = after(duplicate(&p, model, &faces, &up).unwrap());
        assert_eq!(count(&q, "crate"), 14);

        // The top pulled up: the same number of faces and four walls of two.
        let q = after(extrude(&p, model, &faces, 3., None).unwrap());
        assert_eq!(count(&q, "crate"), 20);
        let mesh = q.mesh(q.resolve("crate").unwrap()).unwrap();
        let [min, max] = super::super::collision::bounds_of(&mesh).unwrap();
        assert_eq!((min, max), ([-1., 0., -1.], [1., 5., 1.]));

        let all = Faces::from([(p.mesh(model).unwrap()[0].offset, (0..12).collect())]);
        assert!(delete(&p, model, &all).is_err());
        let q = after(hide(&p, model, &["N0_0".into()]).unwrap());
        assert_eq!(count(&q, "crate"), 1);
        let new = q.mesh(q.resolve("crate").unwrap()).unwrap();
        assert!(super::super::collision::bounds_of(&new).is_none());
    }
}
