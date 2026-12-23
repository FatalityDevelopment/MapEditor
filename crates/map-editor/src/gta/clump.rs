//! A model of San Andreas (`.DFF`): frames, and the geometries that hang from them. Most were made ready for the PS2:
//! their vertices are in the packets that are sent to the console, a few dozen at a time. The clothes are not, and have
//! plain lists.

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, multiply},
};

use super::files::{
    ATOMIC, BONES, CLUMP, EXTENSION, FRAMES, GEOMETRIES, GEOMETRY, MATERIAL, MATERIALS, NAME,
    NATIVE, Piece, RIGHTS, SKIN, SPLITS, STRING, STRUCT, TEXTURE, half, number, real, reals, text,
    word,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Form {
    F32,
    I16,
    U16,
    I8,
    U8,
}

/// Where numbers of a batch's vertices are, and what 1 of them is.
#[derive(Clone, Copy, Debug)]
pub struct Stream {
    pub at: usize,
    /// From a vertex to the next, and from one of its numbers to the next.
    pub stride: usize,
    step: usize,
    form: Form,
    unit: f32,
}

impl Stream {
    fn plain(at: usize, stride: usize, form: Form, unit: f32) -> Self {
        let step = match form {
            Form::F32 => 4,
            Form::I16 | Form::U16 => 2,
            Form::I8 | Form::U8 => 1,
        };
        Self {
            at,
            stride,
            step,
            form,
            unit,
        }
    }

    fn place(&self, vertex: usize, k: usize) -> usize {
        self.at + vertex * self.stride + k * self.step
    }

    pub fn get(&self, d: &[u8], vertex: usize, k: usize) -> f32 {
        let at = self.place(vertex, k);
        let byte = || d.get(at).copied().unwrap_or_default();
        let own = match self.form {
            Form::F32 => real(d, at),
            Form::I16 => half(d, at) as i16 as f32,
            Form::U16 => half(d, at) as f32,
            Form::I8 => byte() as i8 as f32,
            Form::U8 => byte() as f32,
        };
        own * self.unit
    }

    pub fn all<const N: usize>(&self, d: &[u8], vertex: usize) -> [f32; N] {
        std::array::from_fn(|k| self.get(d, vertex, k))
    }

    /// The bytes of a number as it is stored, and where they go.
    pub fn bytes(&self, vertex: usize, k: usize, v: f32) -> Res<(usize, Vec<u8>)> {
        let at = self.place(vertex, k);
        let whole = (v / self.unit).round_ties_even();
        let (low, high) = match self.form {
            Form::F32 => (f32::MIN, f32::MAX),
            Form::I16 => (i16::MIN as f32, i16::MAX as f32),
            Form::U16 => (0., u16::MAX as f32),
            Form::I8 => (i8::MIN as f32, i8::MAX as f32),
            Form::U8 => (0., u8::MAX as f32),
        };
        if !(low..=high).contains(&whole) {
            return Err(format!(
                "{v} does not fit: this mesh has numbers from {} to {}.",
                low * self.unit,
                high * self.unit
            ));
        }
        let d = match self.form {
            Form::F32 => v.to_le_bytes().to_vec(),
            Form::I16 => (whole as i16).to_le_bytes().to_vec(),
            Form::U16 => (whole as u16).to_le_bytes().to_vec(),
            Form::I8 => vec![whole as i8 as u8],
            Form::U8 => vec![whole as u8],
        };
        Ok((at, d))
    }
}

#[derive(Clone, Copy, Debug)]
enum Weights {
    /// Four words a vertex: a weight, with its bone in the lowest bits.
    Packed(usize),
    /// Four bytes a vertex for the bones, and four numbers.
    Plain(usize, usize),
}

/// Vertices that are drawn together.
#[derive(Clone, Default, Debug)]
pub struct Batch {
    pub count: usize,
    pub positions: Option<Stream>,
    pub normals: Option<Stream>,
    /// V goes down.
    pub uvs: Option<Stream>,
    /// Red, green, blue and alpha to 255.
    pub colors: Option<Stream>,
    weights: Option<Weights>,
    /// Where the strip starts again.
    breaks: Vec<bool>,
    /// Given for vertices that are no strip.
    list: Option<Vec<[usize; 3]>>,
}

impl Batch {
    /// The bones a vertex follows, by their places in the skin, and how much.
    pub fn follows(&self, d: &[u8], vertex: usize) -> Vec<(usize, f32)> {
        let all = (0..4).filter_map(|k| match self.weights? {
            Weights::Packed(at) => {
                let v = word(d, at + 16 * vertex + 4 * k);
                let bone = ((v & 0x3FF) >> 2).checked_sub(1)?;
                Some((bone as usize, f32::from_bits(v & !0x3FF)))
            }
            Weights::Plain(bones, weights) => {
                let bone = *d.get(bones + 4 * vertex + k)?;
                Some((bone as usize, real(d, weights + 4 * (4 * vertex + k))))
            }
        });
        all.filter(|f| f.1 > 0.).collect()
    }

    pub fn triangles(&self, d: &[u8], strip: bool) -> Vec<[usize; 3]> {
        if let Some(list) = &self.list {
            return list.clone();
        }
        let n = self.count;
        if !strip {
            return (0..n / 3).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();
        }
        let Some(places) = self.positions else {
            return Vec::new();
        };
        let at = |v: usize| places.all::<3>(d, v);
        let mut out = Vec::new();
        for i in 2..n {
            let (a, b) = (i - 2, i - 1);
            if self.breaks.get(i) == Some(&true)
                || at(a) == at(b)
                || at(a) == at(i)
                || at(b) == at(i)
            {
                continue;
            }
            out.push(if i % 2 == 0 { [a, b, i] } else { [b, a, i] });
        }
        out
    }
}

/// The part of a geometry with one material.
#[derive(Clone, Debug)]
pub struct Split {
    /// Where it is in the file, which edits name it by.
    pub at: usize,
    pub material: usize,
    pub batches: Vec<Batch>,
}

#[derive(Clone, Debug)]
pub struct Material {
    pub color: [u8; 4],
    pub color_at: usize,
    pub texture: Option<String>,
    /// Where the texture's name is, and how much room it has.
    pub name: Option<Piece>,
    /// The pieces the name is in, whose sizes grow with it.
    pub within: Vec<usize>,
    /// How the console draws it.
    pipeline: u32,
}

#[derive(Clone, Default, Debug)]
pub struct Geometry {
    pub flags_at: usize,
    vertices: usize,
    /// The sphere round it.
    pub sphere_at: usize,
    pub strip: bool,
    pub materials: Vec<Material>,
    pub splits: Vec<Split>,
    /// What brings a place at rest into each bone's space; none for one that is not worn on bones.
    pub bones: Vec<Matrix>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub name: String,
    pub parent: Option<usize>,
    pub local: Matrix,
    /// Where its place is in the file.
    pub at: usize,
    /// The number clips know it by.
    pub bone: Option<i32>,
    /// The bones in the order the skin has them.
    order: Vec<i32>,
}

#[derive(Default, Debug)]
pub struct Clump {
    pub frames: Vec<Frame>,
    pub geometries: Vec<Geometry>,
    /// A frame, and the geometry that hangs from it.
    pub atomics: Vec<(usize, usize)>,
}

impl Clump {
    pub fn parse(d: &[u8]) -> Res<Self> {
        let clump = Piece::whole(d).find(d, CLUMP);
        let clump = clump.ok_or("It is not a model of San Andreas.")?;
        let mut out = Self::default();
        if let Some(list) = clump.find(d, FRAMES) {
            out.frames = frames(d, list);
        }
        if let Some(list) = clump.find(d, GEOMETRIES) {
            let within = [clump.size_at(), list.size_at()];
            let all = list.of(d, GEOMETRY);
            out.geometries = all.map(|g| geometry(d, g, &within)).collect::<Res<_>>()?;
        }
        for a in clump.of(d, ATOMIC) {
            if let Some(s) = a.find(d, STRUCT) {
                let at = |k: usize| word(d, s.at + k) as usize;
                out.atomics.push((at(0), at(4)));
            }
        }
        if out.atomics.is_empty()
            && let [g] = &out.geometries[..]
            && !g.bones.is_empty()
            && let Some(frame) = lost(d, clump, out.frames.len())
        {
            out.atomics.push((frame, 0));
        }
        Ok(out)
    }

    /// Where each frame is in the model.
    pub fn worlds(&self) -> Vec<Matrix> {
        let mut out: Vec<Matrix> = Vec::with_capacity(self.frames.len());
        for f in &self.frames {
            let above = f.parent.and_then(|p| out.get(p));
            out.push(above.map_or(f.local, |a| multiply(a, &f.local)));
        }
        out
    }

    /// The frame of each bone of the skin.
    pub fn bone_frames(&self) -> Vec<usize> {
        let order = self.frames.iter().find(|f| !f.order.is_empty());
        let of = |id: &i32| self.frames.iter().position(|f| f.bone == Some(*id));
        let all = order.into_iter().flat_map(|f| &f.order);
        all.map(|id| of(id).unwrap_or(0)).collect()
    }
}

/// Two of the clothes say their geometries are longer than they are, over what hangs them from their frame. It is
/// looked for by all it has to have, and its frame answered.
fn lost(d: &[u8], clump: Piece, frames: usize) -> Option<usize> {
    let head = clump.find(d, STRUCT).filter(|h| word(d, h.at) == 1)?;
    let version = word(d, clump.at - 4);
    let is_one = |at: &usize| {
        let size = word(d, at + 4) as usize;
        let own = |k: usize, v: u32| word(d, at + k) == v;
        own(0, ATOMIC)
            && own(8, version)
            && (40..=clump.end() - at - 12).contains(&size)
            && own(12, STRUCT)
            && own(16, 16)
            && own(20, version)
            && own(28, 0)
            && own(40, EXTENSION)
            && own(44, size as u32 - 40)
            && (word(d, at + 24) as usize) < frames
    };
    let at = (head.end()..clump.end().checked_sub(51)?).find(is_one)?;
    Some(word(d, at + 24) as usize)
}

fn frames(d: &[u8], list: Piece) -> Vec<Frame> {
    let Some(head) = list.find(d, STRUCT) else {
        return Vec::new();
    };
    let count = (word(d, head.at) as usize).min(head.size / 56);
    let of = |i: usize| {
        let at = head.at + 4 + 56 * i;
        let mut local = IDENTITY;
        for k in 0..4 {
            local[k * 4..k * 4 + 3].copy_from_slice(&reals::<3>(d, at + 12 * k));
        }
        Frame {
            name: String::new(),
            // One is always after the one it hangs from.
            parent: usize::try_from(number(d, at + 48)).ok().filter(|p| *p < i),
            local,
            at: at + 36,
            bone: None,
            order: Vec::new(),
        }
    };
    let mut out: Vec<Frame> = (0..count).map(of).collect();
    for (f, more) in out.iter_mut().zip(list.of(d, EXTENSION)) {
        for p in more.pieces(d) {
            match p.kind {
                NAME => f.name = text(d, p.at, p.size).trim().to_owned(),
                BONES if p.size >= 12 => {
                    f.bone = Some(number(d, p.at + 4));
                    let count = word(d, p.at + 8) as usize;
                    if p.size >= 20 && count <= (p.size - 20) / 12 {
                        f.order = (0..count).map(|k| number(d, p.at + 20 + 12 * k)).collect();
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn material(d: &[u8], m: Piece, within: &[usize]) -> Material {
    let head = m.find(d, STRUCT).filter(|h| h.size >= 8);
    let color_at = head.map_or(0, |h| h.at + 4);
    let color = head.and_then(|h| d[h.at..].get(4..8)?.try_into().ok());
    let texture = m.find(d, TEXTURE);
    let name = texture.and_then(|t| t.find(d, STRING));
    let mut within = within.to_vec();
    within.push(m.size_at());
    within.extend(texture.iter().chain(&name).map(Piece::size_at));
    let rights = m.find(d, EXTENSION).and_then(|e| e.find(d, RIGHTS));
    let rights = rights.filter(|r| r.size == 8 && word(d, r.at) == 0x131);
    Material {
        color: color.unwrap_or([255; 4]),
        color_at,
        texture: name
            .map(|n| text(d, n.at, n.size))
            .filter(|n| !n.is_empty()),
        name,
        within,
        pipeline: rights.map_or(0, |r| word(d, r.at + 4)),
    }
}

/// The matrices of a skin's bones. What is in their last column is not part of them.
fn at_rest(d: &[u8], at: usize, count: usize, end: usize) -> Vec<Matrix> {
    let fit = (0..count)
        .map(|b| at + b * 64)
        .take_while(|a| a + 64 <= end);
    let of = |at: usize| {
        let mut m: Matrix = reals(d, at);
        (m[3], m[7], m[11], m[15]) = (0., 0., 0., 1.);
        m
    };
    fit.map(of).collect()
}

fn geometry(d: &[u8], g: Piece, within: &[usize]) -> Res<Geometry> {
    let head = g
        .find(d, STRUCT)
        .ok_or("A geometry of the model has no head.")?;
    let flags = word(d, head.at);
    let mut out = Geometry {
        flags_at: head.at,
        vertices: word(d, head.at + 8) as usize,
        sphere_at: head.at + 16,
        strip: true,
        ..Geometry::default()
    };
    if let Some(list) = g.find(d, MATERIALS) {
        let within = [within, &[g.size_at(), list.size_at()]].concat();
        out.materials = list
            .of(d, MATERIAL)
            .map(|m| material(d, m, &within))
            .collect();
    }
    let is_native = flags >> 24 & 1 != 0;
    let mut lists = (!is_native && head.size > 16)
        .then(|| plain(d, head, &mut out))
        .flatten();
    let mut materials: Vec<usize> = Vec::new();
    for e in g.find(d, EXTENSION).into_iter().flat_map(|e| e.pieces(d)) {
        match e.kind {
            SPLITS => {
                out.strip = word(d, e.at) & 1 != 0;
                let count = (word(d, e.at + 4) as usize).min(e.size / 8);
                materials = (0..count)
                    .map(|i| word(d, e.at + 16 + 8 * i) as usize)
                    .collect();
            }
            NATIVE if e.size > 16 && word(d, e.at) == STRUCT => {
                // The size in the head of what is inside is not always true, so that of the piece around it counts.
                let mut at = e.at + 16;
                let mut i = 0;
                while at + 8 <= e.end() {
                    let size = word(d, at) as usize;
                    if size == 0 || size > e.end() - at - 8 {
                        break;
                    }
                    let material = materials.get(i).copied().unwrap_or(0);
                    let pipeline = out.materials.get(material).map_or(0, |m| m.pipeline);
                    // Buildings are larger, and have larger steps.
                    let large = matches!(
                        pipeline,
                        0x53F2_0081
                            | 0x53F2_0083
                            | 0x53F2_008D
                            | 0x53F2_008F
                            | 0x53F2_0091
                            | 0x53F2_0093
                    );
                    let mut n = Native {
                        d,
                        unit: if large { 1. / 128. } else { 1. / 1024. },
                        lit: flags & 8 != 0,
                        now: Batch::default(),
                        given: 0,
                        out: Vec::new(),
                    };
                    n.read(at + 8, at + 8 + size)?;
                    out.splits.push(Split {
                        at,
                        material,
                        batches: n.out,
                    });
                    at += 8 + size;
                    i += 1;
                }
            }
            SKIN => match &mut lists {
                Some(batch) => {
                    let byte = |k: usize| d.get(e.at + k).copied().unwrap_or(0) as usize;
                    let (bones, used, n) = (byte(0), byte(1), out.vertices);
                    let at = e.at + 4 + used;
                    if at + 20 * n + 64 * bones <= e.end() {
                        batch.weights = Some(Weights::Plain(at, at + 4 * n));
                        out.bones = at_rest(d, at + 20 * n, bones, e.end());
                    }
                }
                None => {
                    if let Some(s) = e.find(d, STRUCT).filter(|s| s.size >= 8) {
                        let (bones, used) = (d[s.at + 4] as usize, d[s.at + 5] as usize);
                        out.bones = at_rest(d, s.at + 8 + used, bones, s.end());
                    }
                }
            },
            _ => {}
        }
    }
    if let Some(batch) = lists {
        // One part for each material, all of the same vertices.
        let list = batch.list.clone().unwrap_or_default();
        let last = out.materials.len().saturating_sub(1);
        let sorts = triangle_materials(d, head, &out);
        for material in 0..=sorts.iter().copied().max().unwrap_or(0) {
            let own = list.iter().zip(&sorts).filter(|t| *t.1 == material);
            let own: Vec<_> = own.map(|t| *t.0).collect();
            if own.is_empty() {
                continue;
            }
            out.splits.push(Split {
                at: batch.uvs.or(batch.positions).map_or(0, |s| s.at),
                material: material.min(last),
                batches: vec![Batch {
                    list: Some(own),
                    ..batch.clone()
                }],
            });
        }
    }
    Ok(out)
}

/// Where the triangles of a geometry with plain lists are, after its colours and texture places.
fn triangles_at(d: &[u8], head: Piece, vertices: usize) -> (Option<usize>, Option<usize>, usize) {
    let flags = word(d, head.at);
    let mut at = head.at + 16;
    let sets = match (flags >> 16 & 0xFF) as usize {
        0 if flags & 0x80 != 0 => 2,
        0 if flags & 0x04 != 0 => 1,
        n => n,
    };
    let colors = (flags & 8 != 0).then_some(at);
    at += if colors.is_some() { 4 * vertices } else { 0 };
    let uvs = (sets > 0).then_some(at);
    (colors, uvs, at + 8 * vertices * sets)
}

/// The material of each triangle that is kept.
fn triangle_materials(d: &[u8], head: Piece, g: &Geometry) -> Vec<usize> {
    let (.., at) = triangles_at(d, head, g.vertices);
    let count = word(d, head.at + 4) as usize;
    let own = |i: usize| {
        let at = at + 8 * i;
        let fits = [0, 2, 6]
            .iter()
            .all(|k| (half(d, at + k) as usize) < g.vertices);
        fits.then(|| half(d, at + 4) as usize)
    };
    (0..count).filter_map(own).collect()
}

/// The plain lists of a geometry: colours, texture places, triangles, then places and normals.
fn plain(d: &[u8], head: Piece, g: &mut Geometry) -> Option<Batch> {
    let (count, n) = (word(d, head.at + 4) as usize, g.vertices);
    let end = head.end();
    if n == 0 || count == 0 || n > head.size || count > head.size {
        return None;
    }
    let (colors, uvs, at) = triangles_at(d, head, n);
    let sphere = at + 8 * count;
    if sphere + 24 > end {
        return None;
    }
    let corners = |i: usize| {
        let at = at + 8 * i;
        // The second comes first.
        let own = [2, 0, 6].map(|k| half(d, at + k) as usize);
        own.iter().all(|v| *v < n).then_some(own)
    };
    let list = (0..count).filter_map(corners).collect();
    g.sphere_at = sphere;
    let places = sphere + 24;
    if word(d, sphere + 16) == 0 || places + 12 * n > end {
        return None;
    }
    let normals = places + 12 * n;
    let has_normals = word(d, sphere + 20) != 0 && normals + 12 * n <= end;
    Some(Batch {
        count: n,
        positions: Some(Stream::plain(places, 12, Form::F32, 1.)),
        normals: has_normals.then(|| Stream::plain(normals, 12, Form::F32, 1.)),
        uvs: uvs.map(|at| Stream::plain(at, 8, Form::F32, 1.)),
        colors: colors.map(|at| Stream::plain(at, 4, Form::U8, 1.)),
        list: Some(list),
        ..Batch::default()
    })
}

/// Reads the packets that go to the console: what is unpacked where says what it is.
struct Native<'a> {
    d: &'a [u8],
    unit: f32,
    /// Whether it has colours of its own.
    lit: bool,
    now: Batch,
    /// How many places were unpacked.
    given: usize,
    out: Vec<Batch>,
}

impl Native<'_> {
    fn finish(&mut self) {
        let mut b = std::mem::take(&mut self.now);
        let given = std::mem::take(&mut self.given);
        if given > 0 {
            b.count = if b.count > 0 {
                b.count.min(given)
            } else {
                given
            };
            self.out.push(b);
        }
    }

    /// What one command does, and how much of the data after it is its own.
    fn command(&mut self, w: u32, at: usize, end: usize) -> Res<usize> {
        let (what, count, low) = (
            w >> 24 & 0x7F,
            (w >> 16 & 0xFF) as usize,
            (w & 0xFFFF) as usize,
        );
        Ok(match what {
            0x60.. => {
                let count = if count == 0 { 256 } else { count };
                let (parts, size) = ((what >> 2 & 3) as usize + 1, what & 3);
                let bytes = match size {
                    3 => 2 * count,
                    s => (parts * (32 >> s) * count).div_ceil(32) * 4,
                };
                if at + bytes <= end {
                    self.unpack(at, parts, size, count, low)?;
                }
                bytes
            }
            0x04 => {
                self.now.count = low & 0x3FF;
                0
            }
            0x14 | 0x15 | 0x17 => {
                self.finish();
                0
            }
            0x20 => 4,
            0x30 | 0x31 => 16,
            0x50 | 0x51 => (if low == 0 { 65536 } else { low }) * 16,
            _ => 0,
        })
    }

    fn read(&mut self, start: usize, end: usize) -> Res<()> {
        let mut at = start;
        while at + 16 <= end {
            let tag = super::files::long(self.d, at);
            let (kind, len) = (tag >> 28 & 7, (tag as usize & 0xFFFF) * 16);
            let words = [8, 12].map(|k| word(self.d, at + k));
            at += 16;
            if kind == 3 {
                // Its data is somewhere else.
                let from = start + (tag >> 32 & 0x7FFF_FFFF) as usize * 16;
                for w in words {
                    self.command(w, from, end.min(from + len))?;
                }
                continue;
            }
            let last = end.min(at + len);
            for w in words {
                at += self.command(w, at, last)?;
            }
            while at + 4 <= last {
                at += 4;
                at += self.command(word(self.d, at - 4), at, last)?;
            }
            at = last;
            if matches!(kind, 0 | 6 | 7) {
                break;
            }
        }
        self.finish();
        Ok(())
    }

    fn unpack(&mut self, at: usize, parts: usize, size: u32, count: usize, low: usize) -> Res<()> {
        let unsigned = low & 0x4000 != 0;
        let form = match (size, unsigned) {
            (0, _) => Form::F32,
            (1, false) => Form::I16,
            (1, true) => Form::U16,
            (_, false) => Form::I8,
            (_, true) => Form::U8,
        };
        let stream = |unit: f32| {
            let mut s = Stream::plain(at, 0, form, unit);
            s.stride = parts * s.step;
            s
        };
        let b = &mut self.now;
        match low & 0x3FF {
            0 => {
                if parts < 3 || size > 1 {
                    return Err("The model has places of a kind that is not known.".into());
                }
                let s = stream(if size == 1 { self.unit } else { 1. });
                let ends = |i: usize| {
                    let at = at + i * s.stride + 3 * s.step;
                    match size {
                        1 => half(self.d, at) == 0x8000,
                        _ => word(self.d, at) & 0x8000 != 0,
                    }
                };
                b.breaks = (0..count).map(|i| parts == 4 && ends(i)).collect();
                b.positions = Some(s);
                self.given = count;
            }
            1 => {
                let s = stream(if size == 1 { 1. / 4096. } else { 1. });
                b.uvs = (parts >= 2 && size <= 1).then_some(s);
            }
            3 | 4 if parts == 4 && size == 0 => b.weights = Some(Weights::Packed(at)),
            // Each number of the colour by day is before the one of the night.
            2 if self.lit && size == 1 && unsigned && parts == 4 => {
                b.colors = Some(Stream {
                    step: 2,
                    ..Stream::plain(at, 8, Form::U8, 1.)
                });
            }
            _ if size == 2 && unsigned && self.lit && parts == 4 => b.colors = Some(stream(1.)),
            _ if size == 2 && !unsigned && parts >= 3 => b.normals = Some(stream(1. / 127.)),
            _ => {}
        }
        Ok(())
    }
}
