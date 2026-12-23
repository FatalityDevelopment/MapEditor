//! Battlefront's models (`modl`), the bones they are placed by (`skel`) and textures (`tex_`).
//!
//! A model says in `INFO` whether its vertices are in the space of their bones and the box they are measured in, and
//! has a `segm` for each texture. A bone's place is that of its parent's, and parents can be after it.

use std::sync::Arc;

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, Vec3, apply, apply_direction, inverse, multiply},
    mesh::unit,
    zipper::{
        character::{Bone, Follows, Skeleton, Skin},
        model::Chunk,
        texture::{Form, Header, Texture},
    },
};

use super::ucfb::{Piece, unpack};

/// The bones of a model at rest, each after its parent, and where in that list each of the file's is.
pub struct Bones {
    pub skeleton: Arc<Skeleton>,
    order: Vec<usize>,
}

pub fn bones(skel: &Piece) -> Option<Bones> {
    let places = skel.child("XFRM")?;
    let names: Vec<String> = skel.child("NAME")?.texts().collect();
    let count = (places.body.len() / 48).min(names.len());
    let above: Vec<String> = skel
        .child("PRNT")
        .map_or(Vec::new(), |p| p.texts().collect());
    let of = |name: &str| names.iter().position(|n| n.eq_ignore_ascii_case(name));
    let parent = |i: usize| {
        let name = above.get(i).filter(|n| !n.is_empty())?;
        of(name).filter(|p| *p != i && *p < count)
    };
    let local = |i: usize| -> Matrix {
        let v = |k: usize| places.f32(i * 48 + k * 4);
        let mut m = IDENTITY;
        for (row, at) in [0, 1, 2, 3].into_iter().zip([0, 4, 8, 12]) {
            (0..3).for_each(|k| m[at + k] = v(row * 3 + k));
        }
        m
    };
    let mut skeleton = Skeleton::default();
    let mut order = vec![usize::MAX; count];
    // Until every bone is there; those that are their own ancestors are at the top.
    while skeleton.bones.len() < count {
        let ready = |i: &usize| {
            order[*i] == usize::MAX && parent(*i).is_none_or(|p| order[p] != usize::MAX)
        };
        let next = (0..count).find(ready);
        let i = next.or_else(|| order.iter().position(|o| *o == usize::MAX))?;
        let parent = parent(i).map(|p| order[p]).filter(|p| *p != usize::MAX);
        let local = local(i);
        let world = parent.map_or(local, |p| multiply(&skeleton.bones[p].world, &local));
        order[i] = skeleton.bones.len();
        skeleton.bones.push(Bone {
            name: names[i].clone(),
            id: Some(i as i32),
            parent,
            local,
            world,
        });
    }
    (count > 0).then(|| Bones {
        skeleton: Arc::new(skeleton),
        order,
    })
}

/// What a list says of a model without its vertices.
#[derive(Default)]
pub struct Counted {
    pub segments: usize,
    pub vertices: usize,
    pub skinned: bool,
}

pub fn counted(modl: &Piece) -> Counted {
    let mut out = Counted::default();
    for s in modl.all("segm") {
        out.segments += 1;
        out.vertices += s.child("INFO").map_or(0, |i| i.u32(0) as usize);
        out.skinned |= s.child("WGHT").is_some();
    }
    out
}

/// The triangles of strips. Two corners with the top bit set start one.
pub fn triangles(strips: &Piece, vertices: usize) -> Vec<[u16; 3]> {
    let all: Vec<u16> = (0..strips.body.len() / 2)
        .map(|i| strips.u16(i * 2))
        .collect();
    let mut out = Vec::new();
    let mut now: Option<(u16, u16, bool)> = None;
    let mut i = 0;
    while i < all.len() {
        let v = all[i] & 0x7FFF;
        i += 1;
        if all[i - 1] & 0x8000 != 0
            && let Some(next) = all.get(i).filter(|n| *n & 0x8000 != 0)
        {
            now = Some((v, next & 0x7FFF, false));
            i += 1;
            continue;
        }
        let Some((a, b, odd)) = now else { continue };
        let known = [a, b, v].iter().all(|c| (*c as usize) < vertices);
        if known && a != b && b != v && a != v {
            out.push(if odd { [b, a, v] } else { [a, b, v] });
        }
        now = Some((b, v, !odd));
    }
    out
}

/// A model at rest. With `follow` its vertices follow its bones.
pub fn chunks(modl: &Piece, bones: Option<&Bones>, follow: bool) -> Res<Vec<Chunk>> {
    let info = modl.child("INFO").filter(|i| i.body.len() >= 36);
    let info = info.ok_or("The model does not say how large it is.")?;
    let low = [12, 16, 20].map(|at| info.f32(at));
    let high = [24, 28, 32].map(|at| info.f32(at));
    let step: Vec3 = std::array::from_fn(|k| (high[k] - low[k]) / 65535.);
    let bones = bones.filter(|_| info.u32(0) == 1);
    let inverses: Vec<Matrix> = bones
        .iter()
        .flat_map(|b| &b.skeleton.bones)
        .map(|b| inverse(&b.world).unwrap_or(IDENTITY))
        .collect();
    let mut out = Vec::new();
    for (number, s) in modl.all("segm").enumerate() {
        let count = s.child("INFO").map_or(0, |i| i.u32(0) as usize);
        let (Some(places), Some(strips)) = (s.child("POSI"), s.child("STRP")) else {
            continue;
        };
        if count == 0 || count > u16::MAX as usize || places.body.len() < count * 6 {
            continue;
        }
        let triangles = triangles(&strips, count);
        if triangles.is_empty() {
            continue;
        }
        // The one bone of a segment, or the first of each vertex's, among those the segment lists.
        let one = bones
            .zip(s.text_of("BNAM"))
            .and_then(|(b, name)| b.skeleton.find(&name));
        let listed = s.child("BMAP").and_then(|b| b.body.get(4..));
        let slots = s.child("BIND").filter(|b| b.body.len() >= count * 4);
        let bone_of = |v: usize| {
            let b = bones?;
            one.or_else(|| {
                let slot = slots?.body[v * 4] >> 2;
                let bone = *listed?.get(slot as usize)? as usize;
                b.order.get(bone).copied()
            })
        };
        let of: Vec<Option<usize>> = (0..count).map(bone_of).collect();
        let world = |v: usize| of[v].zip(bones).map(|(i, b)| &b.skeleton.bones[i].world);
        let position = |v: usize| {
            let p = std::array::from_fn(|k| low[k] + places.u16(v * 6 + k * 2) as f32 * step[k]);
            world(v).map_or(p, |m| apply(m, p))
        };
        let normals = s.child("NORM").filter(|n| n.body.len() >= count * 3);
        let normal = |v: usize| {
            let Some(n) = normals else {
                return [0., 1., 0.];
            };
            let n = std::array::from_fn(|k| n.body[v * 3 + k] as i8 as f32 / 127.);
            unit(world(v).map_or(n, |m| apply_direction(m, n)))
        };
        let uvs = s.child("TEX0").filter(|t| t.body.len() >= count * 4);
        let uv = |v: usize| {
            let at = |k: usize| uvs.map_or(0., |t| t.i16(v * 4 + k) as f32 / 2048.);
            [at(0), 1. - at(2)]
        };
        let colors = s.child("COL0").filter(|c| c.body.len() >= count * 4);
        let color = |c: &[u8; 4]| [c[3] >> 1, c[2] >> 1, c[1] >> 1, c[0] >> 1];
        let positions: Vec<Vec3> = (0..count).map(position).collect();
        let normals: Vec<Vec3> = (0..count).map(normal).collect();
        let skin = bones.filter(|_| follow).map(|b| {
            let follows = |v: usize| {
                let bone = of[v].unwrap_or(0);
                vec![Follows {
                    bone,
                    weight: 1.,
                    position: apply(&inverses[bone], positions[v]),
                    normal: apply_direction(&inverses[bone], normals[v]),
                }]
            };
            Arc::new(Skin {
                skeleton: b.skeleton.clone(),
                vertices: (0..count).map(follows).collect(),
            })
        });
        out.push(Chunk {
            visual: format!("segment{number}"),
            offset: s.at,
            texture: s.child("TNAM").map(|t| t.text(4)).filter(|t| !t.is_empty()),
            uvs: (0..count).map(uv).collect(),
            colors: colors.map(|c| c.body.as_chunks().0.iter().take(count).map(color).collect()),
            positions,
            normals,
            triangles,
            skin,
            ..Chunk::default()
        });
    }
    Ok(out)
}

// -- textures

pub fn header(tex: &Piece) -> Res<Header> {
    let info = tex.child("INFO").ok_or("The texture has no INFO.")?;
    let (w, h) = (info.u16(0) as usize, info.u16(2) as usize);
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err(format!("The texture says it is {w} by {h}."));
    }
    let form = match info.u16(4) {
        4 => Form::Index4,
        8 => Form::Index8,
        32 => Form::Rgba32,
        n => {
            return Err(format!(
                "The texture has {n} bits a pixel, which is not known."
            ));
        }
    };
    Ok(Header::new(w, h, form))
}

/// A texture: its colours and the pixels of its largest size, both packed. Colours are stored the other way round.
pub fn texture(tex: &Piece) -> Res<Texture> {
    let mut head = header(tex)?;
    let count = head.width * head.height;
    let body = tex.child("BODY").ok_or("The texture has no pixels.")?.body;
    let color = |c: &[u8]| [c[3], c[2], c[1], c[0]];
    let rgba: Vec<u8> = if head.form == Form::Rgba32 {
        let d = unpack(body, 4, count * 4);
        d.as_chunks::<4>().0.iter().flat_map(|c| color(c)).collect()
    } else {
        let most = 1usize << head.bits();
        let colors = tex.child("pal_").and_then(|p| {
            let own = p.child("INFO").map_or(most, |i| i.u16(0) as usize);
            let mut d = unpack(p.child("BODY")?.body, 4, own.clamp(1, most) * 4);
            d.resize(most * 4, 0);
            Some(d)
        });
        let colors = colors.unwrap_or_else(|| vec![0; most * 4]);
        let d = unpack(body, 1, (count * head.bits()).div_ceil(8));
        let index = |i: usize| match most {
            16 => d[i / 2] >> (i % 2 * 4) & 15,
            _ => d[i],
        };
        let all = (0..count).map(|i| index(i) as usize * 4);
        all.flat_map(|at| color(&colors[at..at + 4])).collect()
    };
    if rgba.as_chunks::<4>().0.iter().any(|c| c[3] < 0xF0) {
        head.alpha_test = Some(0.5);
    }
    Ok(Texture::new(head, rgba))
}
