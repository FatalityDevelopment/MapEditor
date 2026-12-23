//! Writes a library as Combined Assault has them: a header with vectors of the models, mesh objects, textures and
//! palettes, and every pointer an offset into it.

use crate::{
    bytes::{align, put, put_f32, put_u32},
    matrix::{IDENTITY, Matrix, Vec3},
};

const HEADER: usize = 0x70;
const NODE: u32 = 0x0083_DC7C;
const ROOT: u32 = 0x0083_9A2C;
const SKINNED: u32 = 0x0084_1A6C;
const STATIC: u32 = 0x0084_1398;

/// A node to write, with those under it.
pub struct NewNode {
    pub hash: u32,
    pub local: Matrix,
    pub children: Vec<NewNode>,
    /// The mesh objects it draws.
    pub objects: Vec<usize>,
}

impl NewNode {
    pub fn new(hash: u32) -> Self {
        Self {
            hash,
            local: IDENTITY,
            children: Vec::new(),
            objects: Vec::new(),
        }
    }
}

/// A block of a mesh object's chain: 6 a material, 3 colours, 2 a batch; and what is sent before it.
pub struct Block {
    pub kind: u32,
    pub data: Vec<u8>,
    pub before: [u32; 2],
}

pub struct Writer {
    pub data: Vec<u8>,
    models: Vec<usize>,
    objects: Vec<usize>,
    textures: Vec<usize>,
    palettes: Vec<usize>,
}

impl Default for Writer {
    fn default() -> Self {
        Self {
            data: vec![0; HEADER],
            models: Vec::new(),
            objects: Vec::new(),
            textures: Vec::new(),
            palettes: Vec::new(),
        }
    }
}

impl Writer {
    /// Puts bytes at the end, on a multiple of 16; where they are.
    pub fn add(&mut self, bytes: &[u8]) -> usize {
        let at = self.room(0);
        self.data.extend(bytes);
        at
    }

    pub fn room(&mut self, size: usize) -> usize {
        let at = align(self.data.len(), 16);
        self.data.resize(at + size, 0);
        at
    }

    pub fn put(&mut self, at: usize, v: u32) {
        put_u32(&mut self.data, at, v);
    }

    fn floats(&mut self, at: usize, all: &[f32]) {
        for (i, v) in all.iter().enumerate() {
            put_f32(&mut self.data, at + i * 4, *v);
        }
    }

    pub fn vector(&mut self, at: usize, items: &[usize]) {
        let begin = align(self.data.len(), 4);
        self.data.resize(begin, 0);
        for i in items {
            self.data.extend((*i as u32).to_le_bytes());
        }
        let end = self.data.len() as u32;
        self.put(at, begin as u32);
        self.put(at + 4, end);
        self.put(at + 8, end);
    }

    /// Lists mesh objects and textures that were put in by hand.
    pub fn list(
        &mut self,
        objects: impl IntoIterator<Item = usize>,
        textures: impl IntoIterator<Item = usize>,
    ) {
        self.objects.extend(objects);
        self.textures.extend(textures);
    }

    /// Writes a model, its nodes each after its parent; where its root is.
    pub fn model(&mut self, root: &NewNode) -> usize {
        let at = self.node(root, ROOT);
        self.models.push(at);
        at
    }

    fn node(&mut self, n: &NewNode, kind: u32) -> usize {
        let at = self.room(0xD0);
        self.put(at, kind);
        self.put(at + 4, n.hash);
        self.floats(at + 0x10, &n.local);
        self.put(at + 0x7C, u32::MAX);
        self.put(at + 0x84, 0xBEEF);
        self.put(at + 0xAC, 0x3F80_0000);
        let children: Vec<usize> = n.children.iter().map(|c| self.node(c, NODE)).collect();
        self.vector(at + 0x50, &children);
        self.vector(at + 0x98, &n.objects);
        at
    }

    /// A character's mesh object: its sections one after another.
    pub fn skinned(&mut self, data: &[u8]) -> usize {
        let at = self.room(0x80);
        self.add(data);
        self.put(at, SKINNED);
        self.put(at + 4, 0x0009_C2FA);
        self.put(at + 8, 1);
        self.put(at + 0x1C, data.len() as u32);
        self.objects.push(at);
        at
    }

    /// Any other mesh object: a chain of blocks for each part, and the records of the textures they are drawn with.
    pub fn object(&mut self, center: Vec3, chains: &[Vec<Block>], textures: &[usize]) -> usize {
        let at = self.room(0x60);
        self.put(at, STATIC);
        self.put(at + 4, 0x0009_C2FA);
        self.floats(at + 0x10, &center);
        let chains: Vec<usize> = chains
            .iter()
            .map(|chain| {
                let places: Vec<usize> = chain.iter().map(|b| self.add(&b.data)).collect();
                let c = self.room(16 * (chain.len() + 1));
                self.put(c, chain.len() as u32);
                for (i, (b, place)) in chain.iter().zip(places).enumerate() {
                    let tag = c + 16 * (i + 1);
                    let len = (b.data.len() / 16) as u32;
                    self.put(tag, 0x3000_0000 | b.kind << 16 | len);
                    self.put(tag + 4, place as u32);
                    self.put(tag + 8, b.before[0]);
                    self.put(tag + 12, b.before[1]);
                }
                c
            })
            .collect();
        self.vector(at + 0x30, &chains);
        self.vector(at + 0x40, textures);
        self.objects.push(at);
        at
    }

    /// `kind` is 0x400 for colours of 32 bits, 0x20200 for 16.
    pub fn palette(&mut self, hash: u32, kind: u32, colors: &[u8]) -> usize {
        let at = self.room(0x20);
        let place = self.add(colors);
        self.put(at, at as u32);
        self.put(at + 4, kind);
        self.put(at + 0x0C, hash);
        self.put(at + 0x10, 1);
        self.put(at + 0x14, place as u32);
        self.palettes.push(at);
        at
    }

    /// `palette` is a palette's record, or 0.
    pub fn texture(&mut self, hash: u32, tex0: u64, pixels: &[u8], palette: usize) -> usize {
        let at = self.room(0x70);
        let packet = self.add(&material(tex0));
        let pixels = self.add(pixels);
        self.put(at + 0x14, packet as u32);
        self.put(at + 0x4C, hash);
        self.put(at + 0x54, pixels as u32);
        self.put(at + 0x58, palette as u32);
        self.put(at + 0x5C, (tex0 >> 20 & 0x3F) as u32);
        self.textures.push(at);
        at
    }

    /// The library, `hash` being its name's.
    pub fn finish(mut self, hash: u32) -> Vec<u8> {
        for (at, all) in [
            (0x28, std::mem::take(&mut self.models)),
            (0x38, std::mem::take(&mut self.objects)),
            (0x48, std::mem::take(&mut self.textures)),
            (0x58, std::mem::take(&mut self.palettes)),
        ] {
            self.vector(at, &all);
        }
        let len = self.room(0) as u32;
        for (at, v) in [
            (0, 2),
            (4, len),
            (8, 0x10),
            (0x10, hash),
            (0x14, 2),
            (0x18, 3),
        ] {
            self.put(at, v);
        }
        self.data
    }
}

/// A packet that sets the register of the texture to draw with.
pub fn material(tex0: u64) -> Vec<u8> {
    let mut out = vec![0; 32];
    for (at, v) in [(0, 0x8001 | 1 << 60), (8, 0xE), (16, tex0), (24, 6)] {
        put(&mut out, at, &u64::to_le_bytes(v));
    }
    out
}
