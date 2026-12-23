//! Clips in `BONE` resources: records of 0x60 bytes that say where the tracks are, whose keys are spread evenly over
//! the clip's time. Places have 256 steps to a unit, as in SOCOM II, and are under the bone's parent.

use crate::{
    bytes::{f32, u16, u32},
    zipper::motion::{Clip, Keys},
};

const SECOND: f32 = 30.;

pub struct Found {
    pub hash: u32,
    pub clip: Clip,
}

/// The clips of a bank; `bone` names their bones.
pub fn parse(d: &[u8], bone: &dyn Fn(u32) -> String) -> Vec<Found> {
    let word = |at: usize| u32(d, at).unwrap_or(0) as usize;
    let mut out: Vec<Found> = Vec::new();
    for at in (0..d.len().saturating_sub(0x5F)).step_by(4) {
        if ![0x2017, 0x2019].contains(&(word(at + 0x20) >> 16)) {
            continue;
        }
        let (begin, end) = (word(at), word(at + 4));
        let hash = word(at + 0x24) as u32;
        let seconds = f32(d, at + 0x2C).unwrap_or(0.);
        if begin == 0
            || begin >= end
            || end != word(at + 8)
            || end > d.len()
            || (end - begin) % 16 != 0
            || end - begin > 40 * 16
            || !(seconds > 0. && seconds.is_finite())
            || out.iter().any(|f| f.hash == hash)
        {
            continue;
        }
        let tracks = (begin..end).step_by(16).map(|t| {
            let counts = word(t + 12);
            Some(Keys {
                bone: bone(word(t) as u32),
                places: keys(d, word(t + 4), (counts & 0xFFFF) / 3)?,
                turns: keys(d, word(t + 8), (counts >> 16) / 4)?,
            })
        });
        let Some(tracks) = tracks.collect::<Option<Vec<_>>>() else {
            continue;
        };
        let intervals = (seconds * SECOND).round().max(1.) as usize;
        if let Ok(clip) = Clip::of_keys(seconds, intervals, tracks) {
            out.push(Found { hash, clip });
        }
    }
    out
}

fn keys<const N: usize>(d: &[u8], at: usize, count: usize) -> Option<Vec<[i16; N]>> {
    let key = |i: usize| {
        let at = at + i * N * 2;
        d.get(at..at + N * 2)?;
        Some(std::array::from_fn(|k| {
            u16(d, at + k * 2).unwrap_or(0) as i16
        }))
    };
    (0..count).map(key).collect()
}
