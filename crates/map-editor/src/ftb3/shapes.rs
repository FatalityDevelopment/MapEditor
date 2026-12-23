//! What Fireteam Bravo 3 draws: models of pieces, each with one texture and strips of vertices for the PSP's graphics
//! chip, and its textures.

use std::sync::Arc;

use crate::{
    Res,
    ca::ge::{Layout, Reader, straight, unsigned},
    matrix::{IDENTITY, Matrix, apply, apply_direction},
    zipper::{
        character::{Follows, Skeleton, Skin},
        model::Chunk,
        texture::{Form, Header, Texture},
    },
};

use super::ssg::{Entry, PIECE, Ssg, TEXTURE};

/// A character's vertices are this many times larger than its model says.
const SKINNED: f32 = 8.;

/// The pieces of the model that is entry `model`: those before it that have its name.
pub fn pieces(a: &Ssg, model: usize) -> &[Entry] {
    let name = &a.entries[model].name;
    let before = a.entries[..model].iter().rev();
    let count = before.take_while(|e| e.kind == PIECE && e.name == *name);
    &a.entries[model - count.count()..model]
}

pub fn vertices(a: &Ssg, model: usize) -> usize {
    let all = pieces(a, model).iter();
    all.map(|p| a.u32(p.at + 0x68) as usize).sum()
}

/// A model in its own space. With a skeleton, whose bones' inverse places are given, its vertices follow the bones.
pub fn chunks(
    a: &Ssg,
    model: usize,
    named: &dyn Fn(u32) -> String,
    bones: Option<(&Arc<Skeleton>, &[Matrix])>,
) -> Vec<Chunk> {
    let scale = a.f32(a.entries[model].at + 0x4C);
    let scale = if scale > 0. && scale < 65536. {
        scale
    } else {
        256.
    };
    let all = pieces(a, model).iter();
    all.filter_map(|p| piece(a, p, scale, named, bones))
        .enumerate()
        .map(|(i, mut c)| {
            c.visual = format!("piece{i}");
            c
        })
        .collect()
}

/// A piece: its texture's number, commands from 0x40 of which one says how vertices are, the count of strips at 0x50,
/// what the texture's places are scaled and moved by at 0x58, and strips from 0x70. A strip: four bones at 0x10, its
/// bytes at 0x18, at 0x1C the shape and how many vertices it takes, and the vertices.
fn piece(
    a: &Ssg,
    p: &Entry,
    scale: f32,
    named: &dyn Fn(u32) -> String,
    bones: Option<(&Arc<Skeleton>, &[Matrix])>,
) -> Option<Chunk> {
    let (at, end) = (p.at, p.at + p.size);
    let mut commands = (0x40..0x50).step_by(4).map(|k| a.u32(at + k));
    let kind = commands.rfind(|c| c >> 24 == 0x12)? & 0xFF_FFFF;
    let weighted = kind >> 9 & 3 != 0;
    let scale = if weighted { scale * SKINNED } else { scale };
    let mut world = IDENTITY;
    (world[0], world[5], world[10]) = (scale, scale, scale);
    let mut r = Reader::new(&a.data, &world);
    let mut skin: Vec<Vec<Follows>> = Vec::new();
    let mut strip = at + 0x70;
    for _ in 0..a.u32(at + 0x50) & 0xFFFF {
        let (from, bytes) = (strip + 0x20, a.u32(strip + 0x18) as usize);
        if from.checked_add(bytes).is_none_or(|v| v > end) {
            break;
        }
        let shape = a.u32(strip + 0x1C);
        let count = shape as usize & 0xFFFF;
        let first = r.from.len();
        // Strips that say more than they have are damaged.
        let inside = Layout::new(kind).is_some_and(|l| l.stride * count <= bytes);
        if !inside
            || r.shape((kind, shape >> 16 & 7, count), from, None)
                .is_none()
        {
            break;
        }
        if let Some((skeleton, inverse)) = bones {
            let own = &a.data[strip + 0x10..strip + 0x14];
            for i in first..r.from.len() {
                let (v, layout) = r.from[i];
                let (size, count) = layout.weights;
                let follows = |bone: usize, weight: f32| Follows {
                    bone,
                    weight,
                    position: apply(&inverse[bone], r.out.positions[i]),
                    normal: apply_direction(&inverse[bone], r.out.normals[i]),
                };
                let weights = own.iter().take(count).enumerate();
                let mut all: Vec<_> = weights
                    .map(|(k, bone)| (*bone as usize, unsigned(&a.data, v + k * size, size)))
                    .filter(|(bone, w)| *w > 0. && *bone < skeleton.bones.len())
                    .map(|(bone, w)| follows(bone, w))
                    .collect();
                if all.is_empty() {
                    let bone = own[0] as usize;
                    let known = bone < skeleton.bones.len();
                    all.push(follows(if known { bone } else { 0 }, 1.));
                }
                let sum: f32 = all.iter().map(|f| f.weight).sum();
                all.iter_mut().for_each(|f| f.weight /= sum);
                all.sort_by(|a, b| b.weight.total_cmp(&a.weight));
                skin.push(all);
            }
        }
        strip = from + bytes;
    }
    let mut out = r.finish()?;
    let (by, more) = (a.f32(at + 0x58), a.f32(at + 0x5C));
    if by.is_finite() && by != 0. && more.is_finite() {
        for uv in &mut out.uvs {
            *uv = [uv[0] * by + more, 1. - ((1. - uv[1]) * by + more)];
        }
    }
    out.offset = at;
    out.texture = Some(named(a.u32(at)));
    out.skin = bones.map(|(skeleton, _)| {
        Arc::new(Skin {
            skeleton: skeleton.clone(),
            vertices: skin,
        })
    });
    Some(out)
}

/// A texture's record: its number, its width and height, at 0x08 whether it is drawn with alpha, at 0x10 the bits a
/// pixel in the last byte, at 0x14 the bytes of its colours and pixels, at 0x18 those of its pixels alone, then the
/// colours and the pixels.
pub fn header(a: &Ssg, e: &Entry) -> Res<Header> {
    let size = a.u32(e.at + 4) as usize;
    let (w, h) = (size & 0xFFFF, size >> 16);
    let form = match a.u32(e.at + 0x10) >> 24 {
        4 => Form::Index4,
        8 => Form::Index8,
        32 => Form::Rgba32,
        n => {
            return Err(format!(
                "The texture has {n} bits a pixel, which is not known."
            ));
        }
    };
    let (total, pixels) = (a.u32(e.at + 0x14) as usize, a.u32(e.at + 0x18) as usize);
    let fits = (1..=1024).contains(&w) && (1..=1024).contains(&h) && pixels <= total;
    if e.kind != TEXTURE || !fits || 0x20 + total > e.size || stride(w, form) * h > pixels {
        return Err(format!("The texture {} is damaged.", e.name));
    }
    let mut out = Header::new(w, h, form);
    if a.u32(e.at + 8) & 6 != 0 {
        faded(&mut out);
    }
    Ok(out)
}

fn stride(width: usize, form: Form) -> usize {
    (width * form.bits() / 8).max(16)
}

/// Leaves, fences and wires go from there to not there over many steps, so little of them is left out.
fn faded(h: &mut Header) {
    (h.blend, h.alpha_test) = (true, Some(0.1));
}

pub fn texture(a: &Ssg, e: &Entry) -> Res<Texture> {
    let head = header(a, e)?;
    let (w, h, form) = (head.width, head.height, head.form);
    let (total, pixels) = (a.u32(e.at + 0x14) as usize, a.u32(e.at + 0x18) as usize);
    let colors = e.at + 0x20;
    let stride = stride(w, form);
    let rows = straight(&a.data[colors + total - pixels..][..pixels], stride, h);
    let color = |i: u8| a.u32(colors + 4 * i as usize).to_le_bytes();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in rows.chunks_exact(stride) {
        for x in 0..w {
            rgba.extend(match form {
                Form::Index4 => color(row[x / 2] >> ((x & 1) * 4) & 15),
                Form::Index8 => color(row[x]),
                _ => std::array::from_fn(|k| row[4 * x + k]),
            });
        }
    }
    let mut out = Texture::new(head, rgba);
    if out.transparent {
        faded(&mut out.header);
    }
    Ok(out)
}
