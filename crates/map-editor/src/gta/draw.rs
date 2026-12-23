//! What San Andreas' models draw: things hang from their frames, a car's wheel at each of its axles, and people are
//! worn on their bones.

use std::{collections::HashMap, sync::Arc};

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, Vec3, apply, apply_direction, inverse, multiply},
    zipper::{
        character::{Bone, Follows, Skeleton, Skin},
        model::Chunk,
        package::Model,
    },
};

use super::{
    Shelf,
    clothes::OUTFIT,
    clump::{Clump, Geometry, Split},
    placed::UP,
};

/// People look the other way than those of other games.
const AROUND: Matrix = [
    -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
];
/// From the game's space to the one people are made in, and back.
const STANDING: Matrix = [
    -1., 0., 0., 0., 0., 0., 1., 0., 0., 1., 0., 0., 0., 0., 0., 1.,
];
/// Parts with the same vertices are told apart in edits by this many more.
const AGAIN: usize = 1 << 28;

/// The names a part's materials have for their textures.
type Named<'a> = Box<dyn Fn(&Geometry, usize) -> Option<String> + 'a>;

/// Where a chunk's vertices are in the file: the split, and what edits have to know of it.
pub struct Source {
    pub geometry: usize,
    pub split: usize,
}

/// The place in the file that a chunk's name in edits means.
pub fn source_of(c: &Clump, offset: usize) -> Option<Source> {
    let at = offset % AGAIN;
    c.geometries.iter().enumerate().find_map(|(geometry, g)| {
        let split = g.splits.iter().position(|s| s.at == at)?;
        Some(Source { geometry, split })
    })
}

/// Broken parts, and those for far away and a gun's flash.
fn is_other(name: &str) -> bool {
    let n = name.to_lowercase();
    ["_dam", "_vlo", "_lo"].iter().any(|e| n.ends_with(e)) || n.contains("gunflash")
}

/// The axle a frame is for: at the front, in the middle or at the back, and whether it is on the left.
fn axle(name: &str) -> Option<(bool, bool)> {
    let n = name.to_lowercase();
    let own = n.strip_prefix("wheel_")?.strip_suffix("_dummy")?.as_bytes();
    let is_one =
        own.len() >= 2 && matches!(own[0], b'r' | b'l') && matches!(own[1], b'f' | b'm' | b'b');
    is_one.then(|| (own[1] == b'f', own[0] == b'l'))
}

/// Colours by a material's, where 0x80 is full.
fn colors(d: &[u8], s: &Split, by: [u8; 4]) -> Option<Vec<[u8; 4]>> {
    if by == [255; 4] && s.batches.iter().all(|b| b.colors.is_none()) {
        return None;
    }
    let of = |v: [f32; 4]| {
        let k = |k: usize| (v[k] * by[k] as f32 * 128. / (255. * 255.)).round() as u8;
        [k(0), k(1), k(2), k(3)]
    };
    let all = s
        .batches
        .iter()
        .flat_map(|b| (0..b.count).map(move |v| of(b.colors.map_or([255.; 4], |s| s.all(d, v)))));
    Some(all.collect())
}

/// A split's chunk without its places and normals.
fn start(
    d: &[u8],
    g: &Geometry,
    s: &Split,
    by: [u8; 4],
    seen: &mut HashMap<usize, usize>,
) -> Chunk {
    let count = seen.entry(s.at).or_default();
    let offset = s.at + *count * AGAIN;
    *count += 1;
    let mut out = Chunk {
        offset,
        colors: colors(d, s, by),
        blend: (by[3] < 255).then_some(true),
        ..Chunk::default()
    };
    let mut first = 0;
    for b in &s.batches {
        let uv = |v: usize| {
            let own = b.uvs.map_or([0., 1.], |s| s.all::<2>(d, v));
            [own[0], 1. - own[1]]
        };
        out.uvs.extend((0..b.count).map(uv));
        for t in b.triangles(d, g.strip) {
            let t = t.map(|v| u16::try_from(first + v));
            if let [Ok(a), Ok(b), Ok(c)] = t {
                out.triangles.push([a, b, c]);
            }
        }
        first += b.count;
    }
    out
}

/// The places and normals of a split, as the file has them.
fn corners(d: &[u8], s: &Split) -> Vec<(Vec3, Vec3)> {
    let all = s.batches.iter().flat_map(|b| {
        (0..b.count).map(move |v| {
            let own = |s: Option<super::clump::Stream>| s.map(|s| s.all::<3>(d, v));
            (
                own(b.positions).unwrap_or_default(),
                own(b.normals).unwrap_or([0., 1., 0.]),
            )
        })
    });
    all.collect()
}

pub fn is_worn(c: &Clump) -> bool {
    c.geometries.iter().any(|g| !g.bones.is_empty())
}

/// A model that is not worn on bones.
fn thing(shelf: &Shelf, m: &Model, d: &[u8], c: &Clump) -> Vec<Chunk> {
    let worlds = c.worlds();
    let name = |f: usize| c.frames.get(f).map_or("", |f| f.name.as_str());
    let has_own = c.atomics.iter().any(|a| !is_other(name(a.0)));
    let is_car = shelf.is_car(m);
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for (frame, geometry) in &c.atomics {
        let Some(g) = c.geometries.get(*geometry) else {
            continue;
        };
        if has_own && is_other(name(*frame)) {
            continue;
        }
        let mut draw = |visual: &str, world: &Matrix| {
            let world = multiply(&UP, world);
            for s in &g.splits {
                let by = shelf.color(m, g, s.material);
                let mut chunk = start(d, g, s, by, &mut seen);
                chunk.visual = visual.to_owned();
                chunk.texture = shelf.texture_of(m, g, s.material);
                chunk.matrix = world;
                for (p, n) in corners(d, s) {
                    chunk.positions.push(apply(&world, p));
                    chunk.normals.push(apply_direction(&world, n));
                }
                if !chunk.triangles.is_empty() {
                    out.push(chunk);
                }
            }
        };
        let above = c.frames.get(*frame).and_then(|f| f.parent);
        let on = above.map_or("", name);
        let is_wheel = name(*frame).to_lowercase().starts_with("wheel");
        if !(is_car && is_wheel && ["wheel_rf_dummy", "wheel_rf1_dummy"].contains(&on)) {
            let world = worlds.get(*frame).unwrap_or(&IDENTITY);
            draw(name(*frame), world);
            continue;
        }
        // The one wheel there is goes on every axle that has none of its own.
        let sizes = shelf.wheels(&m.name);
        for (i, f) in c.frames.iter().enumerate() {
            let Some((front, left)) = axle(&f.name) else {
                continue;
            };
            let taken = |a: &(usize, usize)| {
                a.0 == i || c.frames.get(a.0).is_some_and(|f| f.parent == Some(i))
            };
            if Some(i) != above && c.atomics.iter().any(taken) {
                continue;
            }
            let size = sizes[!front as usize];
            let side = if left { -size } else { size };
            let mut own = IDENTITY;
            (own[0], own[5], own[10]) = (side, side, size);
            let own = multiply(&own, &c.frames[*frame].local);
            draw(&f.name, &multiply(&worlds[i], &own));
        }
    }
    out
}

/// The bones of a model that is worn: its frames, turned to stand and look as others do. The first bone is in the
/// game's space, as clips have it.
pub fn skeleton(shelf: &Shelf, c: &Clump) -> Skeleton {
    let first = c.frames.iter().position(|f| f.bone == Some(0));
    let above = above(c);
    let mut out = Skeleton::default();
    for (i, f) in c.frames.iter().enumerate() {
        let mut local = f.local;
        if above.is_some() && Some(i) == first {
            local = multiply(&STANDING, &local);
        }
        if Some(i) == above {
            local = multiply(&local, &STANDING);
        }
        if f.parent.is_none() {
            local = multiply(&AROUND, &local);
        }
        let world = f
            .parent
            .map_or(local, |p| multiply(&out.bones[p].world, &local));
        let own = if f.name.is_empty() {
            format!("frame{i}")
        } else {
            f.name.clone()
        };
        out.bones.push(Bone {
            name: f.bone.map_or(own.clone(), |id| shelf.bone(id, &own)),
            id: Some(i as i32),
            parent: f.parent,
            local,
            world,
        });
    }
    out
}

/// The frame over the first bone, which is the one that turns people to stand; none for a model without one.
fn above(c: &Clump) -> Option<usize> {
    let first = c.frames.iter().find(|f| f.bone == Some(0))?;
    first.parent.filter(|a| c.frames[*a].parent.is_none())
}

/// What brings a place at rest into the space of the first frame.
fn upright(c: &Clump) -> Matrix {
    above(c).map_or(IDENTITY, |_| STANDING)
}

/// Adds what a clump draws on the bones of a skeleton.
fn wear(
    d: &[u8],
    c: &Clump,
    skeleton: &Arc<Skeleton>,
    shelf: &Shelf,
    m: &Model,
    texture: &Named,
    out: &mut Vec<Chunk>,
) {
    let frames = c.bone_frames();
    let (names, upright) = (names(shelf, c), upright(c));
    // A piece of clothing has the same bones, by their names.
    let of = |f: usize| names.get(f).and_then(|n| skeleton.find(n)).unwrap_or(0);
    let mut seen = HashMap::new();
    for (_, geometry) in &c.atomics {
        let Some(g) = c.geometries.get(*geometry).filter(|g| !g.bones.is_empty()) else {
            continue;
        };
        for s in &g.splits {
            let by = shelf.color(m, g, s.material);
            let mut chunk = start(d, g, s, by, &mut seen);
            chunk.visual = format!("part{}", s.material);
            chunk.texture = texture(g, s.material);
            chunk.matrix = IDENTITY;
            let mut vertices = Vec::new();
            let mut at = corners(d, s).into_iter();
            for b in &s.batches {
                for v in 0..b.count {
                    let (p, n) = at.next().unwrap_or_default();
                    let mut own: Vec<Follows> = Vec::new();
                    for (bone, weight) in b.follows(d, v) {
                        if let Some(rest) = g.bones.get(bone) {
                            own.push(Follows {
                                bone: of(frames.get(bone).copied().unwrap_or(0)),
                                weight,
                                position: apply(rest, p),
                                normal: apply_direction(rest, n),
                            });
                        }
                    }
                    if own.is_empty() {
                        own.push(Follows {
                            bone: 0,
                            weight: 1.,
                            position: apply(&upright, p),
                            normal: apply_direction(&upright, n),
                        });
                    }
                    own.sort_by(|a, b| b.weight.total_cmp(&a.weight));
                    vertices.push(own);
                }
            }
            let skin = Skin {
                skeleton: skeleton.clone(),
                vertices,
            };
            let worlds: Vec<Matrix> = skeleton.bones.iter().map(|b| b.world).collect();
            for v in 0..skin.vertices.len() {
                let (p, n) = skin.pose(v, &worlds);
                chunk.positions.push(p);
                chunk.normals.push(n);
            }
            chunk.skin = Some(Arc::new(skin));
            if !chunk.triangles.is_empty() {
                out.push(chunk);
            }
        }
    }
}

fn names(shelf: &Shelf, c: &Clump) -> Vec<String> {
    let bones = skeleton(shelf, c).bones;
    bones.into_iter().map(|b| b.name).collect()
}

pub fn chunks(shelf: &Shelf, m: &Model, d: &[u8]) -> Res<Vec<Chunk>> {
    let c = Clump::parse(d)?;
    if !is_worn(&c) {
        return Ok(thing(shelf, m, d, &c));
    }
    let bones = Arc::new(skeleton(shelf, &c));
    let texture: Named = Box::new(|g, material| shelf.texture_of(m, g, material));
    let mut out = Vec::new();
    wear(d, &c, &bones, shelf, m, &texture, &mut out);
    Ok(out)
}

/// The player, dressed: the files of the clothes in the order of `OUTFIT`.
pub fn player(shelf: &Shelf, m: &Model, parts: &[Arc<[u8]>]) -> Res<Vec<Chunk>> {
    let clumps: Vec<Clump> = parts.iter().map(|d| Clump::parse(d)).collect::<Res<_>>()?;
    let first = clumps
        .first()
        .ok_or("The player's clothes are not there.")?;
    let bones = Arc::new(skeleton(shelf, first));
    let mut out = Vec::new();
    for ((d, c), (part, textures)) in parts.iter().zip(&clumps).zip(OUTFIT) {
        let texture: Named = Box::new(|_, material| {
            let name = textures[material.min(textures.len() - 1)];
            Some(super::within(&m.archive, name))
        });
        let start = out.len();
        wear(d, c, &bones, shelf, m, &texture, &mut out);
        for (i, chunk) in out[start..].iter_mut().enumerate() {
            chunk.visual = part.to_owned();
            // No file has all of it, so edits cannot be of one: the number only tells the parts apart.
            chunk.offset = start + i;
        }
    }
    Ok(out)
}

/// What brings a vertex as the file has it to where the model shows it, for each vertex of a chunk.
pub fn to_model(c: &Clump, d: &[u8], source: &Source, chunk: &Chunk) -> Vec<Matrix> {
    let g = &c.geometries[source.geometry];
    let s = &g.splits[source.split];
    let Some(skin) = &chunk.skin else {
        return vec![chunk.matrix; chunk.positions.len()];
    };
    let frames = c.bone_frames();
    let all = s.batches.iter().flat_map(|b| {
        (0..b.count).map(|v| {
            let mut out = [0.; 16];
            for (bone, weight) in b.follows(d, v) {
                let world = frames.get(bone).and_then(|f| skin.skeleton.bones.get(*f));
                if let (Some(world), Some(rest)) = (world, g.bones.get(bone)) {
                    let m = multiply(&world.world, rest);
                    out.iter_mut().zip(m).for_each(|(o, v)| *o += v * weight);
                }
            }
            if inverse(&out).is_some() {
                return out;
            }
            let root = skin.skeleton.bones.first().map_or(IDENTITY, |b| b.world);
            multiply(&root, &upright(c))
        })
    });
    all.collect()
}
