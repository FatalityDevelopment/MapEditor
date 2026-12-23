//! Changes to a model's file. What is not changed keeps its bytes: vertices stay in their packets, so they can be
//! moved, painted and mapped anew, but not added or taken away.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{put, put_f32, put_u32},
    matrix::{Vec3, apply, apply_direction, inverse},
    mesh::unit,
    zipper::{model::Chunk, vertices::Changes},
};

use super::{
    clump::Clump,
    draw::{source_of, to_model},
    files::{real, reals, word},
};

/// How long a texture's name can be.
const NAME: usize = 31;

/// The frames and materials of a model, which edits name by their numbers.
pub fn parts(d: &[u8]) -> Res<Value> {
    let c = Clump::parse(d)?;
    let frames = c.frames.iter().enumerate().map(|(i, f)| {
        json!({ "index": i, "name": f.name, "parent": f.parent, "position": f.local[12..15] })
    });
    let materials = c.geometries.iter().enumerate().flat_map(|(g, own)| {
        own.materials.iter().enumerate().map(move |(i, m)| {
            json!({ "geometry": g, "index": i, "color": m.color, "texture": m.texture })
        })
    });
    Ok(json!({ "frames": frames.collect::<Vec<_>>(), "materials": materials.collect::<Vec<_>>() }))
}

/// Puts a frame somewhere else under its parent, in the game's space, where Z goes up.
pub fn move_frame(d: &[u8], frame: usize, to: Vec3) -> Res<Vec<u8>> {
    let c = Clump::parse(d)?;
    let f = c.frames.get(frame);
    let f = f.ok_or_else(|| format!("The model has {} frames.", c.frames.len()))?;
    if !to.iter().all(|v| v.is_finite()) {
        return Err("A frame's place is three numbers.".into());
    }
    let mut out = d.to_vec();
    for (k, v) in to.into_iter().enumerate() {
        put_f32(&mut out, f.at + 4 * k, v);
    }
    Ok(out)
}

/// Gives a material another colour, or another texture by its name.
pub fn set_material(
    d: &[u8],
    geometry: usize,
    material: usize,
    color: Option<[u8; 4]>,
    texture: Option<&str>,
) -> Res<Vec<u8>> {
    let c = Clump::parse(d)?;
    let g = c.geometries.get(geometry);
    let g = g.ok_or_else(|| format!("The model has {} geometries.", c.geometries.len()))?;
    let m = g.materials.get(material);
    let m = m.ok_or_else(|| format!("The geometry has {} materials.", g.materials.len()))?;
    let mut out = d.to_vec();
    if let Some(color) = color.filter(|c| *c != m.color) {
        if m.color_at == 0 {
            return Err("The material has no colour of its own.".into());
        }
        put(&mut out, m.color_at, &color);
        // Drawn with the colours of its materials.
        out[g.flags_at] |= 0x40;
    }
    let Some(name) = texture.filter(|t| m.texture.as_deref() != Some(t)) else {
        return Ok(out);
    };
    let field = m
        .name
        .ok_or("The material has no texture whose name could be changed.")?;
    let plain = |b: u8| (b' '..=b'~').contains(&b) && !matches!(b, b'/' | b'\\' | b'|' | b'+');
    if !(1..=NAME).contains(&name.len()) || !name.bytes().all(plain) {
        return Err(format!(
            "A texture's name has 1 to {NAME} letters and digits."
        ));
    }
    let size = (name.len() + 1).next_multiple_of(4).max(field.size);
    let mut stored = name.as_bytes().to_vec();
    stored.resize(size, 0);
    out.splice(field.at..field.end(), stored);
    for at in &m.within {
        let now = word(d, *at) as usize + size - field.size;
        put_u32(&mut out, *at, now as u32);
    }
    Ok(out)
}

/// Writes changed vertices. `mesh` is what the file draws now.
pub fn set_vertices(d: &[u8], mesh: &[Chunk], changes: &Changes) -> Res<Vec<u8>> {
    let c = Clump::parse(d)?;
    let mut out = d.to_vec();
    // Vertices are shared, by what is drawn twice and by packets that send the same data.
    let mut written: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut moved = BTreeSet::new();
    let none = "The model has no such batch whose vertices could be changed.";
    for (offset, list) in changes {
        let chunk = mesh.iter().find(|c| c.offset == *offset).ok_or(none)?;
        let source = source_of(&c, *offset).ok_or(none)?;
        let g = &c.geometries[source.geometry];
        let split = &g.splits[source.split];
        let by = g
            .materials
            .get(split.material)
            .map_or([255; 4], |m| m.color);
        let mut firsts = Vec::new();
        let mut count = 0;
        for b in &split.batches {
            firsts.push(count);
            count += b.count;
        }
        let places = to_model(&c, d, &source, chunk);
        for v in list {
            if v.index >= count {
                return Err(format!("The batch at {offset} has {count} vertices."));
            }
            let batch = firsts.partition_point(|f| *f <= v.index) - 1;
            let (b, i) = (&split.batches[batch], v.index - firsts[batch]);
            let lacks = |what: &str| format!("The batch at {offset} has no {what} of its own.");
            let mut puts: Vec<(usize, Vec<u8>)> = Vec::new();
            if v.position.is_some() || v.normal.is_some() {
                let back = inverse(&places[v.index]).ok_or("The model is flat there.")?;
                if let Some(p) = v.position.filter(|p| *p != chunk.positions[v.index]) {
                    let s = b.positions.ok_or_else(|| lacks("places"))?;
                    let p = apply(&back, p);
                    for (k, p) in p.into_iter().enumerate() {
                        puts.push(s.bytes(i, k, p)?);
                    }
                    moved.insert(source.geometry);
                }
                // Many have none, and are lit by their colours alone.
                if let (Some(n), Some(s)) = (v.normal, b.normals) {
                    let n = unit(apply_direction(&back, n));
                    for (k, n) in n.into_iter().enumerate() {
                        puts.push(s.bytes(i, k, n)?);
                    }
                }
            }
            if let Some([x, y]) = v.uv {
                let s = b.uvs.ok_or_else(|| lacks("texture places"))?;
                let old = chunk.uvs[v.index];
                // One that stays is not written again, as it would be rounded.
                for (k, now, was) in [(0, x, old[0]), (1, 1. - y, 1. - old[1])] {
                    if now != was {
                        puts.push(s.bytes(i, k, now)?);
                    }
                }
            }
            if let Some(color) = v.color {
                let s = b.colors.ok_or_else(|| lacks("colours"))?;
                for k in (0..4).filter(|k| by[*k] > 0) {
                    let own = color[k] as f32 * (255. * 255. / 128.) / by[k] as f32;
                    puts.push(s.bytes(i, k, own.round().min(255.))?);
                }
            }
            for (at, bytes) in puts {
                if *written.entry(at).or_insert_with(|| bytes.clone()) != bytes {
                    return Err(
                        "Two of the changed vertices are the same one in the file, and would be at two places.".into(),
                    );
                }
                put(&mut out, at, &bytes);
            }
        }
    }
    for g in moved {
        let g = &c.geometries[g];
        let own = || {
            g.splits.iter().flat_map(|s| &s.batches).flat_map(|b| {
                let s = b.positions;
                let out = &out;
                (0..b.count).filter_map(move |v| Some(s?.all::<3>(out, v)))
            })
        };
        // The sphere the game leaves the model out by. It only grows, so that nothing of it is missed.
        let [x, y, z]: [f32; 3] = reals(d, g.sphere_at);
        let far =
            |p: [f32; 3]| ((p[0] - x).powi(2) + (p[1] - y).powi(2) + (p[2] - z).powi(2)).sqrt();
        let radius = own().map(far).fold(real(d, g.sphere_at + 12), f32::max);
        put_f32(&mut out, g.sphere_at + 12, radius);
    }
    Ok(out)
}
