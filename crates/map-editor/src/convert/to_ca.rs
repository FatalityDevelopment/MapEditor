//! A model of SOCOM II as a package of Combined Assault: a library, a bank of clips and a list of the names its
//! hashes are of. The two games' geometry and pixels are the same, so those bytes are copied and only what is round
//! them changes. Whether the game itself loads such a package is not known; the editor does.

use std::collections::HashMap;

use crate::{
    Res,
    bytes::{align, u16, u32},
    ca::{
        names::hash,
        writer::{Block, NewNode, Writer, material},
    },
    zipper::{
        character::{self, Skeleton},
        geo::Scene,
        model::{Unit, chains_of, parse_chains, read_batch, sent},
        motion::{self, Clip, Library},
        package::{Model, ModelKind, Package},
        texture,
        zdb::Archive,
    },
};

use super::Made;

/// What the names of the hashes are kept in.
pub const NAMES: u32 = u32::from_le_bytes(*b"NAMS");
const ASSET: u32 = u32::from_le_bytes(*b"ASST");
const CLIPS: u32 = u32::from_le_bytes(*b"BONE");

struct Job<'a> {
    p: &'a Package,
    m: &'a Model,
    name: &'a str,
    space: Option<&'a str>,
    out: Writer,
    names: Vec<String>,
    /// Each texture's record and register, or none when it is missing.
    textures: HashMap<String, Option<(usize, u64)>>,
    palettes: HashMap<(String, u32), usize>,
    warnings: Vec<String>,
}

/// The package's bytes, for a model that is to be called `name`, with clips by their names.
pub fn export(p: &Package, m: &Model, name: &str, clips: &[String]) -> Res<Made> {
    let mut job = Job {
        p,
        m,
        name,
        space: p.texture_namespace(&m.namespace).or(Some(&m.namespace)),
        out: Writer::default(),
        names: vec![name.to_owned()],
        textures: HashMap::new(),
        palettes: HashMap::new(),
        warnings: Vec::new(),
    };
    let (kind, resource, triangles) = if character::is_character(p, m) {
        ("character", "clib".to_owned(), job.character()?)
    } else {
        let (own_size, triangles) = job.object()?;
        let (kind, start) = match m.kind {
            ModelKind::Weapon => ("weapon", "weap_"),
            _ if own_size => ("prop", "scl_"),
            _ => ("prop", "prop_"),
        };
        (kind, format!("{start}{name}.rdr"), triangles)
    };
    let mut a = Archive::new_type1(6);
    a.add_resource(&resource, job.out.finish(hash(&resource)), ASSET, 29);
    if !clips.is_empty() {
        let library = Library::of(p);
        let found = clips
            .iter()
            .map(|c| Ok((c, motion::find(p, &library, c, None)?.0)));
        let found = found.collect::<Res<Vec<_>>>()?;
        job.names.extend(clips.iter().cloned());
        let all: Vec<_> = found.iter().map(|(n, c)| (n.as_str(), c)).collect();
        a.add_resource("bone_loader", bank(&all), CLIPS, 4);
    }
    let mut names = job.names;
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    a.add_resource("names", (names.join("\n") + "\n").into_bytes(), NAMES, 1);
    Ok(Made {
        file: format!("{}.ZDB", name.to_uppercase()),
        data: a.to_bytes(),
        kind,
        library: resource,
        triangles,
        textures: job.textures.values().flatten().count(),
        palettes: job.palettes.len(),
        clips: clips.to_vec(),
        warnings: job.warnings,
        files: Vec::new(),
    })
}

impl Job<'_> {
    /// A texture's record in the library, which it is put in the first time, and its register.
    fn texture(&mut self, name: &str) -> Res<Option<(usize, u64)>> {
        let key = name.to_lowercase();
        if let Some(known) = self.textures.get(&key) {
            return Ok(*known);
        }
        self.names.push(name.to_owned());
        let Some((data, file)) = self.p.texture_data(name, self.space) else {
            let text = format!("The package has no texture {name}, so it is left out.");
            self.warnings.push(text);
            self.textures.insert(key, None);
            return Ok(None);
        };
        let set = texture::values(data)?;
        let tex0 = set.iter().find(|v| v.1 == 6).map(|v| v.2);
        let tex0 = tex0.ok_or_else(|| format!("{name} does not say how it is drawn."))?;
        let mut palette = 0;
        if [0x13, 0x14].contains(&(tex0 >> 20 & 0x3F)) {
            let id = (tex0 >> 37 & 0x3FFF) as u32;
            let key = (file.namespace.clone(), id);
            palette = match self.palettes.get(&key) {
                Some(known) => *known,
                None => match self.p.palette_data(&file.namespace, id) {
                    Some((colors, kind)) => {
                        let hash = hash(&format!("texpal_{id}"));
                        let at = self.out.palette(hash, kind, colors);
                        self.palettes.insert(key, at);
                        at
                    }
                    None => {
                        let text = format!("{name} has colours, palette {id}, that are not there.");
                        self.warnings.push(text);
                        0
                    }
                },
            };
        }
        let len = u32(data, 4)? as usize;
        let pixels = crate::bytes::slice(data, texture::HEADER, len)?;
        let at = self.out.texture(hash(name), tex0, pixels, palette);
        self.textures.insert(key, Some((at, tex0)));
        Ok(Some((at, tex0)))
    }

    // -- characters

    fn character(&mut self) -> Res<usize> {
        let skeleton = character::skeleton(self.p, self.m)?;
        let z = self.p.file(&self.m.archive)?.zed()?;
        let d = &z.nodes[self.m.index].data;
        let start = character::start(z, self.m.index).ok_or("The model has no chain.")?;
        let mut data: Vec<u8> = Vec::new();
        let mut triangles = 0;
        for piece in character::raw_pieces(d, start)? {
            match piece {
                character::Raw::Section(texture) => {
                    self.texture(&texture)?;
                    data.resize(align(data.len(), 16), 0);
                    data.extend(hash(&texture).to_le_bytes());
                    data.extend([0; 12]);
                }
                character::Raw::Vertices(block) => {
                    data.resize(align(data.len(), 16), 0);
                    data.extend(self::vertices(block, &skeleton)?);
                }
                character::Raw::Draw(block) => {
                    data.extend(block);
                    triangles += character::triangles_of(block);
                }
            }
        }
        let object = self.out.skinned(&data);
        self.names
            .extend(skeleton.bones.iter().map(|b| b.name.clone()));
        let mut root = tree(&skeleton, 0);
        root.hash = hash(self.name);
        root.objects.push(object);
        self.out.model(&root);
        Ok(triangles)
    }

    // -- anything else

    /// Whether the batches say their size themselves, and the triangles.
    fn object(&mut self) -> Res<(bool, usize)> {
        let (p, m) = (self.p, self.m);
        let z = p.file(&m.archive)?.zed()?;
        let data = &z.nodes[m.index].data;
        let chains = parse_chains(data, &chains_of(z, m.index));
        if chains.is_empty() {
            return Err(format!("{} has nothing that draws it.", m.name));
        }
        let lens: HashMap<usize, usize> = sent(z, m.index, None)
            .into_iter()
            .map(|(_, at, len)| (at, len))
            .collect();
        let definition = p.definition(m);
        let scene = match definition {
            Some((f, node)) => Some((Scene::new(f.zed()?), node)),
            None => None,
        };
        let keys: Vec<&str> = chains.iter().map(|c| c.key.as_str()).collect();
        let places = scene
            .as_ref()
            .map(|(s, node)| s.placements(*node, &keys))
            .unwrap_or_default();
        let flags = scene.as_ref().and_then(|(s, node)| s.flags(*node));
        let own_size = flags.is_some_and(|f| Unit::of_flags(f) == Unit::Normalised)
            || places.values().any(|p| p.unit == Some(Unit::Normalised));
        let mut root = NewNode::new(hash(self.name));
        let mut triangles = 0;
        for c in &chains {
            let place = places.get(&c.key.to_lowercase());
            let (mut parts, mut textures) = (Vec::new(), Vec::new());
            let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
            let mut seen = Vec::new();
            for s in &c.sections {
                let texture = match &s.texture {
                    Some(name) => self.texture(name)?,
                    None => None,
                };
                let Some((record, tex0)) = texture else {
                    continue;
                };
                if !textures.contains(&record) {
                    textures.push(record);
                }
                let mut blocks = vec![Block {
                    kind: 6,
                    data: material(tex0),
                    before: [0; 2],
                }];
                for b in &s.batches {
                    if seen.contains(&b.offset) {
                        continue;
                    }
                    seen.push(b.offset);
                    let unit = place.and_then(|p| p.unit).unwrap_or(if own_size {
                        Unit::Normalised
                    } else {
                        Unit::Sixteenth
                    });
                    let read = read_batch(data, b, unit, &crate::matrix::IDENTITY)?;
                    for p in &read.positions {
                        for k in 0..3 {
                            low[k] = low[k].min(p[k]);
                            high[k] = high[k].max(p[k]);
                        }
                    }
                    let count = read.positions.len();
                    triangles += read.triangles.len();
                    blocks.push(Block {
                        kind: 3,
                        data: match b.colors {
                            Some((at, len)) if len > 0 => data[at..at + len].to_vec(),
                            _ => plain(count),
                        },
                        before: [0x0100_0103, 0x6E00_C006 | (count as u32 & 0xFF) << 16],
                    });
                    let len = lens.get(&b.offset).copied().unwrap_or(0);
                    let batch = data.get(b.offset..b.offset + len);
                    blocks.push(Block {
                        kind: 2,
                        data: batch.unwrap_or_default().to_vec(),
                        before: [0; 2],
                    });
                }
                if blocks.len() > 1 {
                    parts.push(blocks);
                }
            }
            if parts.is_empty() {
                continue;
            }
            let center = std::array::from_fn(|k| (low[k] + high[k]) / 2.);
            let object = self.out.object(center, &parts, &textures);
            let name = place.map_or(c.key.as_str(), |p| p.node);
            self.names.push(name.to_owned());
            let mut node = NewNode::new(hash(name));
            if let Some(p) = place {
                node.local = p.matrix;
            }
            node.objects.push(object);
            root.children.push(node);
        }
        self.out.model(&root);
        Ok((own_size, triangles))
    }
}

/// Colours of full brightness.
fn plain(count: usize) -> Vec<u8> {
    let mut out = vec![0x80; count * 4];
    out.resize(align(out.len(), 16), 0);
    out
}

/// The nodes of a skeleton from one of its bones.
fn tree(s: &Skeleton, bone: usize) -> NewNode {
    let mut out = NewNode::new(hash(&s.bones[bone].name));
    out.local = s.bones[bone].local;
    let under = s.bones.iter().enumerate();
    out.children = under
        .filter(|(_, b)| b.parent == Some(bone))
        .map(|(i, _)| tree(s, i))
        .collect();
    out
}

/// A block of vertices as Combined Assault has them: a word more before them, and the bone by its place among the
/// nodes, in place of its number.
fn vertices(block: &[u8], skeleton: &Skeleton) -> Res<Vec<u8>> {
    let id = u16(block, 12)? as i16 as i32;
    let count = u16(block, 14)? as usize;
    let bone = skeleton.bones.iter().position(|b| b.id == Some(id));
    let bone = bone.unwrap_or(0).saturating_sub(1) as u16;
    let mut out = Vec::new();
    out.extend(0x0100_0101u32.to_le_bytes());
    out.extend((0x6D00_8000 | ((2 + 2 * count) as u32 & 0xFF) << 16).to_le_bytes());
    out.extend(crate::bytes::slice(block, 8, 4)?);
    out.extend(bone.to_le_bytes());
    out.extend((count as u16).to_le_bytes());
    out.extend([0, 0, 0, 0, 0, 0, 0, 0x80]);
    out.extend(crate::bytes::slice(block, 16, 16 * count)?);
    out.extend(0x1700_0000u32.to_le_bytes());
    out.resize(align(out.len(), 16), 0);
    Ok(out)
}

/// A bank of clips.
pub fn bank(all: &[(&str, &Clip)]) -> Vec<u8> {
    use crate::bytes::{put_f32, put_u32};
    // Nothing is at 0, which stands for none.
    let mut out = vec![0; 16 + 0x60 * all.len()];
    for (i, (name, clip)) in all.iter().enumerate() {
        let record = 16 + 0x60 * i;
        let tracks = &clip.tracks[..clip.tracks.len().min(40)];
        let first = out.len();
        out.resize(first + 16 * tracks.len(), 0);
        let last = out.len();
        for (t, track) in tracks.iter().enumerate() {
            let (places, turns) = track.keys();
            let mut at = [0; 2];
            at[0] = out.len();
            out.extend(
                places
                    .iter()
                    .flat_map(|p| p[..3].iter())
                    .flat_map(|v| v.to_le_bytes()),
            );
            out.resize(align(out.len(), 4), 0);
            at[1] = out.len();
            out.extend(turns.iter().flatten().flat_map(|v| v.to_le_bytes()));
            out.resize(align(out.len(), 4), 0);
            let record = first + 16 * t;
            put_u32(&mut out, record, hash(track.name()));
            put_u32(&mut out, record + 4, at[0] as u32);
            put_u32(&mut out, record + 8, at[1] as u32);
            let counts = (3 * places.len()) | ((4 * turns.len()) << 16);
            put_u32(&mut out, record + 12, counts as u32);
        }
        for (at, v) in [
            (0, first as u32),
            (4, last as u32),
            (8, last as u32),
            (0x20, 0x2017_0000),
            (0x24, hash(name)),
        ] {
            put_u32(&mut out, record + at, v);
        }
        put_f32(&mut out, record + 0x2C, clip.seconds);
        out.resize(align(out.len(), 16), 0);
    }
    out
}
