//! Painting how much a character's vertices follow a bone, and showing it as heat.

use std::{collections::HashSet, sync::Arc};

use serde_json::{Map, Value, json};

use crate::{
    matrix::Vec3,
    scene::{length, sub},
    zipper::{character::Follows, model::Chunk},
};

/// What the brush does to the weight of the bone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    More,
    Less,
    /// Nearer to a weight that is set.
    To,
}

impl Way {
    pub const ALL: [(Way, &'static str); 3] =
        [(Way::More, "More"), (Way::Less, "Less"), (Way::To, "Set")];
}

/// How much a vertex follows a bone.
pub fn weight(parts: &[Follows], bone: usize) -> f32 {
    let own = parts.iter().filter(|f| f.bone == bone);
    own.map(|f| f.weight).sum()
}

/// Brings a vertex's weight on a bone nearer to `goal`. What it follows else shares the rest as before. Nothing is done,
/// and the answer is false, when it has no part for the bone, or no other to take what the bone loses.
pub fn weigh(parts: &mut [Follows], bone: usize, goal: f32, much: f32) -> bool {
    let old = weight(parts, bone);
    let next = (old + (goal - old) * much).clamp(0., 1.);
    let others = parts.iter().filter(|f| f.bone != bone).count();
    if others == parts.len() || (others == 0 && next < 1.) || (next - old).abs() < 1e-6 {
        return false;
    }
    let had: f32 = parts
        .iter()
        .filter(|f| f.bone != bone)
        .map(|f| f.weight)
        .sum();
    let mut first = true;
    for f in parts {
        f.weight = if f.bone != bone {
            match had > 1e-6 {
                true => f.weight / had * (1. - next),
                false => (1. - next) / others as f32,
            }
        } else if std::mem::take(&mut first) {
            next
        } else {
            0.
        };
    }
    true
}

/// One touch of the brush.
pub fn dab(
    now: &mut [Chunk],
    at: Vec3,
    radius: f32,
    strength: f32,
    bone: usize,
    goal: f32,
    hidden: &HashSet<usize>,
) {
    for (i, c) in now.iter_mut().enumerate() {
        let Some(skin) = c.skin.as_mut().filter(|_| !hidden.contains(&i)) else {
            continue;
        };
        for (v, p) in c.positions.iter().enumerate() {
            let far = length(sub(*p, at));
            if far < radius {
                let much = strength * (1. - far / radius) * 0.35;
                weigh(&mut Arc::make_mut(skin).vertices[v], bone, goal, much);
            }
        }
    }
}

/// Dark blue for nothing, then blue, green, yellow and red for all.
fn heat(w: f32) -> Vec3 {
    const STOPS: [(f32, Vec3); 4] = [
        (0., [0.1, 0.15, 0.8]),
        (0.33, [0.1, 0.8, 0.3]),
        (0.66, [0.95, 0.9, 0.1]),
        (1., [0.95, 0.15, 0.1]),
    ];
    if w <= 0. {
        return [0.05, 0.05, 0.35];
    }
    let w = w.min(1.);
    let i = STOPS.iter().position(|s| w <= s.0).unwrap_or(3).max(1);
    let ((a, from), (b, to)) = (STOPS[i - 1], STOPS[i]);
    std::array::from_fn(|k| from[k] + (to[k] - from[k]) * (w - a) / (b - a))
}

/// Batches coloured by how much they follow a bone.
pub fn shown(chunks: &[Chunk], bone: usize) -> Vec<Chunk> {
    let of = |c: &Chunk| {
        let mut c = c.clone();
        let count = c.positions.len();
        let color = |i: usize| {
            let parts = c.skin.as_ref().map(|s| &s.vertices[i]);
            let [r, g, b] = heat(parts.map_or(0., |p| weight(p, bone))).map(|v| (v * 128.) as u8);
            [r, g, b, 128]
        };
        c.colors = Some((0..count).map(color).collect());
        c.texture = None;
        c
    };
    chunks.iter().map(of).collect()
}

/// The edit that keeps what was painted.
pub fn difference(before: &[Chunk], now: &[Chunk]) -> Option<Value> {
    let mut out = Vec::new();
    for (a, b) in before.iter().zip(now) {
        let (Some(was), Some(skin)) = (&a.skin, &b.skin) else {
            continue;
        };
        for (i, (x, y)) in was.vertices.iter().zip(&skin.vertices).enumerate() {
            if x.iter().zip(y).all(|(x, y)| x.weight == y.weight) {
                continue;
            }
            let mut weights: Map<String, Value> = Map::new();
            for f in y {
                let name = &skin.skeleton.bones[f.bone].name;
                let had = weights.get(name).and_then(Value::as_f64).unwrap_or(0.);
                weights.insert(name.clone(), json!(had + f64::from(f.weight)));
            }
            out.push(json!({ "group": a.offset, "vertex": i, "weights": weights }));
        }
    }
    (!out.is_empty()).then(|| json!({ "op": "setSkinWeights", "vertices": out }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, session::Session};

    fn parts(all: &[(usize, f32)]) -> Vec<Follows> {
        let one = |(bone, weight): &(usize, f32)| Follows {
            bone: *bone,
            weight: *weight,
            position: [0.; 3],
            normal: [0.; 3],
        };
        all.iter().map(one).collect()
    }

    #[test]
    fn the_others_share_the_rest() {
        let of = |p: &[Follows]| p.iter().map(|f| f.weight).collect::<Vec<_>>();
        let mut p = parts(&[(1, 0.5), (2, 0.4), (3, 0.1)]);
        assert!(weigh(&mut p, 1, 0., 1.));
        assert!((p[0].weight, p[1].weight) == (0., 0.8) && (p[2].weight - 0.2).abs() < 1e-6);
        assert!(!weigh(&mut p, 9, 1., 1.));
        let mut p = parts(&[(1, 1.), (2, 0.)]);
        assert!(!weigh(&mut p, 1, 1., 1.) && weigh(&mut p, 1, 0.5, 0.5));
        assert_eq!(of(&p), [0.75, 0.25]);
        let mut p = parts(&[(1, 1.)]);
        assert!(!weigh(&mut p, 1, 0., 1.));
        assert!((heat(1.)[1] - 0.15).abs() < 1e-3);
        assert!(heat(0.)[2] < heat(0.01)[2]);
    }

    #[test]
    fn a_stroke_is_kept() {
        let dir = Folder::new("weights");
        let mut s = Session::open(&dir.people()).unwrap();
        let read = |s: &Session| {
            let p = &s.package;
            let m = p.models().iter().find(|m| m.name == "MESH_man").unwrap();
            p.mesh(m).unwrap()
        };
        let before = read(&s);
        assert!(difference(&before, &before).is_none());
        // A vertex that hangs on two bones.
        let find = |c: &Chunk| {
            c.skin
                .as_ref()
                .unwrap()
                .vertices
                .iter()
                .position(|v| v.len() > 1)
        };
        let (c, v) = before
            .iter()
            .enumerate()
            .find_map(|(i, c)| Some((i, find(c)?)))
            .unwrap();
        let own = |all: &[Chunk]| all[c].skin.as_ref().unwrap().vertices[v].clone();
        let bone = own(&before)[0].bone;
        let mut now = before.clone();
        let at = before[c].positions[v];
        dab(&mut now, at, 0.5, 1., bone, 0., &HashSet::new());
        let to = weight(&own(&now), bone);
        assert!(to < weight(&own(&before), bone));
        let mut op = difference(&before, &now).unwrap();
        op["model"] = "MESH_man".into();
        s.edit(&op).unwrap();
        assert!((weight(&own(&read(&s)), bone) - to).abs() < 0.001);
        assert_eq!(shown(&now, bone)[c].texture, None);
    }
}
