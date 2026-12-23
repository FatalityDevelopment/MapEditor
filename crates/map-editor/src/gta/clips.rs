//! Animations (`.IFP`): for each clip its bones, by the numbers the frames of a model have for them, with keys of a
//! turn, a time in sixtieths of a second and sometimes a place.

use crate::{
    Res,
    zipper::motion::{Clip, Moves},
};

use super::files::{half, number, text, word};

const RATE: f32 = 30.;

struct Key {
    time: f32,
    turn: [f32; 4],
    place: [f32; 3],
}

struct Track {
    bone: i32,
    name: String,
    places: bool,
    keys: Vec<Key>,
}

/// The clips of a file by their names. `bone` says what a bone is called, by its number and the name it has here.
pub fn parse(d: &[u8], bone: &dyn Fn(i32, &str) -> String) -> Vec<(String, Clip)> {
    let mut out = Vec::new();
    if !d.starts_with(b"ANP3") {
        return out;
    }
    let mut at = 36;
    for _ in 0..word(d, 32) {
        let (name, count) = (text(d, at, 24), word(d, at + 24));
        at += 36;
        if at > d.len() || count > 256 {
            break;
        }
        let mut tracks = Vec::new();
        for _ in 0..count {
            let kind = word(d, at + 24);
            let (n, stride) = (word(d, at + 28) as usize, if kind == 4 { 16 } else { 10 });
            let start = at + 36;
            if !matches!(kind, 3 | 4) || n > d.len() || start + n * stride > d.len() {
                return out;
            }
            let key = |i: usize| {
                let v = |k: usize| half(d, start + i * stride + k * 2) as i16 as f32;
                let place = if kind == 4 {
                    [v(5), v(6), v(7)]
                } else {
                    [0.; 3]
                };
                Key {
                    turn: [v(0), v(1), v(2), v(3)],
                    time: v(4) / 60.,
                    place: place.map(|v| v / 1024.),
                }
            };
            tracks.push(Track {
                bone: number(d, at + 32),
                name: text(d, at, 24).trim().to_owned(),
                places: kind == 4,
                keys: (0..n).map(key).collect(),
            });
            at = start + n * stride;
        }
        if let Ok(clip) = clip(&tracks, bone) {
            out.push((name, clip));
        }
    }
    out
}

fn clip(tracks: &[Track], bone: &dyn Fn(i32, &str) -> String) -> Res<Clip> {
    let last = |t: &Track| t.keys.last().map_or(0., |k| k.time);
    let seconds = tracks.iter().map(last).fold(0., f32::max);
    let frames = ((seconds * RATE).round() as usize).max(1);
    let of = |t: &Track| {
        let times = (0..=frames).map(|i| seconds * i as f32 / frames as f32);
        let mut at = 0;
        let sampled = times.map(|time| {
            while at + 2 < t.keys.len() && t.keys[at + 1].time <= time {
                at += 1;
            }
            let (a, b) = (&t.keys[at], &t.keys[(at + 1).min(t.keys.len() - 1)]);
            let span = b.time - a.time;
            let much = match span > 1e-6 {
                true => ((time - a.time) / span).clamp(0., 1.),
                false => 0.,
            };
            let same = (0..4).map(|k| a.turn[k] * b.turn[k]).sum::<f32>() >= 0.;
            let side = if same { 1. } else { -1. };
            let turn = std::array::from_fn(|k| a.turn[k] + (side * b.turn[k] - a.turn[k]) * much);
            let mut place: [f32; 3] =
                std::array::from_fn(|k| a.place[k] + (b.place[k] - a.place[k]) * much);
            if t.bone == 0 {
                // The game moves the person by it: here they stay, and only go up and down.
                place[..2].copy_from_slice(&t.keys[0].place[..2]);
            }
            (place, turn)
        });
        let (places, turns): (Vec<_>, Vec<_>) = sampled.unzip();
        Moves {
            bone: bone(t.bone, &t.name),
            places: if t.places { places } else { Vec::new() },
            turns,
        }
    };
    let moving = tracks.iter().filter(|t| !t.keys.is_empty());
    Clip::of_moves(seconds.max(1. / RATE), frames, moving.map(of).collect())
}
