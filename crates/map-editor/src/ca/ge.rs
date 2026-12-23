//! What the PSP's games keep for its graphics chip, the GE, in place of the PS2's: batches of vertices drawn by lists
//! of commands or as one shape, and textures whose rows are swizzled. Fireteam Bravo 2 and the first one differ in
//! where a batch has what.

use std::{collections::HashMap, sync::Arc};

use crate::{
    Res,
    bytes::{f32, u16, u32},
    matrix::{IDENTITY, Matrix, apply, apply_direction, inverse},
    mesh::unit,
    zipper::{
        character::{Follows, Skeleton, Skin},
        model::Chunk,
        texture::{Form, Header, Texture},
    },
};

use super::library::{Library, Scattered, texture_name};

const STATIC: u32 = 0x0094_5EA4;
/// Its vertices follow bones.
const SKINNED: u32 = 0x0090_C640;
/// Of the first Fireteam Bravo, with bones or without.
const FIRST: u32 = 0x0085_66A8;

pub fn is_mesh(kind: u32) -> bool {
    [STATIC, SKINNED, FIRST].contains(&kind)
}

// -- textures

struct Record {
    form: Form,
    kind: u32,
    width: usize,
    height: usize,
    /// Bytes from a row to the next.
    stride: usize,
    pixels: usize,
    colors: usize,
    /// Colours of 32 bits, else of 16.
    wide: bool,
    /// Colours of 16 bits with one for alpha.
    marked: bool,
}

const DXT1: u32 = 8;

fn record(l: &Library, r: usize) -> Res<Record> {
    let kind = l.u32(r + 0x10);
    let form = match kind {
        0..=2 => Form::Rgba16,
        3 => Form::Rgba32,
        4 | DXT1 => Form::Index4,
        5 => Form::Index8,
        _ => return Err(format!("The texture is of an unknown kind, {kind}.")),
    };
    let (width, height) = (l.word(r + 0x14) & 0xFFFF, l.word(r + 0x14) >> 16);
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return Err("The texture's size is damaged.".into());
    }
    let layout = l.u32(r + 0x24);
    let entries = 1usize << form.bits().min(8);
    let out = Record {
        stride: ((l.word(r + 0x18) & 0xFFFF).max(width) * form.bits() / 8).max(16),
        pixels: r + l.word(r + 0x0C),
        colors: r + l.word(r + 0x1C),
        wide: (layout & 0xFF) as usize * 32 >= entries * 4,
        marked: layout >> 24 & 4 != 0,
        form,
        kind,
        width,
        height,
    };
    let bytes = match kind {
        DXT1 => width.div_ceil(4) * height.div_ceil(4) * 8,
        _ => out.stride * height,
    };
    if out.pixels + bytes > l.data.len() {
        return Err("The texture's pixels are not here.".into());
    }
    Ok(out)
}

pub fn header(l: &Library, r: usize) -> Res<Header> {
    let of = record(l, r)?;
    let mut out = Header::new(of.width, of.height, of.form);
    match l.u32(r + 0x20) {
        0 => {}
        3 => out.blend = true,
        _ => out.alpha_test = Some(0.5),
    }
    Ok(out)
}

fn of_565(c: u16) -> [u8; 4] {
    let part = |v: u16, most: u16| ((v & most) as u32 * 255 / most as u32) as u8;
    [part(c, 31), part(c >> 5, 63), part(c >> 11, 31), 255]
}

fn of_5551(c: u16) -> [u8; 4] {
    let part = |v: u16| ((v & 31) as u32 * 255 / 31) as u8;
    let seen = if c >> 15 != 0 { 255 } else { 0 };
    [part(c), part(c >> 5), part(c >> 10), seen]
}

fn of_4444(c: u16) -> [u8; 4] {
    [c, c >> 4, c >> 8, c >> 12].map(|v| (v & 15) as u8 * 17)
}

/// Rows from blocks of 16 bytes by 8 rows.
pub fn straight(d: &[u8], stride: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; stride * height];
    let blocks = stride / 16;
    for (i, piece) in d.as_chunks::<16>().0.iter().enumerate() {
        let (block, row) = (i / 8, i % 8);
        let y = block / blocks * 8 + row;
        if y < height {
            let at = y * stride + block % blocks * 16;
            out[at..at + 16].copy_from_slice(piece);
        } else if y >= height + 8 {
            break;
        }
    }
    out
}

pub fn texture(l: &Library, r: usize) -> Res<Texture> {
    let of = record(l, r)?;
    let head = header(l, r)?;
    let (w, h) = (of.width, of.height);
    let d = &l.data[of.pixels..];
    if of.kind == DXT1 {
        return Ok(Texture::new(head, dxt1(d, w, h)));
    }
    let rows = straight(d, of.stride, h);
    let small = |c: u16| match of.kind {
        2 => of_4444(c),
        1 => of_5551(c),
        0 => of_565(c),
        _ if of.marked => of_5551(c),
        _ => of_565(c),
    };
    let colors: Vec<[u8; 4]> = (0..if of.form.bits() < 16 {
        1usize << of.form.bits()
    } else {
        0
    })
        .map(|i| {
            if of.wide {
                u32(&l.data, of.colors + i * 4).map_or([0; 4], u32::to_le_bytes)
            } else {
                u16(&l.data, of.colors + i * 2).map_or([0; 4], small)
            }
        })
        .collect();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in rows.chunks_exact(of.stride) {
        for x in 0..w {
            rgba.extend(match of.form {
                Form::Index8 => colors[row[x] as usize],
                Form::Index4 => colors[(row[x / 2] >> ((x & 1) * 4) & 15) as usize],
                Form::Rgba32 => u32(row, x * 4)?.to_le_bytes(),
                _ => small(u16(row, x * 2)?),
            });
        }
    }
    Ok(Texture::new(head, rgba))
}

/// Blocks of 4 by 4 pixels from two colours, which on the PSP come after the pixels' places between them.
pub fn dxt1(d: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0; w * h * 4];
    let across = w.div_ceil(4);
    for (i, b) in d
        .as_chunks::<8>()
        .0
        .iter()
        .take(across * h.div_ceil(4))
        .enumerate()
    {
        let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let (one, two) = (
            u16::from_le_bytes([b[4], b[5]]),
            u16::from_le_bytes([b[6], b[7]]),
        );
        let (a, c) = (of_565(one), of_565(two));
        let mix = |x: u32, y: u32| -> [u8; 4] {
            std::array::from_fn(|k| ((a[k] as u32 * x + c[k] as u32 * y) / (x + y)) as u8)
        };
        let all = if one > two {
            [a, c, mix(2, 1), mix(1, 2)]
        } else {
            [a, c, mix(1, 1), [0; 4]]
        };
        for k in 0..16 {
            let (x, y) = (i % across * 4 + k % 4, i / across * 4 + k / 4);
            if x < w && y < h {
                let at = (y * w + x) * 4;
                out[at..at + 4].copy_from_slice(&all[(bits >> (2 * k) & 3) as usize]);
            }
        }
    }
    out
}

// -- meshes

struct Batch {
    at: usize,
    texture: u32,
    vertices: usize,
    /// Commands that draw it, or none for one shape.
    list: Option<usize>,
    /// The vertices' kind, the shape and how many vertices it takes, when there is no list.
    shape: (u32, u32, usize),
    /// Where the numbers of the bones it follows are, and how many.
    bones: (usize, usize),
    /// How long the commands of its material are.
    material: usize,
}

fn batches(l: &Library, object: usize) -> Vec<Batch> {
    let first = match l.u32(object) {
        FIRST => true,
        kind if is_mesh(kind) => false,
        _ => return Vec::new(),
    };
    // Those drawn last are counted apart.
    let (count, size) = if first {
        (l.word(object + 0x78) & 0xFFFF, 0x180)
    } else {
        let counts = l.word(object + 0x70);
        ((counts & 0xFFFF) + (counts >> 16), 0x140)
    };
    if count > 4096 || first && l.u32(object + 0x74) != 0x80 {
        return Vec::new();
    }
    (0..count)
        .map(|i| object + 0x80 + size * i)
        .filter(|at| at + size <= l.data.len())
        .map(|at| {
            if first {
                let shape = l.u32(at + 0x128);
                return Batch {
                    at,
                    texture: l.u32(at + 0xB0),
                    vertices: object + l.word(object + 0x70) + l.word(at + 0x120),
                    list: None,
                    shape: (
                        l.u32(at + 0x12C) & 0xFF_FFFF,
                        shape >> 16 & 0xFF,
                        shape as usize & 0xFFFF,
                    ),
                    bones: (at + l.word(at + 0x130), l.word(at + 0x134) & 0xFF),
                    material: 0x98,
                };
            }
            Batch {
                at,
                texture: l.u32(at + 0x74),
                vertices: at + l.word(at + 0xE0),
                list: Some(at + l.word(at + 0xE8)),
                shape: (0, 0, 0),
                bones: (at + l.word(at + 0xF0), l.word(at + 0xF4) & 0xFF),
                material: 0x74,
            }
        })
        .collect()
}

/// How a vertex is laid out: weights, texture place, colour, normal, position, each at a multiple of its size.
#[derive(Clone, Copy)]
pub struct Layout {
    uv: Option<(usize, usize)>,
    color: Option<(usize, u32)>,
    normal: Option<(usize, usize)>,
    position: (usize, usize),
    /// Their size and how many.
    pub weights: (usize, usize),
    index: usize,
    pub stride: usize,
}

impl Layout {
    pub fn new(kind: u32) -> Option<Self> {
        let size = |shift: u32| [0, 1, 2, 4][(kind >> shift & 3) as usize];
        let (mut at, mut most) = (0usize, 1);
        let mut put = |size: usize, count: usize| {
            if size == 0 {
                return None;
            }
            at = at.next_multiple_of(size);
            let here = at;
            at += size * count;
            most = most.max(size);
            Some((here, size))
        };
        let count = (kind >> 14 & 7) as usize + 1;
        let weights = put(size(9), count).map_or((0, 0), |w| (w.1, count));
        let uv = put(size(0), 2);
        let color = kind >> 2 & 7;
        let color = match color {
            4..=6 => put(2, 1),
            7 => put(4, 1),
            _ => None,
        }
        .map(|(at, _)| (at, color));
        let normal = put(size(5), 3);
        let position = put(size(7), 3)?;
        Some(Self {
            uv,
            color,
            normal,
            position,
            weights,
            index: size(11),
            stride: at.next_multiple_of(most),
        })
    }
}

fn signed(d: &[u8], at: usize, size: usize) -> f32 {
    match size {
        1 => d[at] as i8 as f32 / 127.,
        2 => u16(d, at).unwrap_or(0) as i16 as f32 / 32767.,
        _ => f32(d, at).unwrap_or(0.),
    }
}

pub fn unsigned(d: &[u8], at: usize, size: usize) -> f32 {
    match size {
        1 => d[at] as f32 / 128.,
        2 => u16(d, at).unwrap_or(0) as f32 / 32768.,
        _ => f32(d, at).unwrap_or(0.),
    }
}

/// A batch as it is read, with where each vertex was.
pub struct Reader<'a> {
    d: &'a [u8],
    world: &'a Matrix,
    pub out: Chunk,
    colors: Vec<[u8; 4]>,
    colored: bool,
    pub from: Vec<(usize, Layout)>,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8], world: &'a Matrix) -> Self {
        Self {
            d,
            world,
            out: Chunk {
                matrix: *world,
                ..Chunk::default()
            },
            colors: Vec::new(),
            colored: false,
            from: Vec::new(),
        }
    }

    /// What was drawn; none when it was nothing.
    pub fn finish(self) -> Option<Chunk> {
        let mut out = self.out;
        out.colors = self.colored.then_some(self.colors);
        (!out.triangles.is_empty()).then_some(out)
    }

    fn vertex(&mut self, v: usize, l: Layout) {
        let d = self.d;
        let three =
            |(at, size): (usize, usize)| [0, 1, 2].map(|k| signed(d, v + at + k * size, size));
        self.out
            .positions
            .push(apply(self.world, three(l.position)));
        self.out.normals.push(match l.normal {
            Some(n) => unit(apply_direction(self.world, three(n))),
            None => [0., 1., 0.],
        });
        self.out.uvs.push(match l.uv {
            Some((at, size)) => {
                let [u, w] = [0, 1].map(|k| unsigned(d, v + at + k * size, size));
                [u, 1. - w]
            }
            None => [0., 1.],
        });
        let color = match l.color {
            Some((at, 7)) => u32(d, v + at).unwrap_or(0).to_le_bytes(),
            Some((at, 6)) => of_4444(u16(d, v + at).unwrap_or(0)),
            Some((at, 5)) => of_5551(u16(d, v + at).unwrap_or(0)),
            Some((at, _)) => of_565(u16(d, v + at).unwrap_or(0)),
            None => [255; 4],
        };
        self.colored |= l.color.is_some();
        // The PS2 has 0x80 for full.
        self.colors
            .push(color.map(|c| (c as u16).div_ceil(2) as u8));
        self.from.push((v, l));
    }

    /// Draws a shape from the next `count` vertices, or of the indices at `indices`; none when they are not there.
    pub fn shape(
        &mut self,
        (kind, shape, count): (u32, u32, usize),
        vertices: usize,
        indices: Option<usize>,
    ) -> Option<Layout> {
        let l = Layout::new(kind)?;
        let mut known: HashMap<usize, u16> = HashMap::new();
        let mut corners = Vec::with_capacity(count);
        for i in 0..count {
            let id = match (indices, l.index) {
                (Some(at), 1) => *self.d.get(at + i)? as usize,
                (Some(at), size) if size > 1 => u16(self.d, at + i * 2).ok()? as usize,
                _ => i,
            };
            if let Some(v) = known.get(&id) {
                corners.push(*v);
                continue;
            }
            let at = vertices + id * l.stride;
            if at + l.stride > self.d.len() {
                return None;
            }
            let new = u16::try_from(self.out.positions.len()).ok()?;
            self.vertex(at, l);
            known.insert(id, new);
            corners.push(new);
        }
        let mut add = |a: usize, b: usize, c: usize| {
            let t = [corners[a], corners[b], corners[c]];
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                self.out.triangles.push(t);
            }
        };
        let last = count.saturating_sub(2);
        match shape {
            3 => (0..last).step_by(3).for_each(|i| add(i, i + 1, i + 2)),
            4 => (0..last).for_each(|i| add(i + (i & 1), i + 1 - (i & 1), i + 2)),
            5 => (0..last).for_each(|i| add(0, i + 1, i + 2)),
            _ => {}
        }
        Some(l)
    }
}

/// The parts of the material commands: whether faces turned away are left out.
fn one_sided(d: &[u8], b: &Batch) -> bool {
    let all = d.get(b.at..b.at + b.material).unwrap_or_default();
    let cull = all.as_chunks::<4>().0.iter().find(|c| c[3] == 0x1D);
    cull.is_none_or(|c| c[0] & 1 != 0)
}

fn read<'a>(d: &'a [u8], b: &Batch, world: &'a Matrix, visual: &str) -> Option<Reader<'a>> {
    let mut r = Reader::new(d, world);
    visual.clone_into(&mut r.out.visual);
    r.out.offset = b.at;
    r.out.texture = Some(texture_name(b.texture));
    match b.list {
        None => {
            r.shape(b.shape, b.vertices, None)?;
        }
        Some(list) => {
            let (mut kind, mut vertices, mut indices) = (0, b.vertices, None);
            for word in d.get(list..)?.as_chunks::<4>().0.iter().take(65536) {
                let word = u32::from_le_bytes(*word);
                let (command, value) = (word >> 24, word & 0xFF_FFFF);
                match command {
                    0x0B | 0x0C => break,
                    0x12 => kind = value,
                    0x01 => vertices = b.vertices + value as usize,
                    0x02 => indices = Some(b.vertices + value as usize),
                    0x04 => {
                        let count = value as usize & 0xFFFF;
                        let l = r.shape((kind, value >> 16 & 7, count), vertices, indices)?;
                        match &mut indices {
                            Some(at) if l.index > 0 => *at += count * l.index,
                            _ => vertices += count * l.stride,
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if r.out.triangles.is_empty() {
        return None;
    }
    if !one_sided(d, b) {
        let back: Vec<_> = r
            .out
            .triangles
            .iter()
            .map(|[a, b, c]| [*a, *c, *b])
            .collect();
        r.out.triangles.extend(back);
    }
    r.out.colors = r.colored.then(|| std::mem::take(&mut r.colors));
    Some(r)
}

pub fn chunks(l: &Library, object: usize, world: &Matrix, visual: &str) -> Vec<Chunk> {
    batches(l, object)
        .iter()
        .filter_map(|b| Some(read(&l.data, b, world, visual)?.out))
        .collect()
}

/// The first bone a batch's list can name: the hips, after the model's roots.
const HIPS: usize = 3;

/// A character's mesh object at rest: each vertex with up to eight bones of those its batch lists.
pub fn skinned(l: &Library, object: usize, skeleton: &Arc<Skeleton>) -> Vec<Chunk> {
    let from: Vec<Matrix> = skeleton
        .bones
        .iter()
        .map(|b| inverse(&b.world).unwrap_or(IDENTITY))
        .collect();
    let d = &l.data;
    let mut out = Vec::new();
    for b in batches(l, object) {
        let Some(r) = read(d, &b, &IDENTITY, "") else {
            continue;
        };
        let follows = |i: usize, bone: usize, weight: f32| Follows {
            bone,
            weight,
            position: apply(&from[bone], r.out.positions[i]),
            normal: apply_direction(&from[bone], r.out.normals[i]),
        };
        let vertices = r.from.iter().enumerate().map(|(i, (at, layout))| {
            let (size, count) = layout.weights;
            let mut all: Vec<Follows> = (0..count.min(b.bones.1))
                .filter_map(|k| {
                    let weight = unsigned(d, at + k * size, size);
                    let bone = *d.get(b.bones.0 + k)? as usize + HIPS;
                    (weight > 0. && bone < from.len()).then(|| follows(i, bone, weight))
                })
                .collect();
            if all.is_empty() && !from.is_empty() {
                all.push(follows(i, HIPS.min(from.len() - 1), 1.));
            }
            let sum: f32 = all.iter().map(|f| f.weight).sum();
            all.iter_mut().for_each(|f| f.weight /= sum);
            all.sort_by(|a, b| b.weight.total_cmp(&a.weight));
            all
        });
        let vertices = vertices.collect();
        let mut c = r.out;
        c.visual = format!("section{}", out.len());
        c.skin = Some(Arc::new(Skin {
            skeleton: skeleton.clone(),
            vertices,
        }));
        out.push(c);
    }
    out
}

/// The mesh objects an island places: found by looking for records that are like one.
pub fn scattered(l: &Library) -> Vec<Scattered> {
    const SIZE: usize = 0x60;
    let objects = l.objects().into_iter().filter(|o| l.u32(*o) == STATIC);
    let objects: std::collections::HashSet<usize> = objects.collect();
    let mut out = Vec::new();
    let mut r = 0;
    while r + SIZE <= l.data.len() {
        let what = l.word(r + 0x40);
        let is_one = objects.contains(&what)
            && l.u32(r + 0x3C) == 0x3F80_0000
            && l.u32(r + 0x48) == u32::MAX
            && l.u32(r + 0x54) == l.u32(what + 8)
            && [0x0C, 0x1C, 0x2C].iter().all(|k| l.u32(r + k) == 0);
        match l.matrix(r).filter(|_| is_one) {
            Some(matrix) => {
                out.push(Scattered {
                    at: r,
                    what,
                    matrix,
                });
                r += SIZE;
            }
            None => r += 16,
        }
    }
    out
}
