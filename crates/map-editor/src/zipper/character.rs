//! Characters: a model named `MESH_<name>` whose vertices follow the bones of the scene model `<name>`.
//!
//! The record's data is blocks, then a DMA chain at the offset its child `<model>_START` holds. The chain's first tag
//! counts the others. A `cnt` tag starts a section and points at its texture's name; a tag that sends a bone's matrix
//! is followed by one that sends a block of vertices in that bone's space (x, y, z, slot * 2, nx, ny, nz, weight, as
//! 16-bit integers); a draw block closes a group with its triangles and texture places. A vertex is a slot of its
//! group: the sum of its parts in the group's blocks, each through its bone and by its weight.

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    Res,
    bytes::{latin1, put, put_u32, slice, to_latin1, u16, u32},
    matrix::{IDENTITY, Matrix, Vec3, apply, apply_direction, inverse, multiply},
    mesh::{Mesh, add, times, unit},
    scene::{dot, length, sub},
};

use super::{
    edits::Changed,
    geo::Scene,
    model::Chunk,
    package::{File, Model, Package, Role},
    zed::Zed,
};

const CYCLE: u32 = 0x0100_0101;
const SEND_MATRIX: u32 = 0x6C04_8000;
const RUN: u32 = 0x1700_0000;
/// A place in a bone's space is stored in steps of this many to a unit, so it reaches 8 units each way.
const STEPS: f32 = 4096.;
const ONE: f32 = 32767.;
/// What a new group holds at most, within what the game's own do.
const GROUP: [usize; 2] = [48, 56];
/// The bones a new vertex follows at most, as the game's own do.
const BONES: usize = 3;

#[derive(Clone, Debug)]
pub struct Bone {
    pub name: String,
    /// What the vertices call it; a bone nothing follows has none.
    pub id: Option<i32>,
    pub parent: Option<usize>,
    /// Its place under its parent, and in the model, as the model is at rest.
    pub local: Matrix,
    pub world: Matrix,
}

/// A character's bones, each after its parent.
#[derive(Clone, Default, Debug)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}

impl Skeleton {
    /// The scene's nodes under `node`, and it itself as the first.
    pub fn read(s: &Scene, node: usize) -> Self {
        let mut out = Self::default();
        out.visit(s, node, None, &IDENTITY);
        out
    }

    fn visit(&mut self, s: &Scene, node: usize, parent: Option<usize>, above: &Matrix) {
        let local = s.local(node);
        let world = multiply(above, &local);
        let under = |i: usize, name: &str| {
            let group = s.z.child(i, name);
            group.map(|g| s.z.children(g)).unwrap_or_default()
        };
        let id = under(node, "visuals")
            .into_iter()
            .find_map(|v| u32(s.part(v, "matrix_id")?, 0).ok());
        let index = self.bones.len();
        self.bones.push(Bone {
            name: s.node(node).name.clone(),
            id: id.map(|v| v as i32).filter(|v| *v >= 0),
            parent,
            local,
            world,
        });
        for c in under(node, "children") {
            if s.is_node(c) {
                self.visit(s, c, Some(index), &world);
            }
        }
    }

    fn of_id(&self, id: i32) -> Option<usize> {
        self.bones.iter().position(|b| b.id == Some(id))
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.bones
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
    }

    /// A bone vertices can follow, by its name.
    fn followed(&self, name: &str) -> Res<usize> {
        self.find(name)
            .filter(|b| self.bones[*b].id.is_some())
            .ok_or_else(|| {
                let all = self.bones.iter().filter(|b| b.id.is_some());
                let all: Vec<_> = all.map(|b| b.name.as_str()).collect();
                format!(
                    "The character has no bone {name} that vertices follow. It has {}.",
                    all.join(", ")
                )
            })
    }

    /// The way a bone goes in its own space: to its children, or on from its parent when it has none.
    fn way(&self, bone: usize) -> Vec3 {
        let place = |m: &Matrix| [m[12], m[13], m[14]];
        let own = &self.bones[bone].local;
        let mut way = self
            .bones
            .iter()
            .filter(|b| b.parent == Some(bone))
            .fold([0.; 3], |sum, b| add(sum, place(&b.local)));
        if dot(way, way) <= 1e-6 {
            let on = place(own);
            way = [0, 4, 8].map(|k| dot([own[k], own[k + 1], own[k + 2]], on));
        }
        unit(way)
    }
}

/// How much a vertex follows one bone, and where it is in that bone's space.
#[derive(Clone, Copy, Debug)]
pub struct Follows {
    pub bone: usize,
    pub weight: f32,
    pub position: Vec3,
    pub normal: Vec3,
}

/// What makes a part of a character move with its bones.
#[derive(Clone, Debug)]
pub struct Skin {
    pub skeleton: Arc<Skeleton>,
    /// For each vertex the bones it follows, the one it follows most first.
    pub vertices: Vec<Vec<Follows>>,
}

impl Skin {
    /// A vertex's place and normal with the bones placed by `worlds`.
    pub fn pose(&self, vertex: usize, worlds: &[Matrix]) -> (Vec3, Vec3) {
        pose(&self.vertices[vertex], |b| &worlds[b])
    }

    /// The bone a vertex follows most.
    pub fn most(&self, vertex: usize) -> &str {
        self.vertices[vertex]
            .first()
            .map_or("?", |f| &self.skeleton.bones[f.bone].name)
    }

    /// The bone most of a triangle's corners follow most.
    pub fn of_triangle(&self, [a, b, c]: [usize; 3]) -> &str {
        if self.most(b) == self.most(c) {
            self.most(b)
        } else {
            self.most(a)
        }
    }
}

fn pose<'a>(parts: &[Follows], world: impl Fn(usize) -> &'a Matrix) -> (Vec3, Vec3) {
    let (mut p, mut n) = ([0.; 3], [0.; 3]);
    for f in parts {
        let m = world(f.bone);
        p = add(p, times(apply(m, f.position), f.weight));
        n = add(n, times(apply_direction(m, f.normal), f.weight));
    }
    (p, unit(n))
}

/// The scene model with the bones of the character `mesh`.
pub fn skeleton_name(mesh: &str) -> &str {
    match mesh.get(..5) {
        Some(p) if p.eq_ignore_ascii_case("mesh_") => &mesh[5..],
        _ => mesh,
    }
}

/// The name of a character's simpler copy, which is drawn from afar.
pub fn low_name(mesh: &str) -> String {
    let split = mesh.len().saturating_sub(3);
    match mesh.get(split..) {
        Some(end) if end.eq_ignore_ascii_case("_lo") => format!("{}_1{end}", &mesh[..split]),
        _ => format!("{mesh}_1"),
    }
}

/// Where a character's chain starts; none when the model is not one.
pub fn start(z: &Zed, model: usize) -> Option<usize> {
    let name = format!("{}_START", z.nodes[model].name);
    let at = z
        .children(model)
        .into_iter()
        .find(|c| z.nodes[*c].name.eq_ignore_ascii_case(&name))?;
    u32(&z.nodes[at].data, 0).ok().map(|v| v as usize)
}

pub fn is_character(p: &Package, model: &Model) -> bool {
    if let Some(g) = &p.guest {
        return g.skeleton(model).is_some();
    }
    let z = p.file(&model.archive).and_then(|f| f.zed());
    z.is_ok_and(|z| start(z, model.index).is_some())
}

/// A vertex's part, where it is stored.
#[derive(Clone, Copy)]
struct Stored {
    at: usize,
    bone: usize,
}

struct Group {
    section: usize,
    texture: String,
    /// The block that draws it, which edits name it by.
    draw: usize,
    len: usize,
    slots: BTreeMap<usize, Vec<Stored>>,
}

fn i16_at(d: &[u8], at: usize) -> f32 {
    i16::from_le_bytes([d[at], d[at + 1]]) as f32
}

fn put_i16(d: &mut [u8], at: usize, v: f32) {
    let v = v.round_ties_even().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    put(d, at, &v.to_le_bytes());
}

fn read(d: &[u8], s: &Stored) -> Follows {
    let three = |at: usize, by: f32| [0, 2, 4].map(|k| i16_at(d, s.at + at + k) / by);
    Follows {
        bone: s.bone,
        weight: i16_at(d, s.at + 14) / ONE,
        position: three(0, STEPS),
        normal: three(8, ONE),
    }
}

fn name_at(d: &[u8], at: usize) -> String {
    let field = d.get(at..).unwrap_or_default();
    latin1(&field[..field.len().min(32)])
}

/// The tags after a chain's first.
fn tags(d: &[u8], start: usize) -> Res<Vec<[u32; 4]>> {
    let count = u32(d, start)? as usize & 0xFFFF;
    let all = slice(d, start + 16, count * 16)
        .map_err(|_| "The character's chain runs past its data.".to_owned())?;
    let word = |t: &[u8; 16], k: usize| u32(t, k * 4).unwrap_or_default();
    Ok(all
        .as_chunks::<16>()
        .0
        .iter()
        .map(|t| std::array::from_fn(|k| word(t, k)))
        .collect())
}

fn is_section(tag: &[u32; 4]) -> bool {
    tag[0] >> 28 & 7 == 1
}

/// What a character's chain sends, one after another.
pub enum Raw<'a> {
    /// A section, by its texture.
    Section(String),
    /// Vertices of one bone: a command, the header, 16 bytes each.
    Vertices(&'a [u8]),
    /// What draws those before it.
    Draw(&'a [u8]),
}

/// What a character is stored as, for another game's files.
pub fn raw_pieces(d: &[u8], start: usize) -> Res<Vec<Raw<'_>>> {
    let mut out = Vec::new();
    let mut matrix = false;
    for tag in tags(d, start)? {
        let (at, len) = (tag[1] as usize, (tag[0] & 0xFFFF) as usize * 16);
        if is_section(&tag) {
            out.push(Raw::Section(name_at(d, at)));
        } else if tag[2] == CYCLE && tag[3] == SEND_MATRIX {
            matrix = true;
        } else if let Ok(block) = slice(d, at, len)
            && !out.is_empty()
        {
            out.push(match std::mem::take(&mut matrix) {
                true => Raw::Vertices(block),
                false => Raw::Draw(block),
            });
        }
    }
    Ok(out)
}

/// The triangles a block draws.
pub fn triangles_of(draw: &[u8]) -> usize {
    let sent = unpacks(draw);
    sent.iter().find(|u| u.0 == 0x6E).map_or(0, |u| u.1)
}

fn groups(d: &[u8], start: usize, skeleton: &Skeleton) -> Res<Vec<Group>> {
    let mut out = Vec::new();
    let mut sections = 0usize;
    let mut texture = String::new();
    let mut slots: BTreeMap<usize, Vec<Stored>> = BTreeMap::new();
    let mut matrix = None;
    for tag in tags(d, start)? {
        let (at, len) = (tag[1] as usize, (tag[0] & 0xFFFF) as usize * 16);
        if is_section(&tag) {
            sections += 1;
            texture = name_at(d, at);
            continue;
        }
        if tag[2] == CYCLE && tag[3] == SEND_MATRIX {
            matrix = Some(tag[1] as i32);
            continue;
        }
        let Ok(block) = slice(d, at, len) else {
            continue;
        };
        let Some(sent) = matrix.take() else {
            out.push(Group {
                section: sections.saturating_sub(1),
                texture: texture.clone(),
                draw: at,
                len,
                slots: std::mem::take(&mut slots),
            });
            continue;
        };
        if block.len() < 16 {
            continue;
        }
        let id = u16(block, 12)? as i16 as i32;
        let of = |id| skeleton.of_id(id);
        let bone = of(id).or_else(|| of(sent)).unwrap_or(0);
        let vertices = block[16..].as_chunks::<16>().0.len();
        for i in 0..vertices.min(u16(block, 14)? as usize) {
            let at = at + 16 + i * 16;
            let slot = u16(d, at + 6)? as usize / 2;
            if slot < 256 {
                slots.entry(slot).or_default().push(Stored { at, bone });
            }
        }
    }
    Ok(out)
}

/// What a draw block unpacks: the command, how many, and the bytes from where they start.
fn unpacks(block: &[u8]) -> Vec<(u32, usize, &[u8])> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Ok(word) = u32(block, at) {
        let (command, count) = (word >> 24 & 0x7F, (word >> 16 & 0xFF) as usize);
        at += 4;
        at += match command {
            0x60.. => {
                let count = if count == 0 { 256 } else { count };
                let (n, l) = (command as usize >> 2 & 3, command as usize & 3);
                let each = if l == 3 { 2 } else { (4 >> l) * (n + 1) };
                out.push((command, count, block.get(at..).unwrap_or_default()));
                (each * count).next_multiple_of(4)
            }
            0x30 | 0x31 => 16,
            0x20 => 4,
            0x50 | 0x51 => match word & 0xFFFF {
                0 => 65536 * 16,
                n => n as usize * 16,
            },
            0..=7 | 0x10 | 0x11 | 0x13..=0x15 | 0x17 => 0,
            _ => break,
        };
    }
    out
}

/// The parts of a character at rest, in its space, each a group of what it draws.
pub fn chunks(d: &[u8], start: usize, skeleton: &Arc<Skeleton>) -> Res<Vec<Chunk>> {
    let mut out = Vec::new();
    for g in groups(d, start, skeleton)? {
        let (mut triangles, mut uvs) = (Vec::new(), Vec::new());
        for (command, count, from) in unpacks(&d[g.draw..g.draw + g.len]) {
            let four = from.as_chunks::<4>().0.iter().take(count);
            match command {
                0x6E => triangles.extend(four.map(|t| [t[0], t[1], t[2]].map(|v| v as u16 / 3))),
                0x65 => {
                    uvs.extend(four.map(|t| [i16_at(t, 0) / STEPS, i16_at(t, 2) / STEPS]));
                }
                _ => {}
            }
        }
        let last = g.slots.keys().next_back().map_or(0, |s| s + 1);
        let count = last.max(uvs.len());
        uvs.resize(count, [0.; 2]);
        triangles.retain(|t: &[u16; 3]| t.iter().all(|v| (*v as usize) < count));
        let vertices: Vec<Vec<Follows>> = (0..count)
            .map(|slot| {
                let stored = g.slots.get(&slot).map(Vec::as_slice).unwrap_or_default();
                let mut parts: Vec<Follows> = stored.iter().map(|s| read(d, s)).collect();
                parts.sort_by(|a, b| b.weight.total_cmp(&a.weight));
                parts
            })
            .collect();
        let (positions, normals) = vertices
            .iter()
            .map(|v| pose(v, |b| &skeleton.bones[b].world))
            .unzip();
        out.push(Chunk {
            visual: format!("section{}", g.section),
            offset: g.draw,
            matrix: IDENTITY,
            texture: (!g.texture.is_empty()).then_some(g.texture),
            positions,
            normals,
            uvs,
            triangles,
            skin: Some(Arc::new(Skin {
                skeleton: skeleton.clone(),
                vertices,
            })),
            ..Chunk::default()
        });
    }
    Ok(out)
}

/// The parts of a character of SOCOM 3 in one of its mesh objects, from `start` to the end of `d`: sections of the same
/// blocks one after another, without chains. A bone's number is its place among the nodes after the root.
pub fn ca_chunks(d: &[u8], start: usize, skeleton: &Arc<Skeleton>) -> Vec<Chunk> {
    let word = |at: usize| u32(d, at).unwrap_or(0);
    let is_batch = |at: usize| word(at) == CYCLE && word(at + 4) >> 24 & 0x7F == 0x6D;
    let mut out = Vec::new();
    let mut at = start;
    while at + 8 < d.len() {
        if !is_batch(at) {
            at += 16;
            continue;
        }
        let texture = at.checked_sub(16).map(|t| format!("ca_{:08x}", word(t)));
        // One group after another; the next section's texture comes between, which could pass for commands.
        while is_batch(at) {
            let mut slots: BTreeMap<usize, Vec<Follows>> = BTreeMap::new();
            let (mut triangles, mut uvs) = (Vec::new(), Vec::new());
            let (mut draw, mut next, mut w) = (None, None, at);
            while w + 4 <= d.len() {
                let v = word(w);
                let (command, count) = (v >> 24 & 0x7F, (v >> 16 & 0xFF) as usize);
                let count = if count == 0 { 256 } else { count };
                let size = match command {
                    0x6C => 16,
                    0x6D => 8,
                    0x6E | 0x65 => 4,
                    0x01 | 0x00 | 0x14 | 0x15 => 0,
                    0x17 => {
                        if draw.is_some() {
                            next = Some((w + 4).next_multiple_of(16));
                            break;
                        }
                        0
                    }
                    _ => break,
                };
                if command == 0x01 && v & 0xFFFF == 0x102 && draw.is_none() {
                    draw = Some(w);
                }
                w += 4;
                let Some(data) = d.get(w..w + size * count).filter(|_| size > 0) else {
                    if size > 0 {
                        break;
                    }
                    continue;
                };
                w += data.len();
                let four = data.as_chunks::<4>().0.iter();
                match command {
                    0x6D => {
                        let last = skeleton.bones.len().saturating_sub(1);
                        let bone = usize::try_from(i16_at(data, 4) as i32).unwrap_or(0);
                        let bone = if bone < last { bone + 1 } else { last.min(1) };
                        let many = usize::try_from(i16_at(data, 6) as i32).unwrap_or(0);
                        for v in data.as_chunks::<16>().0.iter().skip(1).take(many) {
                            let three =
                                |k: usize, by: f32| [0, 2, 4].map(|i| i16_at(v, k + i) / by);
                            let slot = (i16_at(v, 6) as i32 / 2).max(0) as usize;
                            slots.entry(slot).or_default().push(Follows {
                                bone,
                                weight: i16_at(v, 14) / ONE,
                                position: three(0, STEPS),
                                normal: three(8, ONE),
                            });
                        }
                    }
                    0x6E => {
                        triangles.extend(four.map(|t| [t[0], t[1], t[2]].map(|v| v as u16 / 3)))
                    }
                    // V is stored below zero, going down.
                    0x65 => uvs.extend(four.map(|t| [i16_at(t, 0) / STEPS, -i16_at(t, 2) / STEPS])),
                    _ => {}
                }
            }
            let (Some(draw), Some(next)) = (draw, next) else {
                break;
            };
            let last = slots.keys().next_back().map_or(0, |s| s + 1);
            let count = last.max(uvs.len());
            uvs.resize(count, [0.; 2]);
            triangles.retain(|t: &[u16; 3]| t.iter().all(|v| (*v as usize) < count));
            let vertices: Vec<Vec<Follows>> = (0..count)
                .map(|slot| {
                    let mut parts = slots.remove(&slot).unwrap_or_default();
                    parts.sort_by(|a, b| b.weight.total_cmp(&a.weight));
                    parts
                })
                .collect();
            let (positions, normals) = vertices
                .iter()
                .map(|v| pose(v, |b| &skeleton.bones[b].world))
                .unzip();
            out.push(Chunk {
                offset: draw,
                matrix: IDENTITY,
                texture: texture.clone(),
                positions,
                normals,
                uvs,
                triangles,
                skin: Some(Arc::new(Skin {
                    skeleton: skeleton.clone(),
                    vertices,
                })),
                ..Chunk::default()
            });
            at = next;
        }
        at = at.next_multiple_of(16).max(at);
        if is_batch(at) {
            // A group that could not be read: on to the next.
            at += 16;
        }
    }
    out
}

/// The bones of a character.
pub fn skeleton(p: &Package, model: &Model) -> Res<Skeleton> {
    if let Some(g) = &p.guest {
        return g
            .skeleton(model)
            .ok_or_else(|| format!("{} is not a character with bones.", model.name));
    }
    let (f, node) = skeleton_node(p, model)?;
    Ok(Skeleton::read(&Scene::new(f.zed()?), node))
}

/// The scene with a character's bones, and the first of them.
pub fn skeleton_node<'a>(p: &'a Package, model: &Model) -> Res<(&'a File, usize)> {
    let name = skeleton_name(&model.name);
    let own = p.find(&model.namespace, Role::Scene);
    let all = p.files().iter().map(|f| &**f);
    own.into_iter()
        .chain(all.filter(|f| f.role == Role::Scene))
        .find_map(|f| Some((f, Scene::new(f.zed().ok()?).find(name)?)))
        .ok_or_else(|| {
            format!(
                "{} has no bones: no scene has the model {name}.",
                model.name
            )
        })
}

// -- edits

/// A character's record, open to be changed.
struct Open {
    z: Zed,
    model: Model,
    start: usize,
    skeleton: Skeleton,
    /// For each bone what brings a place of the model into its space.
    into: Vec<Matrix>,
}

/// A vertex as it is at rest, and its parts.
struct Vertex {
    position: Vec3,
    normal: Vec3,
    stored: Vec<Stored>,
}

/// Which vertices an edit is on: those that all it gives fit.
#[derive(Clone, Default)]
pub struct Only {
    /// The bone a vertex follows most is one of these.
    pub bones: Option<Vec<String>>,
    pub texture: Option<String>,
    pub section: Option<usize>,
}

impl Open {
    fn new(p: &Package, model: &Model) -> Res<Self> {
        let z = p.file(&model.archive)?.zed()?.clone();
        let start = start(&z, model.index)
            .ok_or_else(|| format!("{} is not a character with bones.", model.name))?;
        if !start.is_multiple_of(16) {
            return Err(format!("{}'s chain starts at no tag.", model.name));
        }
        let skeleton = skeleton(p, model)?;
        let into = skeleton.bones.iter().map(|b| inverse(&b.world));
        let into = into
            .collect::<Option<_>>()
            .ok_or("A bone of the character has no size.")?;
        Ok(Self {
            z,
            model: model.clone(),
            start,
            into,
            skeleton,
        })
    }

    fn data(&self) -> &[u8] {
        &self.z.nodes[self.model.index].data
    }

    fn data_mut(&mut self) -> &mut Vec<u8> {
        &mut self.z.nodes[self.model.index].data
    }

    fn groups(&self) -> Res<Vec<Group>> {
        groups(self.data(), self.start, &self.skeleton)
    }

    fn at_rest(&self, stored: &[Stored]) -> (Vec3, Vec3) {
        let parts: Vec<Follows> = stored.iter().map(|s| read(self.data(), s)).collect();
        pose(&parts, |b| &self.skeleton.bones[b].world)
    }

    fn vertices(&self, only: &Only) -> Res<Vec<Vertex>> {
        let mut out = Vec::new();
        let is = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        for g in self.groups()? {
            if only.section.is_some_and(|s| s != g.section)
                || only.texture.as_ref().is_some_and(|t| !is(t, &g.texture))
            {
                continue;
            }
            for stored in g.slots.into_values() {
                let weight = |s: &Stored| read(self.data(), s).weight;
                if stored.iter().map(weight).sum::<f32>() <= 0. {
                    continue;
                }
                let most = stored
                    .iter()
                    .max_by(|a, b| weight(a).total_cmp(&weight(b)).then(b.at.cmp(&a.at)))
                    .map(|s| &self.skeleton.bones[s.bone].name);
                let picked = |all: &Vec<String>| all.iter().any(|b| most.is_some_and(|m| is(b, m)));
                if only.bones.as_ref().is_some_and(|b| !picked(b)) {
                    continue;
                }
                let (position, normal) = self.at_rest(&stored);
                out.push(Vertex {
                    position,
                    normal,
                    stored,
                });
            }
        }
        if out.is_empty() {
            return Err(format!("{} has no vertices like that.", self.model.name));
        }
        Ok(out)
    }

    fn too_far(&self, bone: usize, by: f32) -> String {
        format!(
            "A vertex would be {by:.2} units from {}, and it can follow a bone from up to 7.99.",
            self.skeleton.bones[bone].name
        )
    }

    /// Writes a part's place in its bone's space and its normal.
    fn put(&mut self, s: Stored, position: Vec3, normal: Vec3) -> Res<()> {
        let most = position.iter().fold(0f32, |m, v| m.max(v.abs()));
        if most * STEPS > ONE {
            return Err(self.too_far(s.bone, most));
        }
        let d = self.data_mut();
        for k in 0..3 {
            put_i16(d, s.at + k * 2, position[k] * STEPS);
            put_i16(d, s.at + 8 + k * 2, normal[k] * ONE);
        }
        Ok(())
    }

    /// Writes what the record says beside its data: where the chain is and how many tags it has.
    fn point(&mut self, start: usize, count: usize) {
        let name = format!("{}_START", self.model.name);
        for c in self.z.children(self.model.index) {
            let n = &mut self.z.nodes[c];
            let v = if n.name.eq_ignore_ascii_case(&name) {
                start
            } else if n.name == "ref_count" {
                count
            } else {
                continue;
            };
            if n.data.len() < 4 {
                n.data.resize(4, 0);
            }
            put_u32(&mut n.data, 0, v as u32);
        }
    }

    fn finish(self) -> Changed {
        vec![(self.model.archive, self.z.to_bytes())]
    }
}

/// The middle of the room some of a character's vertices take, at rest.
pub fn middle(p: &Package, model: &Model, only: &Only) -> Res<Vec3> {
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in Open::new(p, model)?.vertices(only)? {
        for k in 0..3 {
            low[k] = low[k].min(v.position[k]);
            high[k] = high[k].max(v.position[k]);
        }
    }
    Ok(std::array::from_fn(|k| (low[k] + high[k]) / 2.))
}

/// Moves vertices at rest by `m`, in the model's space; what they follow stays. Also how many.
pub fn transform(p: &Package, model: &Model, m: &Matrix, only: &Only) -> Res<(Changed, usize)> {
    let back = inverse(m).ok_or("The edit flattens what it moves.")?;
    let mut o = Open::new(p, model)?;
    let vertices = o.vertices(only)?;
    for v in &vertices {
        let by = sub(apply(m, v.position), v.position);
        let normal = unit([0, 4, 8].map(|k| dot([back[k], back[k + 1], back[k + 2]], v.normal)));
        for s in &v.stored {
            let into = o.into[s.bone];
            let place = add(read(o.data(), s).position, apply_direction(&into, by));
            o.put(*s, place, unit(apply_direction(&into, normal)))?;
        }
    }
    Ok((o.finish(), vertices.len()))
}

/// How a bone's part of the body grows about its joint: all over, across the bone, and along it.
#[derive(Clone, Copy)]
pub struct Growth {
    pub scale: f32,
    pub thickness: f32,
    pub length: f32,
}

/// Grows what follows each bone, in the bone's space, so that a vertex that follows several moves by its share of
/// each and no edge shows. Also how many parts of vertices.
pub fn grow(p: &Package, model: &Model, bones: &[(String, Growth)]) -> Res<(Changed, usize)> {
    let mut o = Open::new(p, model)?;
    let mut by = BTreeMap::new();
    for (name, g) in bones {
        if [g.scale, g.thickness, g.length]
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.)
        {
            return Err(format!("How much {name} grows is more than 0."));
        }
        let bone = o.skeleton.followed(name)?;
        by.insert(bone, (*g, o.skeleton.way(bone)));
    }
    let mut parts = 0;
    for s in o.groups()?.iter().flat_map(|g| g.slots.values().flatten()) {
        let Some((g, way)) = by.get(&s.bone) else {
            continue;
        };
        let grown = |v: Vec3, across: f32, along: f32| {
            let on = times(*way, dot(v, *way));
            add(times(sub(v, on), across), times(on, along))
        };
        let (across, along) = (g.scale * g.thickness, g.scale * g.length);
        let f = read(o.data(), s);
        let normal = unit(grown(f.normal, 1. / across, 1. / along));
        o.put(*s, grown(f.position, across, along), normal)?;
        parts += 1;
    }
    if parts == 0 {
        return Err(format!("Nothing of {} follows those bones.", model.name));
    }
    Ok((o.finish(), parts))
}

/// How much a vertex is to follow its bones, in any measure.
pub struct Weights {
    /// The draw block of its group, and its slot.
    pub group: usize,
    pub vertex: usize,
    pub weights: Vec<(String, f32)>,
}

#[derive(Default)]
pub struct Weighted {
    pub changed: Changed,
    pub vertices: usize,
    /// The vertices asked to follow a bone their group does not have for them; that share went to the others.
    pub dropped: usize,
    pub bones: Vec<String>,
}

/// Sets what vertices follow, of the bones each has a part for. The character at rest stays as it is.
pub fn set_weights(p: &Package, model: &Model, all: &[Weights]) -> Res<Weighted> {
    let mut o = Open::new(p, model)?;
    let mut out = Weighted::default();
    let groups: BTreeMap<usize, Group> = o.groups()?.into_iter().map(|g| (g.draw, g)).collect();
    for e in all {
        let stored = groups
            .get(&e.group)
            .and_then(|g| g.slots.get(&e.vertex))
            .ok_or_else(|| {
                format!(
                    "{} has no vertex {} in the part at {}.",
                    model.name, e.vertex, e.group
                )
            })?;
        let (position, normal) = o.at_rest(stored);
        let name = |s: &Stored| o.skeleton.bones[s.bone].name.as_str();
        let mut lost = false;
        for (bone, _) in e.weights.iter().filter(|w| w.1 > 0.) {
            if !stored.iter().any(|s| name(s).eq_ignore_ascii_case(bone)) {
                lost = true;
                if !out.bones.iter().any(|b| b.eq_ignore_ascii_case(bone)) {
                    out.bones.push(bone.clone());
                }
            }
        }
        out.dropped += lost as usize;
        let want: Vec<f32> = stored
            .iter()
            .map(|s| {
                let own = e.weights.iter().find(|w| w.0.eq_ignore_ascii_case(name(s)));
                own.map_or(0., |w| if w.1.is_finite() { w.1.max(0.) } else { 0. })
            })
            .collect();
        let Some(new) = shares(&want) else {
            let have: Vec<&str> = stored.iter().map(name).collect();
            return Err(format!(
                "Vertex {} of the part at {} would follow nothing: it can follow {}.",
                e.vertex,
                e.group,
                have.join(", ")
            ));
        };
        for (s, w) in stored.iter().zip(new) {
            let into = o.into[s.bone];
            let mut place = apply(&into, position);
            if w == 0 {
                place = place.map(|v| v.clamp(-7.99, 7.99));
            }
            o.put(*s, place, unit(apply_direction(&into, normal)))?;
            put(o.data_mut(), s.at + 14, &(w as i16).to_le_bytes());
        }
        out.vertices += 1;
    }
    out.changed = o.finish();
    Ok(out)
}

/// Weights as they are stored: they add up to one exactly, the largest taking what rounding leaves.
fn shares(want: &[f32]) -> Option<Vec<i32>> {
    let total: f32 = want.iter().sum();
    if total <= 0. {
        return None;
    }
    let mut out: Vec<i32> = want
        .iter()
        .map(|w| (w / total * ONE).round_ties_even() as i32)
        .collect();
    let most = (0..want.len())
        .rev()
        .max_by(|a, b| want[*a].total_cmp(&want[*b]))?;
    out[most] += ONE as i32 - out.iter().sum::<i32>();
    Some(out)
}

/// The sections drawn with one texture, drawn with another.
pub fn retexture(
    p: &Package,
    model: &Model,
    from: &str,
    to: &str,
    visual: Option<&str>,
) -> Res<Changed> {
    let to = section_texture(p, to)?;
    let mut o = Open::new(p, model)?;
    let sections = tags(o.data(), o.start)?.into_iter().filter(is_section);
    let fields: Vec<usize> = sections
        .enumerate()
        .filter(|(i, _)| visual.is_none_or(|v| v == format!("section{i}")))
        .map(|(_, t)| t[1] as usize)
        .filter(|at| name_at(o.data(), *at).eq_ignore_ascii_case(from))
        .collect();
    if fields.is_empty() {
        return Err(format!("{} draws nothing with {from}.", model.name));
    }
    for at in fields {
        let field = o.data_mut().get_mut(at..at + 16);
        let field = field.ok_or("A section of the character has no name.")?;
        field.fill(0);
        put(field, 0, &to);
    }
    Ok(o.finish())
}

fn section_texture(p: &Package, name: &str) -> Res<Vec<u8>> {
    if !p.has_texture(name) {
        return Err(format!("The package has no texture {name}."));
    }
    let bytes = to_latin1(name);
    if bytes.len() > 15 {
        return Err(format!(
            "{name} is too long: a character's texture has at most 15 characters."
        ));
    }
    Ok(bytes)
}

/// Takes sections out of what is drawn, by their texture or by number; their blocks stay. Also which.
pub fn remove_sections(p: &Package, model: &Model, only: &Only) -> Res<(Changed, Vec<usize>)> {
    if only.texture.is_some() == only.section.is_some() {
        return Err("This edit needs \"texture\" or \"section\", not both.".into());
    }
    let mut o = Open::new(p, model)?;
    let all = tags(o.data(), o.start)?;
    let names: Vec<String> = all
        .iter()
        .filter(|t| is_section(t))
        .map(|t| name_at(o.data(), t[1] as usize))
        .collect();
    let is = |t: &String, name: &String| t.trim().eq_ignore_ascii_case(name);
    let picked: Vec<usize> = (0..names.len())
        .filter(|i| match &only.texture {
            Some(t) => is(t, &names[*i]),
            None => only.section == Some(*i),
        })
        .collect();
    if picked.is_empty() {
        return Err(format!(
            "{} has no such section. Its sections draw with {}.",
            model.name,
            names.join(", ")
        ));
    }
    if picked.len() == names.len() {
        return Err(format!("That would take all of {} away.", model.name));
    }
    let mut section = None;
    let kept: Vec<[u32; 4]> = all
        .into_iter()
        .filter(|t| {
            if is_section(t) {
                section = Some(section.map_or(0, |s| s + 1));
            }
            section.is_none_or(|s| !picked.contains(&s))
        })
        .collect();
    let start = o.start;
    o.write_chain(start, &kept)?;
    Ok((o.finish(), picked))
}

impl Open {
    /// Writes the chain at `at`, where the data then ends.
    fn write_chain(&mut self, at: usize, tags: &[[u32; 4]]) -> Res<()> {
        if tags.len() > 0xFFFF {
            return Err(format!("{} would have too many parts.", self.model.name));
        }
        let mut first = slice(self.data(), self.start, 16)?.to_vec();
        let word = u32(&first, 0)?;
        put_u32(&mut first, 0, word & 0xFFFF_0000 | tags.len() as u32);
        let d = self.data_mut();
        d.truncate(at);
        d.extend(first);
        d.extend(tags.iter().flatten().flat_map(|w| w.to_le_bytes()));
        self.point(at, tags.len());
        Ok(())
    }
}

/// What was added to a character.
#[derive(Debug, Default)]
pub struct Added {
    pub changed: Changed,
    pub bones: Vec<String>,
    pub groups: usize,
}

/// Adds a mesh, in the model's space at rest, as a section of its own. With a bone it moves with that; without, each
/// vertex follows what the nearest vertex of the body does, so that it bends with what is under it.
pub fn add_mesh(
    p: &Package,
    model: &Model,
    bone: Option<&str>,
    texture: &str,
    mesh: &Mesh,
) -> Res<Added> {
    let name = section_texture(p, texture)?;
    if mesh.triangles.is_empty() {
        return Err("The mesh has no triangles.".into());
    }
    let mut o = Open::new(p, model)?;
    let mut tags = tags(o.data(), o.start)?;
    let registers = registers(o.data(), &tags).ok_or_else(|| {
        format!(
            "{} draws nothing yet that a new part could be like.",
            model.name
        )
    })?;
    let follows: Vec<Vec<(usize, i32)>> = match bone {
        Some(b) => vec![vec![(o.skeleton.followed(b)?, ONE as i32)]; mesh.positions.len()],
        None => o.like_body(&mesh.positions)?,
    };
    let start = o.start;
    let mut new = o.data()[..start].to_vec();
    let mut out = Added::default();
    tags.push([0x1006_0000, start as u32, 0, 0]);
    new.extend(name);
    new.resize(start + 16, 0);
    for (vertices, triangles) in split(&mesh.triangles, GROUP) {
        // A block for each bone, the one most vertices follow first: it has every slot, the others only their own.
        let mut counts: Vec<(usize, usize)> = Vec::new();
        for (b, _) in vertices.iter().flat_map(|v| &follows[*v as usize]) {
            match counts.iter_mut().find(|c| c.0 == *b) {
                Some(c) => c.1 += 1,
                None => counts.push((*b, 1)),
            }
        }
        counts.sort_by_key(|c| std::cmp::Reverse(c.1));
        for (k, (bone, _)) in counts.iter().enumerate() {
            let into = o.into[*bone];
            let mut entries = Vec::new();
            for (slot, v) in vertices.iter().enumerate() {
                let v = *v as usize;
                let own = follows[v].iter().filter(|f| f.0 == *bone);
                let weight: i32 = own.map(|f| f.1).sum();
                if weight == 0 && k > 0 {
                    continue;
                }
                let place = apply(&into, mesh.positions[v]);
                let far = place.iter().fold(0f32, |m, v| m.max(v.abs()));
                if weight > 0 && far * STEPS > ONE {
                    return Err(o.too_far(*bone, far));
                }
                let normal = unit(apply_direction(&into, mesh.normals[v]));
                entries.push((slot, place, normal, weight as f32));
            }
            let flags = match k {
                0 if counts.len() == 1 => 6,
                0 => 2,
                k if k + 1 == counts.len() => 5,
                _ => 1,
            };
            let id = o.skeleton.bones[*bone].id.expect("a followed bone has one");
            let block = vertex_block(flags, id, triangles.len(), &entries);
            tags.push([0x3009_0004, id as u32, CYCLE, SEND_MATRIX]);
            tags.push([
                0x300A_0000 | (block.len() / 16) as u32,
                new.len() as u32,
                id as u32,
                entries.len() as u32,
            ]);
            new.extend(block);
            let name = &o.skeleton.bones[*bone].name;
            if !out.bones.contains(name) {
                out.bones.push(name.clone());
            }
        }
        let uvs: Vec<[f32; 2]> = vertices.iter().map(|v| mesh.uvs[*v as usize]).collect();
        let block = draw_block(&registers, &triangles, &uvs);
        tags.push([
            0x300B_0000 | (block.len() / 16) as u32,
            new.len() as u32,
            2 * counts.len() as u32,
            0,
        ]);
        new.extend(block);
        out.groups += 1;
    }
    // The chain moves behind what was added.
    let at = new.len();
    let first = slice(o.data(), start, 16)?.to_vec();
    new.extend(first);
    *o.data_mut() = new;
    o.start = at;
    o.write_chain(at, &tags)?;
    out.changed = o.finish();
    Ok(out)
}

impl Open {
    /// For each place what the nearest vertex of the body follows, and how much.
    fn like_body(&self, places: &[Vec3]) -> Res<Vec<Vec<(usize, i32)>>> {
        let body = self.vertices(&Only::default())?;
        let nearest = |p: &Vec3| {
            let far = |v: &&Vertex| dot(sub(v.position, *p), sub(v.position, *p));
            body.iter().min_by(|a, b| far(a).total_cmp(&far(b)))
        };
        let one = |p: &Vec3| {
            let mut sums: Vec<(usize, f32)> = Vec::new();
            for f in nearest(p)?.stored.iter().map(|s| read(self.data(), s)) {
                match sums.iter_mut().find(|s| s.0 == f.bone) {
                    Some(s) => s.1 += f.weight,
                    None => sums.push((f.bone, f.weight)),
                }
            }
            sums.retain(|s| s.1 > 0. && self.skeleton.bones[s.0].id.is_some());
            sums.sort_by(|a, b| b.1.total_cmp(&a.1));
            sums.truncate(BONES);
            let shares = shares(&sums.iter().map(|s| s.1).collect::<Vec<_>>())?;
            let all = sums.iter().map(|s| s.0).zip(shares);
            Some(all.filter(|s| s.1 > 0).collect())
        };
        places
            .iter()
            .map(|p| one(p).ok_or_else(|| "The body near it follows no bone.".to_owned()))
            .collect()
    }
}

/// Triangles in groups that fit the vector unit, with at most so many vertices and triangles, each with its own
/// vertices.
pub fn split(
    triangles: &[[u32; 3]],
    [most_vertices, most_triangles]: [usize; 2],
) -> Vec<(Vec<u32>, Vec<[u8; 3]>)> {
    let mut out: Vec<(Vec<u32>, Vec<[u8; 3]>)> = vec![Default::default()];
    for t in triangles {
        let (vertices, own) = out.last_mut().expect("there is one");
        let mut fresh: Vec<u32> = t
            .iter()
            .copied()
            .filter(|v| !vertices.contains(v))
            .collect();
        fresh.sort_unstable();
        fresh.dedup();
        if vertices.len() + fresh.len() > most_vertices || own.len() == most_triangles {
            out.push(Default::default());
        }
        let (vertices, own) = out.last_mut().expect("there is one");
        own.push(t.map(|v| {
            let at = vertices.iter().position(|o| *o == v);
            at.unwrap_or_else(|| {
                vertices.push(v);
                vertices.len() - 1
            }) as u8
        }));
    }
    out
}

fn words(out: &mut Vec<u8>, all: &[u32]) {
    out.extend(all.iter().flat_map(|w| w.to_le_bytes()));
}

fn close(mut block: Vec<u8>) -> Vec<u8> {
    words(&mut block, &[RUN]);
    block.resize(block.len().next_multiple_of(16), 0);
    block
}

/// `entries`: the slot, the place and normal in the bone's space, and the weight.
pub fn vertex_block(
    flags: u16,
    bone: i32,
    triangles: usize,
    entries: &[(usize, Vec3, Vec3, f32)],
) -> Vec<u8> {
    let mut b = Vec::new();
    let quads = 1 + 2 * entries.len() as u32;
    words(&mut b, &[CYCLE, 0x6D00_8004 | (quads & 0xFF) << 16]);
    for v in [flags, triangles as u16, bone as u16, entries.len() as u16] {
        b.extend(v.to_le_bytes());
    }
    for (slot, place, normal, weight) in entries {
        let at = b.len();
        b.resize(at + 16, 0);
        for k in 0..3 {
            put_i16(&mut b, at + k * 2, place[k] * STEPS);
            put_i16(&mut b, at + 8 + k * 2, normal[k] * ONE);
        }
        put_i16(&mut b, at + 6, *slot as f32 * 2.);
        put_i16(&mut b, at + 14, *weight);
    }
    close(b)
}

pub fn draw_block(registers: &[u8; 64], triangles: &[[u8; 3]], uvs: &[[f32; 2]]) -> Vec<u8> {
    let (n, count) = (uvs.len() as u32, triangles.len() as u32);
    let at = 3 * n + 4;
    let mut b = Vec::new();
    words(&mut b, &[0x0100_0102, 0x6E00_C000 | count << 16 | at]);
    b.extend(
        triangles
            .iter()
            .flat_map(|t| [t[0] * 3, t[1] * 3, t[2] * 3, 3]),
    );
    words(&mut b, &[CYCLE, SEND_MATRIX]);
    let mut r = *registers;
    let loops = u32(&r, 16).unwrap_or_default();
    for (at, v) in [
        (16, loops & !0x7FFF | n),
        (32, at),
        (36, 0),
        (40, n),
        (44, count),
    ] {
        put_u32(&mut r, at, v);
    }
    b.extend(r);
    words(&mut b, &[0x0100_0103, 0x6500_8005 | n << 16]);
    for uv in uvs {
        let from = b.len();
        b.resize(from + 4, 0);
        put_i16(&mut b, from, uv[0] * STEPS);
        put_i16(&mut b, from + 2, uv[1] * STEPS);
    }
    close(b)
}

/// The registers the first draw block sends, which a new one's are made from.
fn registers(d: &[u8], tags: &[[u32; 4]]) -> Option<[u8; 64]> {
    tags.iter()
        .filter(|t| t[0] >> 28 & 7 == 3 && t[0] >> 16 & 0x3FF == 0x0B)
        .filter_map(|t| slice(d, t[1] as usize, (t[0] & 0xFFFF) as usize * 16).ok())
        .find_map(|block| {
            let all = unpacks(block);
            let (.., from) = all.iter().find(|u| u.0 == 0x6C && u.1 == 4)?;
            from.first_chunk().copied()
        })
}

/// A mesh moved out of the body: every vertex nearer to the surface under it than `offset`, or behind it, goes out to
/// that; what of its piece is within `reach` goes with it, less the farther it is, so that a pouch moves whole and a
/// band follows the ribs. Also how many vertices moved and the farthest.
pub fn conform(
    p: &Package,
    model: &Model,
    mesh: &Mesh,
    offset: f32,
    reach: f32,
) -> Res<(Mesh, usize, f32)> {
    let body = Open::new(p, model)?.vertices(&Only::default())?;
    let pieces = pieces(mesh);
    let mut places = mesh.positions.clone();
    // The first round takes pieces along; the others settle what their new place still leaves under the surface.
    for round in 0..4 {
        let need: Vec<(f32, Vec3)> = places
            .iter()
            .map(|p| clearance(&body, *p, offset))
            .collect();
        let pushed: Vec<usize> = (0..places.len()).filter(|i| need[*i].0 > 1e-4).collect();
        if pushed.is_empty() {
            break;
        }
        places = (0..places.len())
            .map(|i| {
                let (mut by, mut way) = need[i];
                let along = if reach > 0. && round == 0 {
                    &*pushed
                } else {
                    &[]
                };
                for j in along {
                    if *j == i || pieces[*j] != pieces[i] {
                        continue;
                    }
                    let far = length(sub(places[*j], places[i]));
                    let carried = need[*j].0 * (1. - far / reach);
                    if far < reach && carried > by {
                        (by, way) = (carried, need[*j].1);
                    }
                }
                add(places[i], times(way, by))
            })
            .collect();
    }
    let moves = places
        .iter()
        .zip(&mesh.positions)
        .map(|(a, b)| length(sub(*a, *b)))
        .filter(|far| *far > 1e-5);
    let (count, most) = moves.fold((0, 0f32), |(n, most), far| (n + 1, most.max(far)));
    let mut out = mesh.clone();
    out.positions = places;
    Ok((out, count, most))
}

/// How far a place has to go to be `offset` above the surface under it, and which way that is. The surface is the
/// plane of the nearest four vertices, which is steadier than one's normal.
fn clearance(body: &[Vertex], place: Vec3, offset: f32) -> (f32, Vec3) {
    let mut near: [(f32, Option<&Vertex>); 4] = [(f32::MAX, None); 4];
    for v in body {
        let by = sub(v.position, place);
        let far = dot(by, by);
        if far < near[3].0 {
            let at = near.iter().position(|n| far < n.0).unwrap_or(3);
            near[at..].rotate_right(1);
            near[at] = (far, Some(v));
        }
    }
    let (mut at, mut normal, mut total) = ([0.; 3], [0.; 3], 0.);
    for (far, v) in near {
        let Some(v) = v else { continue };
        let weight = 1. / (far.sqrt() + 1e-3);
        at = add(at, times(v.position, weight));
        normal = add(normal, times(v.normal, weight));
        total += weight;
    }
    let normal = unit(normal);
    let above = dot(sub(place, times(at, 1. / total)), normal);
    ((offset - above).max(0.), normal)
}

/// For each vertex a number of the piece it is of: what triangles and shared places join.
fn pieces(mesh: &Mesh) -> Vec<usize> {
    let (places, count) = crate::mesh::weld(&mesh.positions);
    let mut above: Vec<usize> = (0..count).collect();
    fn top(above: &mut [usize], mut i: usize) -> usize {
        while above[i] != i {
            above[i] = above[above[i]];
            i = above[i];
        }
        i
    }
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|v| top(&mut above, places[v as usize]));
        above[b] = a;
        let c = top(&mut above, c);
        let a = top(&mut above, a);
        above[c] = a;
    }
    places.iter().map(|p| top(&mut above, *p)).collect()
}

// -- what edits did

/// The lengths of an edge, against what it was, that show a seam or a fold.
const STRETCHED: f32 = 1.4;
const FOLDED: f32 = 0.6;
/// What is added floats when it is farther than this from the body; a backpack stands out about 2.
const FLOATS: f32 = 2.5;
/// How many times the body's triangles what is added can have: every player in view draws them.
const HEAVY: f32 = 2.;

pub struct Spot {
    pub bone: String,
    pub ratio: f32,
    pub at: Vec3,
}

#[derive(Default)]
pub struct Report {
    pub moved: usize,
    pub stretch: f32,
    pub fold: f32,
    /// The worst edge near each bone, the worst first.
    pub spots: Vec<Spot>,
    pub bad_weights: usize,
    pub textures: Vec<String>,
    pub added: usize,
    pub gap: f32,
    pub body_triangles: usize,
    pub added_triangles: usize,
    pub warnings: Vec<String>,
}

/// A character against what it was before the edits. A part is known by its draw block, which edits leave where it
/// is, so one that is only there now was added.
pub fn check(before: &[Chunk], after: &[Chunk]) -> Report {
    let mut r = Report {
        stretch: 1.,
        fold: 1.,
        ..Report::default()
    };
    let bad = |ratio: f32| ratio.max(1. / ratio.max(1e-6));
    let mut worst: BTreeMap<String, Spot> = BTreeMap::new();
    let mut body: Vec<Vec3> = Vec::new();
    let mut added: Vec<&Chunk> = Vec::new();
    for c in after {
        let skin = c.skin.as_deref();
        let sums = skin.iter().flat_map(|s| &s.vertices);
        let sums = sums.map(|v| v.iter().map(|f| f.weight).sum::<f32>());
        r.bad_weights += sums.filter(|s| (s - 1.).abs() > 0.02).count();
        let old = before
            .iter()
            .find(|b| b.offset == c.offset && b.positions.len() == c.positions.len());
        let Some(old) = old else {
            r.added_triangles += c.triangles.len();
            added.push(c);
            continue;
        };
        r.body_triangles += c.triangles.len();
        body.extend(&c.positions);
        let far = |(a, b): (&Vec3, &Vec3)| length(sub(*a, *b));
        let moves = old.positions.iter().zip(&c.positions).map(far);
        r.moved += moves.filter(|m| *m > 1e-3).count();
        for t in &c.triangles {
            for e in 0..3 {
                let (a, b) = (t[e] as usize, t[(e + 1) % 3] as usize);
                let was = length(sub(old.positions[a], old.positions[b]));
                if was < 0.05 {
                    continue;
                }
                let ratio = length(sub(c.positions[a], c.positions[b])) / was;
                r.stretch = r.stretch.max(ratio);
                r.fold = r.fold.min(ratio);
                if (FOLDED..=STRETCHED).contains(&ratio) {
                    continue;
                }
                let bone = skin.map_or("?", |s| s.most(a)).to_owned();
                if worst.get(&bone).is_none_or(|s| bad(ratio) > bad(s.ratio)) {
                    let at = times(add(c.positions[a], c.positions[b]), 0.5);
                    worst.insert(bone.clone(), Spot { bone, ratio, at });
                }
            }
        }
    }
    r.spots = worst.into_values().collect();
    r.spots
        .sort_by(|a, b| bad(b.ratio).total_cmp(&bad(a.ratio)));
    for c in added {
        r.added += c.positions.len();
        let texture = c.texture.iter().find(|t| !r.textures.contains(t)).cloned();
        r.textures.extend(texture);
        for p in c.positions.iter().filter(|_| !body.is_empty()) {
            let near = body.iter().map(|b| dot(sub(*b, *p), sub(*b, *p)));
            r.gap = r.gap.max(near.fold(f32::MAX, f32::min).sqrt());
        }
    }
    for s in &r.spots {
        let what = if s.ratio > 1. { "stretched" } else { "folded" };
        let [x, y, z] = s.at;
        r.warnings.push(format!(
            "The surface is {what} {:.2} times near {} at [{x:.1}, {y:.1}, {z:.1}], a seam or a kink. To reshape a part of the body, scaleBones with a thickness leaves no edge.",
            s.ratio, s.bone
        ));
    }
    if r.bad_weights > 0 {
        r.warnings.push(format!(
            "The weights of {} vertices do not add up to 1.",
            r.bad_weights
        ));
    }
    if r.gap > FLOATS {
        r.warnings.push(format!(
            "What was added is up to {:.1} units from the body, so it may float.",
            r.gap
        ));
    }
    let share = r.added_triangles as f32 / r.body_triangles.max(1) as f32;
    if r.body_triangles > 0 && share > HEAVY {
        r.warnings.push(format!(
            "What was added has {} triangles, {share:.1} times the body's. Keep rounding for the pieces that show.",
            r.added_triangles
        ));
    }
    r
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    //! A character made here: a post with a hip and a head joint, and an arm.

    use super::*;

    pub const BONES: [(&str, i32, Option<usize>, Vec3); 4] = [
        ("man", -1, None, [0.; 3]),
        ("hips", 3, Some(0), [0., 4., 0.]),
        ("head", 5, Some(1), [0., 4., 0.]),
        ("larm", 9, Some(1), [1., 3., 0.]),
    ];

    /// The record's data and where its chain starts.
    pub fn mesh() -> (Vec<u8>, usize) {
        let mut d = vec![0; 16];
        put(&mut d, 0, b"wood.tif");
        let mut tags = vec![[0x1006_0000, 0, 0, 0]];
        // Rings at the feet, the waist and the top; the waist follows both bones.
        let ring = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]];
        let (mut hips, mut head) = (Vec::new(), Vec::new());
        for (row, (y, up)) in [(0., 0.), (6., 0.5), (10., 1.)].into_iter().enumerate() {
            for (k, [x, z]) in ring.into_iter().enumerate() {
                let (slot, n) = (row * 4 + k, unit([x, 0., z]));
                hips.push((slot, [x, y - 4., z], n, ONE * (1. - up)));
                if up > 0. {
                    head.push((slot, [x, y - 8., z], n, ONE * up));
                }
            }
        }
        let mut triangles = Vec::new();
        for row in 0..2u8 {
            for k in 0..4u8 {
                let [a, b] = [row * 4 + k, row * 4 + (k + 1) % 4];
                triangles.extend([[a, a + 4, b], [b, a + 4, b + 4]]);
            }
        }
        for (flags, id, entries) in [(2, 3, hips), (5, 5, head)] {
            let block = vertex_block(flags, id, triangles.len(), &entries);
            tags.push([0x3009_0004, id as u32, CYCLE, SEND_MATRIX]);
            let len = (block.len() / 16) as u32;
            tags.push([
                0x300A_0000 | len,
                d.len() as u32,
                id as u32,
                entries.len() as u32,
            ]);
            d.extend(block);
        }
        let uvs: Vec<[f32; 2]> = (0..12)
            .map(|i| [(i % 4) as f32 / 4., (i / 4) as f32 / 2.])
            .collect();
        let block = draw_block(&[7; 64], &triangles, &uvs);
        tags.push([
            0x300B_0000 | (block.len() / 16) as u32,
            d.len() as u32,
            4,
            0,
        ]);
        d.extend(block);
        let start = d.len();
        words(&mut d, &[0x7000_0000 | tags.len() as u32, 0, 0, 0]);
        words(&mut d, tags.as_flattened());
        (d, start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    fn open(name: &str) -> (Folder, Package) {
        let dir = Folder::new(name);
        let p = Package::open(&dir.people()).unwrap();
        (dir, p)
    }

    fn man(p: &Package) -> &Model {
        p.models().iter().find(|m| m.name == "MESH_man").unwrap()
    }

    fn with(p: &Package, changed: Changed) -> Package {
        let mut p = p.clone();
        for (name, d) in changed {
            p.replace(&name, d.into()).unwrap();
        }
        p
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        length(sub(a, b)) < 0.002
    }

    #[test]
    fn a_character_is_read_at_rest() {
        let (_dir, p) = open("character-read");
        let mesh = p.mesh(man(&p)).unwrap();
        assert_eq!(mesh.len(), 1);
        let c = &mesh[0];
        assert_eq!((c.positions.len(), c.triangles.len()), (12, 16));
        assert_eq!(c.texture.as_deref(), Some("wood.tif"));
        for (v, y) in [(0, 0.), (4, 6.), (8, 10.)] {
            assert!(near(c.positions[v], [-1., y, -1.]), "{:?}", c.positions[v]);
        }
        assert_eq!(c.uvs[5], [0.25, 0.5]);
        let skin = c.skin.as_ref().unwrap();
        assert_eq!(skin.vertices[4].len(), 2);
        assert_eq!((skin.most(0), skin.most(8)), ("hips", "head"));
        // The head turned a quarter about X takes the top with it and the waist halfway.
        let mut worlds: Vec<Matrix> = skin.skeleton.bones.iter().map(|b| b.world).collect();
        worlds[2] = multiply(&worlds[2], &crate::matrix::turn([1., 0., 0.], 90.));
        assert!(near(skin.pose(8, &worlds).0, [-1., 9., 2.]));
        assert!(near(skin.pose(4, &worlds).0, [-1., 7.5, -1.5]));
    }

    #[test]
    fn a_body_is_moved_and_grown() {
        let (_dir, p) = open("character-grow");
        let m = man(&p);
        let only = Only {
            bones: Some(vec!["HEAD".into()]),
            ..Only::default()
        };
        // Half the waist's vertices follow both alike; the first bone counts then.
        assert!(near(middle(&p, m, &only).unwrap(), [0., 10., 0.]));
        let up = crate::matrix::compose([0., 1., 0.], 0., 1.);
        let (changed, count) = transform(&p, m, &up, &only).unwrap();
        assert_eq!(count, 4);
        let q = with(&p, changed);
        let c = &q.mesh(man(&q)).unwrap()[0];
        assert!(near(c.positions[8], [-1., 11., -1.]) && near(c.positions[4], [-1., 6., -1.]));

        let wide = Growth {
            scale: 1.,
            thickness: 1.5,
            length: 1.,
        };
        let (changed, _) = grow(&p, m, &[("head".into(), wide)]).unwrap();
        let q = with(&p, changed);
        let c = &q.mesh(man(&q)).unwrap()[0];
        assert!(near(c.positions[8], [-1.5, 10., -1.5]));
        assert!(near(c.positions[4], [-1.25, 6., -1.25]));
        assert!(near(c.positions[0], [-1., 0., -1.]));
        let r = check(&p.mesh(m).unwrap(), std::slice::from_ref(c));
        assert_eq!((r.moved, r.spots.len()), (8, 1));
        for (bone, scale) in [("man", 2.), ("head", 0.), ("head", 20.), ("larm", 2.)] {
            let g = Growth { scale, ..wide };
            assert!(grow(&p, m, &[(bone.into(), g)]).is_err());
        }
    }

    #[test]
    fn weights_change_what_a_vertex_follows_and_not_where_it_is() {
        let (_dir, p) = open("character-weights");
        let m = man(&p);
        let before = p.mesh(m).unwrap().remove(0);
        let to = |vertex, weights: &[(&str, f32)]| Weights {
            group: before.offset,
            vertex,
            weights: weights.iter().map(|(b, w)| (b.to_string(), *w)).collect(),
        };
        let all = [
            to(4, &[("hips", 3.), ("head", 1.)]),
            to(5, &[("head", 1.), ("larm", 1.)]),
        ];
        let w = set_weights(&p, m, &all).unwrap();
        assert_eq!(
            (w.vertices, w.dropped, w.bones),
            (2, 1, vec!["larm".into()])
        );
        let q = with(&p, w.changed);
        let c = &q.mesh(man(&q)).unwrap()[0];
        for (a, b) in c.positions.iter().zip(&before.positions) {
            assert!(near(*a, *b));
        }
        let skin = c.skin.as_ref().unwrap();
        assert!((skin.vertices[4][0].weight - 0.75).abs() < 1e-3 && skin.most(4) == "hips");
        assert_eq!(skin.most(5), "head");
        assert!(set_weights(&p, m, &[to(4, &[("larm", 1.)])]).is_err());
        assert!(set_weights(&p, m, &[to(40, &[("hips", 1.)])]).is_err());
    }

    #[test]
    fn gear_is_added_fitted_and_taken_off() {
        let (_dir, p) = open("character-gear");
        let m = man(&p);
        let before = p.mesh(m).unwrap();
        let mut belt = crate::mesh::obj::primitive("cube", 2.2, [0., 6., 0.]).unwrap();
        belt.fill();
        // Nearer to the body than it is to be, so it is moved out.
        let (fitted, moved, most) = conform(&p, m, &belt, 2., 0.5).unwrap();
        assert!(moved > 0 && most > 0.05 && fitted.positions != belt.positions);

        let a = add_mesh(&p, m, None, "wood.tif", &belt).unwrap();
        assert_eq!(a.groups, 1);
        assert_eq!(a.bones.len(), 2);
        let q = with(&p, a.changed);
        let after = q.mesh(man(&q)).unwrap();
        assert_eq!((after.len(), after[1].visual.as_str()), (2, "section1"));
        assert_eq!(after[0].positions, before[0].positions);
        for (v, p) in after[1].positions.iter().enumerate() {
            let from = belt.positions.iter().any(|b| near(*b, *p));
            assert!(from, "{v}: {p:?}");
        }
        let r = check(&before, &after);
        assert_eq!((r.added_triangles, r.bad_weights, r.moved), (12, 0, 0));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);

        let hat = add_mesh(&q, man(&q), Some("head"), "wood.tif", &belt).unwrap();
        assert_eq!(hat.bones, ["head"]);
        let q = with(&q, hat.changed);
        assert_eq!(q.mesh(man(&q)).unwrap().len(), 3);
        let only = Only {
            section: Some(1),
            ..Only::default()
        };
        let (changed, removed) = remove_sections(&q, man(&q), &only).unwrap();
        assert_eq!(removed, [1]);
        let q = with(&q, changed);
        let left = q.mesh(man(&q)).unwrap();
        assert_eq!(left.len(), 2);
        assert_eq!(left[1].skin.as_ref().unwrap().most(0), "head");
        let all = Only {
            texture: Some("wood.tif".into()),
            ..Only::default()
        };
        assert!(remove_sections(&q, man(&q), &all).is_err());
        belt.positions[0][1] = 90.;
        assert!(add_mesh(&p, m, Some("head"), "wood.tif", &belt).is_err());
        assert!(add_mesh(&p, m, Some("tail"), "wood.tif", &belt).is_err());
        assert!(add_mesh(&p, m, None, "none.tif", &belt).is_err());
    }

    #[test]
    fn many_triangles_are_split_into_groups_that_fit() {
        let grid: Vec<[u32; 3]> = (0..400).map(|i| [i, i + 1, i + 2]).collect();
        let all = split(&grid, GROUP);
        assert_eq!(all.iter().map(|g| g.1.len()).sum::<usize>(), 400);
        for (v, t) in &all {
            assert!(v.len() <= GROUP[0] && t.len() <= GROUP[1] && !t.is_empty());
        }
    }

    #[test]
    fn damaged_characters_are_errors() {
        let (d, start) = sample::mesh();
        let skeleton = Arc::new(Skeleton {
            bones: vec![Bone {
                name: "a".into(),
                id: Some(3),
                parent: None,
                local: IDENTITY,
                world: IDENTITY,
            }],
        });
        for len in 0..d.len() {
            let _ = chunks(&d[..len], start.min(len), &skeleton);
        }
        for at in 0..d.len() {
            let mut d = d.clone();
            d[at] = 0xFF;
            let _ = chunks(&d, start, &skeleton);
        }
        assert_eq!(low_name("MESH_a_LO"), "MESH_a_1_LO");
        assert_eq!(low_name("MESH_b"), "MESH_b_1");
    }
}
