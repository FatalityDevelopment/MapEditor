//! What a package made for SOCOM II is built on and written with: pieces of the game's own maps, the blocks its
//! characters and objects are drawn from, and its libraries' files.

use std::path::{Path, PathBuf};

use crate::{
    Res,
    bytes::{put, put_f32, put_u32, slice, u32},
    matrix::{Matrix, Vec3},
    picture::Picture,
    store,
    zipper::{
        character::{self, Skeleton},
        encode,
        geo::Scene,
        layout::{Geometry, put_i16},
        motion::{self, Clip},
        pack::{Library, group, leaf},
        package::{File, Package, Role},
        save,
        texture::{self, HEADER},
        zed::{Tree, Zed},
    },
};

use super::Made;

/// How a pack is made.
#[derive(Clone, Debug)]
pub struct Options {
    /// The pack's name, as [`save::check_pack_name`] wants it.
    pub pack: String,
    /// What the model is called in the game.
    pub name: String,
    pub clips: Vec<String>,
    /// The widest and highest a texture of an object is.
    pub most: usize,
}

/// SOCOM II's `RUN` folder, where the pieces come from.
pub struct Templates {
    run: PathBuf,
}

/// The game's soldier that characters are made in the place of.
pub const SOLDIER: &str = "alg_UN01";
const SHARED: &str = "MOTION_P.ZAR";

/// What a character is made on.
pub struct Body {
    pub library: Library,
    pub definition: Tree,
    pub skeleton: Skeleton,
    pub samples: Samples,
}

/// Textures of 8 and of 16 bits, whose headers and registers new ones have.
pub struct Samples {
    indexed: Vec<u8>,
    direct: Vec<u8>,
}

/// What an object is made on.
pub struct Object {
    pub library: Library,
    pub name: &'static str,
    /// The block that says how it is drawn, and what is sent before it.
    pub material: Vec<u8>,
    pub sent: [u32; 2],
}

fn top(z: &Zed, name: &str) -> Res<usize> {
    let parents = z.parents();
    let is = |i: &usize| parents[*i].is_none() && z.nodes[*i].name.eq_ignore_ascii_case(name);
    let found = (0..z.nodes.len()).find(is);
    found.ok_or_else(|| format!("The game's own file has no {name}, which is needed."))
}

fn under(z: &Zed, parent: usize, name: &str) -> Res<usize> {
    let found = z.child(parent, name);
    found.ok_or_else(|| format!("The game's own file has no {name}, which is needed."))
}

fn texdat(z: &Zed, texture: usize) -> Res<Vec<u8>> {
    let at = texture::data_of(z, texture).ok_or("The game's own texture has no pixels.")?;
    Ok(z.nodes[at].data.clone())
}

impl Templates {
    /// `path` is a disc image of SOCOM II, a folder with what is on the disc, or its `RUN` folder.
    pub fn open(path: &Path) -> Res<Self> {
        let has = |p: &Path| {
            ["MP52.ZDB", SHARED]
                .iter()
                .all(|n| store::is_file(&p.join(n)))
        };
        let run = [path.to_owned(), path.join("RUN")]
            .into_iter()
            .find(|p| has(p));
        let run = run.ok_or_else(|| {
            format!(
                "{} is not SOCOM II: it has no RUN folder with MP52.ZDB and {SHARED}.",
                path.display()
            )
        })?;
        Ok(Self { run })
    }

    fn package(&self, name: &str) -> Res<Package> {
        Package::open(&self.run.join(name))
    }

    pub fn body(&self) -> Res<Body> {
        let p = self.package("MP52.ZDB")?;
        let of = |p: &'_ Package, name: &str| -> Res<Zed> { Ok(p.file(name)?.zed()?.clone()) };
        let geo = of(&p, "CLIB_GEO.ZED")?;
        let soldier = under(&geo, top(&geo, "models")?, SOLDIER)?;
        let textures = of(&p, "CLIB_TXR.ZED")?;
        let first = textures.children(top(&textures, "textures")?);
        let first = *first
            .first()
            .ok_or("SOCOM II's characters have no textures.")?;
        let others = of(&self.package("M53.ZDB")?, "CLIB_TXR.ZED")?;
        let skin = under(&others, top(&others, "textures")?, "alban_ter03_sleave.tif")?;
        Ok(Body {
            library: library_of(&p, "CLIB_GEO.ZED")?,
            definition: geo.copy(soldier),
            skeleton: Skeleton::read(&Scene::new(&geo), soldier),
            samples: Samples {
                indexed: texdat(&textures, first)?,
                direct: texdat(&others, skin)?,
            },
        })
    }

    /// `kind` is a weapon, a vehicle or a prop.
    pub fn object(&self, kind: &str) -> Res<Object> {
        let (map, name, file, model) = match kind {
            "weapon" => ("M51.ZDB", "WEAP", "WEAP", "m4Acarbine_203"),
            "vehicle" => ("MP61.ZDB", "BCAR", "BCAR", "humvee"),
            _ => ("MP61.ZDB", "PROP", "MP61", "sandbags"),
        };
        let p = self.package(map)?;
        let file = format!("{file}_MDL.ZED");
        let z = p.file(&file)?.zed()?;
        let at = top(z, model)?;
        let d = &z.nodes[at].data;
        let first = z.children(at).first().map(|c| &z.nodes[*c].data);
        let chain = u32(first.ok_or("SOCOM II's model has no chain.")?, 0)? as usize;
        for i in 1..=u32(d, chain)? as usize & 0xFFFF {
            let tag = chain + 16 * i;
            let word = u32(d, tag)?;
            if word >> 16 & 0x3FF == 3 {
                let len = 16 * (word & 0xFFFF) as usize;
                return Ok(Object {
                    library: library_of(&p, &file)?,
                    name,
                    material: slice(d, u32(d, tag + 4)? as usize, len)?.to_vec(),
                    sent: [u32(d, tag + 8)?, u32(d, tag + 12)?],
                });
            }
        }
        Err(format!("SOCOM II's {model} does not say how it is drawn."))
    }

    /// A file of clips with none in it, and the clip whose bones a new one has.
    fn clips(&self) -> Res<(Zed, Clip)> {
        let path = self.run.join(SHARED);
        let d = store::read(&path).map_err(|e| format!("{SHARED} cannot be read: {e}"))?;
        let z = Zed::parse(&d)?;
        let stand = z.find("seal_stand").ok_or("SOCOM II has no seal_stand.")?;
        Ok((z.empty(), Clip::parse(&z.nodes[stand].data)?))
    }
}

fn library_of(p: &Package, file: &str) -> Res<Library> {
    let f: &File = p.file(file)?;
    debug_assert!(matches!(f.role, Role::Scene | Role::Models));
    Library::of(p, &f.namespace)
}

// -- characters

/// How much a vertex follows a bone, by its number, and its place and normal in that bone's space.
pub type Part = (i32, Vec3, Vec3, f32);

/// Triangles whose vertices fit the unit that draws them.
pub struct Skinned {
    pub vertices: Vec<Vec<Part>>,
    pub triangles: Vec<[u8; 3]>,
    /// As they are stored.
    pub uvs: Vec<[f32; 2]>,
}

pub struct Drawn {
    /// The texture's name.
    pub texture: String,
    pub groups: Vec<Skinned>,
}

fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Shares that make a whole of 32767, and at most four of them.
fn shares(mut parts: Vec<Part>) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    // Bones that became the same are one, between them.
    for p in parts.drain(..).filter(|p| p.3 > 0.) {
        match out.iter_mut().find(|o| o.0 == p.0) {
            Some(o) => {
                let whole = o.3 + p.3;
                for k in 0..3 {
                    o.1[k] = (o.1[k] * o.3 + p.1[k] * p.3) / whole;
                    o.2[k] = (o.2[k] * o.3 + p.2[k] * p.3) / whole;
                }
                o.3 = whole;
            }
            None => out.push(p),
        }
    }
    out.sort_by(|a, b| b.3.total_cmp(&a.3));
    out.truncate(4);
    let sum: f32 = out.iter().map(|p| p.3).sum();
    out.iter_mut()
        .for_each(|p| p.3 = (p.3 / sum * 32767.).round());
    let rest = 32767. - out.iter().map(|p| p.3).sum::<f32>();
    if let Some(first) = out.first_mut() {
        first.3 += rest;
    }
    out
}

/// The blocks of a group: the vertices for each bone, by its number, and what draws them.
fn blocks_of(g: Skinned) -> (Vec<(i32, Vec<u8>)>, Vec<u8>) {
    let vertices: Vec<Vec<Part>> = g.vertices.into_iter().map(shares).collect();
    // The bone most of them follow is first: its block starts every vertex, and the others add to them.
    let mut bones: Vec<(i32, usize)> = Vec::new();
    for p in vertices.iter().flatten() {
        match bones.iter_mut().find(|b| b.0 == p.0) {
            Some(b) => b.1 += 1,
            None => bones.push((p.0, 1)),
        }
    }
    bones.sort_by_key(|b| std::cmp::Reverse(b.1));
    let count = bones.len();
    let blocks = bones.iter().enumerate().map(|(i, (bone, _))| {
        let entries = vertices.iter().enumerate().filter_map(|(slot, parts)| {
            match parts.iter().find(|p| p.0 == *bone) {
                Some(p) => Some((slot, p.1, p.2, p.3)),
                None => (i == 0).then_some((slot, [0.; 3], [0.; 3], 0.)),
            }
        });
        let flags = match i {
            0 if count == 1 => 6,
            0 => 2,
            i if i + 1 == count => 5,
            _ => 1,
        };
        let entries: Vec<_> = entries.collect();
        let block = character::vertex_block(flags, *bone, g.triangles.len(), &entries);
        (*bone, block)
    });
    let mut registers = words(&[0x8000, 0x303E_C000, 0x412, 0, 0x8000, 0x303D_C000, 0x412, 0]);
    registers.resize(64, 0);
    let registers = registers.first_chunk().expect("64 bytes");
    let blocks = blocks.collect();
    let draw = character::draw_block(registers, &g.triangles, &g.uvs);
    (blocks, draw)
}

/// A character's record and its bones, called `name`.
pub fn character(name: &str, body: &Body, all: Vec<Drawn>) -> (Tree, Tree) {
    let mut d = Vec::new();
    let mut tags: Vec<[u32; 4]> = Vec::new();
    for s in all {
        tags.push([0x1006_0000, d.len() as u32, 0, 0]);
        d.extend(name_field(&s.texture));
        for g in s.groups {
            let (vertices, draw) = blocks_of(g);
            let count = vertices.len() as u32;
            for (bone, block) in vertices {
                let len = (block.len() / 16) as u32;
                let sent = u32(&block, 12).unwrap_or(0);
                tags.push([0x3009_0004, bone as u32, 0x0100_0101, 0x6C04_8000]);
                tags.push([0x300A_0000 | len, d.len() as u32, sent & 0xFFFF, sent >> 16]);
                d.extend(block);
            }
            let len = (draw.len() / 16) as u32;
            tags.push([0x300B_0000 | len, d.len() as u32, 2 * count, 0]);
            d.extend(draw);
        }
    }
    let start = d.len() as u32;
    d.extend(words(&[0x7000_0000 | tags.len() as u32, 0, 0, 0]));
    d.extend(words(tags.as_flattened()));
    let number = |name: &str, v: u32| leaf(name, v.to_le_bytes().to_vec());
    let matrices = body.skeleton.bones.iter().filter_map(|b| b.id).max();
    let mesh = Tree {
        name: format!("MESH_{name}"),
        data: d,
        children: vec![
            number(&format!("MESH_{name}_START"), start),
            number("ref_count", tags.len() as u32),
            number("mtx_count", matrices.map_or(0, |m| m as u32 + 1).max(26)),
        ],
    };
    let mut bones = body.definition.clone();
    name.clone_into(&mut bones.name);
    (mesh, bones)
}

// -- objects

/// A texture's name and what is drawn with it: the vertices' colours and the geometry.
#[derive(Clone)]
pub struct Section {
    pub texture: String,
    pub batches: Vec<(Vec<[u8; 4]>, Geometry)>,
}

/// What a scene says about one drawing of an object.
pub struct Visual {
    /// `N<node>_<drawing>`.
    pub key: String,
    pub sections: Vec<Section>,
    pub middle: Vec3,
}

impl Visual {
    pub fn copy(&self) -> Vec<Section> {
        self.sections.clone()
    }

    pub fn counts(&self) -> (usize, usize) {
        let all = self.sections.iter().flat_map(|s| &s.batches);
        all.fold((0, 0), |(v, t), (_, g)| {
            (v + g.vertices.len(), t + g.triangles.len())
        })
    }

    /// Its record under `visuals`.
    pub fn record(&self, weapon: bool) -> Tree {
        let (vertices, triangles) = self.counts();
        let mut d = vec![0; 24];
        put_u32(&mut d, 0, if weapon { 0x000B_C0FA } else { 0x0009_C0FA });
        put(&mut d, 8, &(triangles.min(0xFFFF) as u16).to_le_bytes());
        put(&mut d, 10, &(vertices.min(0xFFFF) as u16).to_le_bytes());
        for (k, v) in self.middle.into_iter().enumerate() {
            put_f32(&mut d, 12 + k * 4, v);
        }
        group("vis", vec![leaf("vparams", d)])
    }
}

/// A scene node's `nparams`: its place, the object's box, its kind and its flags.
pub fn placement(m: &Matrix, [low, high]: [Vec3; 2], kind: u32, flags: u32) -> Tree {
    let mut d = vec![0; 96];
    for (k, v) in m.iter().enumerate() {
        let v = if k % 4 == 3 { [0., 1.][k / 15] } else { *v };
        put_f32(&mut d, k * 4, v);
    }
    for k in 0..3 {
        put_f32(&mut d, 64 + k * 4, low[k]);
        put_f32(&mut d, 76 + k * 4, high[k]);
    }
    put_u32(&mut d, 88, kind);
    put_u32(&mut d, 92, flags);
    leaf("nparams", d)
}

pub fn name_field(name: &str) -> Vec<u8> {
    let mut out = crate::bytes::to_latin1(name);
    out.push(0);
    out.resize(out.len().next_multiple_of(16), 0);
    out
}

/// The record that draws an object: of each node the geometry and materials of its drawings, then their colours and
/// chains.
pub fn object(name: &str, visuals: &[Visual], o: &Object) -> Res<Tree> {
    let mut d = Vec::new();
    let mut children = Vec::new();
    let node = |v: &Visual| v.key.split('_').next().unwrap_or_default().to_owned();
    for of_node in visuals.chunk_by(|a, b| node(a) == node(b)) {
        let mut places = Vec::new();
        for v in of_node {
            let mut geometry = Vec::new();
            for (_, g) in v.sections.iter().flat_map(|s| &s.batches) {
                let block = g.to_bytes()?;
                geometry.push((d.len() as u32, (block.len() / 16) as u32));
                d.extend(block);
            }
            let mut names = Vec::new();
            for s in &v.sections {
                let material = d.len() as u32;
                d.extend(&o.material);
                names.push([material, d.len() as u32]);
                d.extend(name_field(&s.texture));
            }
            places.push((geometry.into_iter(), names));
        }
        for (v, (mut geometry, names)) in of_node.iter().zip(places) {
            let mut tags = Vec::new();
            for (s, [material, name]) in v.sections.iter().zip(names) {
                tags.push([0x1006_0000, name, 0, 0]);
                let len = (o.material.len() / 16) as u32;
                tags.push([0x3003_0000 | len, material, o.sent[0], o.sent[1]]);
                for (colors, _) in &s.batches {
                    let at = d.len() as u32;
                    d.extend(colors.as_flattened());
                    d.resize(d.len().next_multiple_of(16), 0);
                    let len = (d.len() as u32 - at) / 16;
                    let send = 0x6E00_C006 | (colors.len() as u32 & 0xFF) << 16;
                    tags.push([0x3004_0000 | len, at, 0x0100_0103, send]);
                    let (at, len) = geometry.next().expect("one for each batch");
                    tags.push([0x3002_0000 | len, at, 0, 0]);
                }
            }
            children.push(leaf(&v.key, (d.len() as u32).to_le_bytes().to_vec()));
            d.extend(words(&[tags.len() as u32, 0, 0, 0]));
            d.extend(words(tags.as_flattened()));
        }
    }
    Ok(Tree {
        name: name.into(),
        data: d,
        children,
    })
}

/// A vertex as geometry stores it.
pub fn vertex(place: Vec3, normal: Vec3, uv: [f32; 2]) -> [u8; 16] {
    let mut v = [0; 16];
    for (at, x) in [
        (0, place[0]),
        (2, place[1]),
        (4, place[2]),
        (6, normal[0] * 32767.),
        (8, uv[0] * 4096.),
        (10, uv[1] * 4096.),
        (12, normal[1] * 32767.),
        (14, normal[2] * 32767.),
    ] {
        put_i16(&mut v, at, x);
    }
    v
}

// -- textures

/// The pixels of a texture, from the lowest row as SOCOM II has them.
pub enum Pixels {
    /// Places in a palette of the pack, by its number, and whether its colours have 32 bits.
    Indexed(Vec<u8>, u32, bool),
    /// 16 bits each.
    Direct(Vec<u8>),
}

/// The textures of a pack and their palettes, numbered as they are added.
pub struct Pictures {
    first: u32,
    pub textures: Vec<Tree>,
    pub palettes: Vec<Tree>,
}

impl Pictures {
    pub fn new(pack: &str) -> Self {
        Self {
            first: crate::zipper::pack::first_palette(pack),
            textures: Vec::new(),
            palettes: Vec::new(),
        }
    }

    /// Adds a palette of `kind` (0x400: 32 bits a colour) and answers its number.
    pub fn palette(&mut self, kind: u32, colors: &[u8]) -> u32 {
        let id = self.first + self.palettes.len() as u32;
        let record = vec![
            leaf("par", words(&[id, kind])),
            leaf("buf", colors.to_vec()),
        ];
        self.palettes.push(group(&format!("texpal_{id}"), record));
        id
    }

    /// Adds a texture. `like` is the register it was drawn with in another game, whose way of drawing it keeps.
    pub fn texture(
        &mut self,
        name: &str,
        [w, h]: [usize; 2],
        pixels: Pixels,
        like: Option<u64>,
        samples: &Samples,
    ) -> Res<()> {
        let sample = match pixels {
            Pixels::Indexed(..) => &samples.indexed,
            Pixels::Direct(_) => &samples.direct,
        };
        let number = self.textures.len() as u32 + 1;
        let tail = texture::parse_header(sample)?.tail;
        let mut d = sample[..HEADER].to_vec();
        let (pixels, form, palette) = match pixels {
            Pixels::Indexed(p, id, wide) => {
                d[0x0F] = if wide { 0x13 } else { d[0x0F] };
                (p, 0x13, id)
            }
            Pixels::Direct(p) => (p, 0x02, 0),
        };
        put(&mut d, 0, &(w as u16).to_le_bytes());
        put(&mut d, 2, &(h as u16).to_le_bytes());
        put_u32(&mut d, 4, pixels.len() as u32);
        put_u32(&mut d, 8, number);
        d.extend(pixels);
        d.extend(&sample[tail..]);
        // Where it is, its size and kind are its own; from another game also how its palette is.
        let mut own: u64 = 0x3FFF | 0x3F << 14 | 0x3F << 20 | 0xFF << 26 | 0x3FFF << 37;
        if like.is_none() {
            own |= 0xF << 51 | 1 << 55 | 0x1F << 56;
        }
        for (at, register, v) in texture::values(&d)? {
            let v = match register {
                6 => {
                    like.unwrap_or(v) & !own
                        | number as u64
                        | ((w / 64).max(1) as u64) << 14
                        | form << 20
                        | (w.ilog2() as u64) << 26
                        | (h.ilog2() as u64) << 30
                        | (palette as u64) << 37
                }
                // No smaller copies.
                0x14 => v & !(7 << 2),
                0x34 | 0x35 => 0,
                _ => continue,
            };
            put(&mut d, at, &v.to_le_bytes());
        }
        self.textures.push(group(name, vec![leaf("texdat", d)]));
        Ok(())
    }

    /// Adds a picture with a palette of its own, made to fit in `most`.
    pub fn picture(&mut self, name: &str, p: &Picture, most: usize, s: &Samples) -> Res<()> {
        let fit = |v: usize| v.next_power_of_two().min(most).max(8);
        let p = p.resized(fit(p.width), fit(p.height));
        let colors = encode::colors_of(&p.rgba);
        let rows = p.rgba.chunks_exact(p.width * 4).rev();
        let pixels = encode::indices(&rows.flatten().copied().collect::<Vec<_>>(), &colors);
        let id = self.palette(0x400, &encode::palette(&colors, true));
        let pixels = Pixels::Indexed(pixels, id, true);
        self.texture(name, [p.width, p.height], pixels, None, s)
    }
}

// -- clips

type Turn = [f64; 4];

fn even(q: Turn) -> Turn {
    let long = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if long > 1e-9 {
        q.map(|v| v / long)
    } else {
        [0., 0., 0., 1.]
    }
}

pub fn turn_of(q: [f32; 4]) -> Turn {
    even(q.map(f64::from))
}

pub fn after(a: Turn, b: Turn) -> Turn {
    even([
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ])
}

fn back(q: Turn) -> Turn {
    [-q[0], -q[1], -q[2], q[3]]
}

pub fn turned(q: Turn, v: Vec3) -> Vec3 {
    let m = motion::matrix([0.; 3], q.map(|v| v as f32));
    crate::matrix::apply(&m, v)
}

/// What each bone of SOCOM II's clips is under.
pub const PARENTS: [(&str, &str); 26] = [
    ("hips", "skel_root"),
    ("rthigh", "hips"),
    ("rcalf", "rthigh"),
    ("rfoot", "rcalf"),
    ("rtoe", "rfoot"),
    ("lthigh", "hips"),
    ("lcalf", "lthigh"),
    ("lfoot", "lcalf"),
    ("ltoe", "lfoot"),
    ("aimnodes", "hips"),
    ("spinelo", "aimnodes"),
    ("spinehi", "spinelo"),
    ("rshoulder_wgt", "spinehi"),
    ("rscap", "spinehi"),
    ("rbicep", "spinehi"),
    ("rforearm", "rbicep"),
    ("rhand", "rforearm"),
    ("rifle", "rhand"),
    ("neck", "spinehi"),
    ("head", "neck"),
    ("lshoulder_wgt", "spinehi"),
    ("lscap", "spinehi"),
    ("lbicep", "spinehi"),
    ("lforearm", "lbicep"),
    ("lhand", "lforearm"),
    ("do_not_use", "hips"),
];

pub fn parent_of(bone: &str) -> Option<&'static str> {
    PARENTS.iter().find(|p| p.0 == bone).map(|p| p.1)
}

/// What a clip of another game has a bone of SOCOM II's do.
pub trait Moves {
    /// How long it is, and its frames less one.
    fn time(&self) -> (f32, usize);
    /// How the bone is turned in the model at a frame; none for one that stays as SOCOM II has it.
    fn turn(&mut self, frame: usize, bone: &str) -> Option<Turn>;
    /// Where the hips are under the root, given where they stand and how the root is turned.
    fn hips(&mut self, frame: usize, stand: Vec3, root: Turn) -> Option<Vec3>;
}

/// The clip on the bones of `stand`: the root is still and the hips move.
fn onto(stand: &Clip, m: &mut dyn Moves) -> Res<Clip> {
    let (seconds, frames) = m.time();
    let frames = frames.max(1);
    let names: Vec<&str> = stand.tracks.iter().map(|t| t.name()).collect();
    let still: Vec<_> = stand.tracks.iter().map(|t| t.sample(0.)).collect();
    let place = |name: &str| names.iter().position(|n| *n == name);
    let root = place("skel_root").map_or([0., 0., 0., 1.], |i| turn_of(still[i].1));
    let above: Vec<Option<usize>> = names.iter().map(|n| place(parent_of(n)?)).collect();
    // Each bone after what it is under.
    let mut order: Vec<usize> = Vec::new();
    while order.len() < names.len() {
        let ready = |i: &usize| !order.contains(i) && above[*i].is_none_or(|p| order.contains(&p));
        let next: Vec<usize> = (0..names.len()).filter(ready).collect();
        if next.is_empty() {
            break;
        }
        order.extend(next);
    }
    let mut turns: Vec<Vec<Turn>> = vec![Vec::new(); names.len()];
    let mut places = Vec::new();
    for frame in 0..=frames {
        let mut world = vec![root; names.len()];
        let mut hips = [0., 0., 0., 1.];
        for i in &order {
            let name = names[*i];
            if name == "skel_root" {
                turns[*i].push(root);
                continue;
            }
            let parent = above[*i].map_or(root, |p| world[p]);
            let local = match m.turn(frame, name) {
                Some(w) => after(back(parent), w),
                None if name == "aimnodes" => back(hips),
                None => turn_of(still[*i].1),
            };
            if name == "hips" {
                hips = local;
                places.extend(m.hips(frame, still[*i].0, root));
            }
            world[*i] = after(parent, local);
            turns[*i].push(local);
        }
    }
    let keys = names.iter().zip(turns).map(|(name, turns)| {
        let moves = *name == "hips" && places.len() == frames + 1;
        let same = turns.iter().all(|t| *t == turns[0]);
        let turns = if same && !moves { &turns[..1] } else { &turns };
        let places = if moves { places.clone() } else { Vec::new() };
        let turns = turns.iter().map(|t| t.map(|v| v as f32)).collect();
        (places, turns)
    });
    stand.with_keys(seconds, frames, keys.collect())
}

// -- the pack

/// A pack's files as they are made.
pub struct Pack<'a> {
    o: &'a Options,
    files: Vec<(String, Vec<u8>)>,
    pub made: Made,
}

impl<'a> Pack<'a> {
    pub fn new(o: &'a Options, kind: &'static str) -> Res<Self> {
        save::check_pack_name(&o.pack)?;
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if !(1..=31).contains(&o.name.len()) || !o.name.bytes().all(plain) {
            return Err("The model's name is 1 to 31 letters, digits and _.".into());
        }
        Ok(Self {
            o,
            files: Vec::new(),
            made: Made {
                file: format!("{}.CDB", o.pack.to_uppercase()),
                data: Vec::new(),
                kind,
                library: String::new(),
                triangles: 0,
                textures: 0,
                palettes: 0,
                clips: Vec::new(),
                warnings: Vec::new(),
                files: Vec::new(),
            },
        })
    }

    pub fn library(&mut self, name: &str, l: &Library, p: Pictures, scene: Tree, model: Tree) {
        self.made.textures = p.textures.len();
        self.made.palettes = p.palettes.len();
        name.clone_into(&mut self.made.library);
        l.write(
            name,
            p.textures,
            p.palettes,
            vec![scene],
            vec![model],
            &mut self.files,
        );
    }

    pub fn clips(&mut self, t: &Templates, all: Vec<(String, Box<dyn Moves + '_>)>) -> Res<()> {
        if all.is_empty() {
            return Ok(());
        }
        let (mut z, stand) = t.clips()?;
        for (name, mut moves) in all {
            let name: String = name.chars().take(63).collect();
            z.add(&leaf(&name, onto(&stand, &mut *moves)?.to_bytes()));
            self.made.clips.push(name);
        }
        self.files.push(("MOTION_S.ZAR".into(), z.to_bytes()));
        Ok(())
    }

    pub fn finish(mut self) -> Res<Made> {
        let pack = self.o.pack.to_uppercase();
        let paths: Vec<_> = self
            .files
            .iter()
            .map(|f| format!("RUN\\MP\\{pack}\\{}", f.0))
            .collect();
        let all = paths.iter().zip(&self.files);
        self.made.data = save::memory_card_pack(all.map(|(p, f)| (p.as_str(), f.1.as_slice())))?;
        self.made.files = self.files;
        Ok(self.made)
    }
}
