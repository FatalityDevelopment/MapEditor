//! How characters move: clips in the package's `MOTION_S.ZAR`, which can be edited, and in the `MOTION_P.ZAR` all
//! maps share, which cannot.
//!
//! A clip: version 5, seconds, intervals between frames, the number of bones, the least and most of a turn's numbers,
//! where the names and the tracks start; 16 bytes a bone; the names, which may start with dashes; then a track for
//! each: its kind, and one place and turn or one a frame. Places are the bone's under its parent, 256 to a unit; turns
//! are quaternions of 16-bit integers.

use std::{path::PathBuf, sync::Arc};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{f32, latin1, slice, to_latin1, u16, u32},
    matrix::{Matrix, Vec3, multiply},
    store,
};

use super::{character::Skeleton, edits::Changed, mission::beside, package::Package, zed::Zed};

pub const OWN: &str = "MOTION_S.ZAR";
pub const SHARED: &str = "MOTION_P.ZAR";
const VERSION: u32 = 5;
const STEPS: f32 = 256.;
const ONE: f32 = 32767.;
/// What follows a place that stays the same in the game's own clips.
const STILL: i16 = 612;
const SIZE: usize = 0x20;

/// What a bone does in a clip: one place and one turn, or one for each frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// As it is stored, with its dashes.
    pub stored: String,
    record: [u8; 16],
    places: Vec<[i16; 4]>,
    turns: Vec<[i16; 4]>,
    /// What is stored between the places and the turns, which is not always zero.
    gap: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub seconds: f32,
    pub intervals: usize,
    range: [f32; 2],
    pub tracks: Vec<Track>,
    pad: Vec<u8>,
    tail: Vec<u8>,
}

pub fn is_clip(d: &[u8]) -> bool {
    d.len() >= SIZE && u32(d, 0) == Ok(VERSION)
}

fn whole(v: f32) -> Res<i16> {
    let r = v.round_ties_even();
    if r.is_finite() && (i16::MIN as f32..=i16::MAX as f32).contains(&r) {
        Ok(r as i16)
    } else {
        Err("A bone's place is within 128 units of its parent.".into())
    }
}

fn place(v: Vec3) -> Res<[i16; 4]> {
    let [x, y, z] = v.map(|v| whole(v * STEPS));
    Ok([x?, y?, z?, STILL])
}

/// A turn of length 1; none at all when the numbers are none.
fn even(q: [f32; 4]) -> [f32; 4] {
    let long = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    if long > 1e-6 {
        q.map(|v| v / long)
    } else {
        [0., 0., 0., 1.]
    }
}

fn turn(q: [f32; 4]) -> [i16; 4] {
    even(q).map(|v| (v * ONE).round_ties_even() as i16)
}

fn units(v: &[i16; 4]) -> Vec3 {
    [v[0], v[1], v[2]].map(|v| v as f32 / STEPS)
}

/// The turn from one to another, the short way.
fn between(a: [f32; 4], b: [f32; 4], much: f32) -> [f32; 4] {
    let same = (0..4).map(|k| a[k] * b[k]).sum::<f32>() >= 0.;
    let side = if same { 1. } else { -1. };
    even(std::array::from_fn(|k| a[k] + (side * b[k] - a[k]) * much))
}

/// The two keys a frame is between, and how far it is from the first.
fn at(count: usize, frame: f32) -> (usize, usize, f32) {
    if count < 2 {
        return (0, 0, 0.);
    }
    let first = (frame.max(0.) as usize).min(count - 2);
    (first, first + 1, (frame - first as f32).clamp(0., 1.))
}

impl Track {
    /// Its places, whose fourth number means nothing here, and its turns.
    pub fn keys(&self) -> (&[[i16; 4]], &[[i16; 4]]) {
        (&self.places, &self.turns)
    }

    pub fn name(&self) -> &str {
        self.stored.trim_start_matches('-')
    }

    pub fn moves(&self) -> bool {
        self.places.len() > 1 || self.turns.len() > 1
    }

    fn kind(&self) -> u32 {
        match (self.places.len() > 1, self.turns.len() > 1) {
            (true, true) => 0x0C,
            (true, false) => 0x1C,
            (false, true) => 0x2C,
            (false, false) => 0x3C,
        }
    }

    /// Its place and turn under its parent, at a frame or between two.
    pub fn sample(&self, frame: f32) -> (Vec3, [f32; 4]) {
        let (a, b, much) = at(self.places.len(), frame);
        let still = |i: usize| self.places.get(i).map_or([0.; 3], units);
        let (from, to) = (still(a), still(b));
        let place = std::array::from_fn(|k| from[k] + (to[k] - from[k]) * much);
        let (a, b, much) = at(self.turns.len(), frame);
        let turned = |i: usize| {
            let turn = self.turns.get(i).map(|t| even(t.map(|v| v as f32 / ONE)));
            turn.unwrap_or([0., 0., 0., 1.])
        };
        (place, between(turned(a), turned(b), much))
    }

    /// Sets the place at a frame, or at all of them with one.
    pub fn set_place(&mut self, frame: Option<usize>, count: usize, v: Vec3) -> Res<()> {
        let key = place(v)?;
        match frame {
            None => self.places = vec![key],
            Some(f) => {
                if self.places.len() == 1 {
                    self.places = vec![self.places[0]; count];
                }
                self.places[f] = key;
            }
        }
        Ok(())
    }

    pub fn set_turn(&mut self, frame: Option<usize>, count: usize, q: [f32; 4]) {
        match frame {
            None => self.turns = vec![turn(q)],
            Some(f) => {
                if self.turns.len() == 1 {
                    self.turns = vec![self.turns[0]; count];
                }
                self.turns[f] = turn(q);
            }
        }
    }
}

/// A place and a turn as a matrix.
pub fn matrix(place: Vec3, [x, y, z, w]: [f32; 4]) -> Matrix {
    [
        1. - 2. * (y * y + z * z),
        2. * (x * y + z * w),
        2. * (x * z - y * w),
        0.,
        2. * (x * y - z * w),
        1. - 2. * (x * x + z * z),
        2. * (y * z + x * w),
        0.,
        2. * (x * z + y * w),
        2. * (y * z - x * w),
        1. - 2. * (x * x + y * y),
        0.,
        place[0],
        place[1],
        place[2],
        1.,
    ]
}

/// The turn of a matrix whose axes are 1 long.
pub fn turn_of(m: &Matrix) -> [f32; 4] {
    let (a, b, c) = (m[0], m[5], m[10]);
    let trace = a + b + c;
    even(if trace > 0. {
        let s = (trace + 1.).sqrt() * 2.;
        [
            (m[6] - m[9]) / s,
            (m[8] - m[2]) / s,
            (m[1] - m[4]) / s,
            s / 4.,
        ]
    } else if a > b && a > c {
        let s = (1. + a - b - c).sqrt() * 2.;
        [
            s / 4.,
            (m[4] + m[1]) / s,
            (m[8] + m[2]) / s,
            (m[6] - m[9]) / s,
        ]
    } else if b > c {
        let s = (1. + b - a - c).sqrt() * 2.;
        [
            (m[4] + m[1]) / s,
            s / 4.,
            (m[9] + m[6]) / s,
            (m[8] - m[2]) / s,
        ]
    } else {
        let s = (1. + c - a - b).sqrt() * 2.;
        [
            (m[8] + m[2]) / s,
            (m[9] + m[6]) / s,
            s / 4.,
            (m[1] - m[4]) / s,
        ]
    })
}

/// What a bone does in a clip of another game; none of either where it stays as it is at rest.
pub struct Keys {
    pub bone: String,
    pub places: Vec<[i16; 3]>,
    pub turns: Vec<[i16; 4]>,
}

/// The same as numbers, which are not yet as a clip has them.
pub struct Moves {
    pub bone: String,
    pub places: Vec<Vec3>,
    pub turns: Vec<[f32; 4]>,
}

impl Clip {
    /// A clip of tracks that each have some keys, spread evenly over its time.
    pub fn of_keys(seconds: f32, intervals: usize, all: Vec<Keys>) -> Res<Self> {
        if !(1..=10_000).contains(&intervals) {
            return Err("A clip has 1 to 10,000 frames.".into());
        }
        let mut tracks = Vec::new();
        for k in all {
            let mut t = Track {
                stored: k.bone,
                record: [0; 16],
                places: k.places.iter().map(|p| [p[0], p[1], p[2], STILL]).collect(),
                turns: k.turns,
                gap: Vec::new(),
            };
            let spread = |count: usize| {
                let last = count.saturating_sub(1) as f32;
                (0..=intervals).map(move |i| i as f32 / intervals as f32 * last)
            };
            if t.places.len() > 1 && t.places.len() != intervals + 1 {
                let all = spread(t.places.len()).map(|f| place(t.sample(f).0));
                t.places = all.collect::<Res<_>>()?;
            }
            if t.turns.len() > 1 && t.turns.len() != intervals + 1 {
                t.turns = spread(t.turns.len()).map(|f| turn(t.sample(f).1)).collect();
            }
            tracks.push(t);
        }
        Ok(Self {
            seconds,
            intervals,
            range: [-1., 1.],
            tracks,
            pad: Vec::new(),
            tail: Vec::new(),
        })
    }

    /// A clip with the places and turns of its bones at every frame.
    pub fn of_moves(seconds: f32, intervals: usize, all: Vec<Moves>) -> Res<Self> {
        let of = |m: Moves| {
            let places = m
                .places
                .into_iter()
                .map(|p| place(p).map(|p| [p[0], p[1], p[2]]));
            Ok(Keys {
                bone: m.bone,
                places: places.collect::<Res<_>>()?,
                turns: m.turns.into_iter().map(turn).collect(),
            })
        };
        Self::of_keys(
            seconds,
            intervals,
            all.into_iter().map(of).collect::<Res<_>>()?,
        )
    }

    /// Other keys for the bones of this one: for each the places, none to stay where it is, and the turns.
    pub fn with_keys(
        &self,
        seconds: f32,
        intervals: usize,
        keys: Vec<(Vec<Vec3>, Vec<[f32; 4]>)>,
    ) -> Res<Self> {
        let mut out = self.clone();
        (out.seconds, out.intervals) = (seconds, intervals);
        out.tail = Vec::new();
        for (t, (places, turns)) in out.tracks.iter_mut().zip(keys) {
            t.places.truncate(1);
            if !places.is_empty() {
                t.places = places.into_iter().map(place).collect::<Res<_>>()?;
            }
            t.turns = turns.into_iter().map(turn).collect();
            t.gap = Vec::new();
        }
        Ok(out)
    }

    pub fn parse(d: &[u8]) -> Res<Self> {
        if !is_clip(d) {
            return Err("It is not a clip the editor knows.".into());
        }
        let word = |at: usize| Ok::<_, String>(u32(d, at)? as usize);
        let (bones, names, tracks) = (word(0x0C)?, word(0x18)?, word(0x1C)?);
        let mut out = Self {
            seconds: f32(d, 4)?,
            intervals: word(8)?,
            range: [f32(d, 0x10)?, f32(d, 0x14)?],
            tracks: Vec::new(),
            pad: Vec::new(),
            tail: Vec::new(),
        };
        if bones > 512 || out.intervals > 100_000 {
            return Err("The clip's header is damaged.".into());
        }
        let mut at = names;
        for i in 0..bones {
            let rest = d.get(at..).unwrap_or_default();
            let end = rest.iter().position(|b| *b == 0);
            let end = end.ok_or("A bone's name in the clip has no end.")?;
            out.tracks.push(Track {
                stored: latin1(&rest[..end]),
                record: *slice(d, SIZE + i * 16, 16)?.first_chunk().unwrap(),
                places: Vec::new(),
                turns: Vec::new(),
                gap: Vec::new(),
            });
            at += end + 1;
        }
        out.pad = d.get(at..tracks).unwrap_or_default().to_vec();
        let count = out.samples();
        let keys = |at: usize, size: usize, count: usize| -> Res<Vec<[i16; 4]>> {
            let all = slice(d, at, size * 2 * count)?;
            Ok(all
                .chunks_exact(size * 2)
                .map(|k| std::array::from_fn(|i| u16(k, i * 2).map_or(STILL, |v| v as i16)))
                .collect())
        };
        let mut at = tracks;
        for t in &mut out.tracks {
            let kind = u32(d, at)?;
            at += 4;
            let turns = match kind {
                0x3C | 0x2C => {
                    t.places = keys(at, 4, 1)?;
                    at += 8;
                    if kind == 0x2C { count } else { 1 }
                }
                0x1C | 0x0C => {
                    t.places = keys(at, 3, count)?;
                    at += 6 * count;
                    let end = at.next_multiple_of(4);
                    t.gap = slice(d, at, end - at)?.to_vec();
                    at = end;
                    if kind == 0x0C { count } else { 1 }
                }
                _ => return Err(format!("{} has a track of no known kind.", t.stored)),
            };
            t.turns = keys(at, 4, turns)?;
            at += 8 * turns;
        }
        out.tail = d.get(at..).unwrap_or_default().to_vec();
        Ok(out)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let names: Vec<u8> = self
            .tracks
            .iter()
            .flat_map(|t| [to_latin1(&t.stored), vec![0]].concat())
            .collect();
        let at = SIZE + 16 * self.tracks.len();
        let tracks = (at + names.len()).next_multiple_of(4);
        let mut out = Vec::new();
        for v in [
            VERSION,
            self.seconds.to_bits(),
            self.intervals as u32,
            self.tracks.len() as u32,
            self.range[0].to_bits(),
            self.range[1].to_bits(),
            at as u32,
            tracks as u32,
        ] {
            out.extend(v.to_le_bytes());
        }
        out.extend(self.tracks.iter().flat_map(|t| t.record));
        out.extend(names);
        if self.pad.len() == tracks - out.len() {
            out.extend(&self.pad);
        }
        out.resize(tracks, 0);
        fn keys(out: &mut Vec<u8>, all: &[[i16; 4]], size: usize) {
            let all = all.iter().flat_map(|k| &k[..size]);
            out.extend(all.flat_map(|v| v.to_le_bytes()));
        }
        for t in &self.tracks {
            out.extend(t.kind().to_le_bytes());
            if t.places.len() == 1 {
                keys(&mut out, &t.places, 4);
            } else {
                keys(&mut out, &t.places, 3);
                let end = out.len().next_multiple_of(4);
                if t.gap.len() == end - out.len() {
                    out.extend(&t.gap);
                }
                out.resize(end, 0);
            }
            keys(&mut out, &t.turns, 4);
        }
        out.extend(&self.tail);
        out
    }

    pub fn samples(&self) -> usize {
        self.intervals + 1
    }

    pub fn rate(&self) -> f32 {
        if self.seconds > 0. && self.intervals > 0 {
            self.intervals as f32 / self.seconds
        } else {
            30.
        }
    }

    /// The frame at a time, between two when it is.
    pub fn frame(&self, time: f32) -> f32 {
        time / self.seconds.max(1e-6) * self.intervals as f32
    }

    pub fn track(&self, bone: &str) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|t| t.name().eq_ignore_ascii_case(bone))
    }

    /// The same with another number of frames, in the same time.
    pub fn resample(&mut self, intervals: usize) -> Res<()> {
        if !(1..=10_000).contains(&intervals) {
            return Err("A clip has 1 to 10,000 frames.".into());
        }
        let by = self.intervals as f32 / intervals as f32;
        for t in &mut self.tracks {
            let all: Vec<_> = (0..=intervals).map(|i| t.sample(i as f32 * by)).collect();
            if t.places.len() > 1 {
                let places = all.iter().map(|(p, _)| place(*p));
                t.places = places.collect::<Res<_>>()?;
            }
            if t.turns.len() > 1 {
                t.turns = all.iter().map(|(_, q)| turn(*q)).collect();
            }
        }
        self.intervals = intervals;
        Ok(())
    }
}

/// The bones only clips have, and what they hang from.
const HUNG: [(&str, &str); 9] = [
    ("rifle", "rhand"),
    ("pistol", "rhand"),
    ("weapon", "rhand"),
    ("launcher", "rhand"),
    ("rifle_out", "spinehi"),
    ("back", "spinehi"),
    ("do_not_use", "hips"),
    ("righttoe", "rightFoot"),
    ("lefttoe", "leftFoot"),
];

/// The names SOCOM 3 has for bones the clips name as SOCOM II does.
const OTHERS: [(&str, &str); 9] = [
    ("rhand", "righthand"),
    ("lhand", "lefthand"),
    ("rfoot", "rightfoot"),
    ("lfoot", "leftfoot"),
    ("hips", "pelvis"),
    ("rhand", "r hand"),
    ("lhand", "l hand"),
    ("rfoot", "r foot"),
    ("lfoot", "l foot"),
];

/// A bone as it is posed: the skeleton's first, as they are there, then those only the clip has.
#[derive(Clone, Debug)]
pub struct Posed {
    pub name: String,
    pub parent: Option<usize>,
    /// Its track in the clip.
    pub track: Option<usize>,
    pub local: Matrix,
    pub world: Matrix,
}

pub fn bone_of(bones: &[Posed], name: &str) -> Option<usize> {
    let find = |n: &str| bones.iter().position(|b| b.name.eq_ignore_ascii_case(n));
    let other = || {
        let mut others = OTHERS.iter().filter(|o| o.0.eq_ignore_ascii_case(name));
        others.find_map(|o| find(o.1))
    };
    find(name).or_else(other)
}

/// A skeleton at a time of a clip, or at rest without one.
pub fn pose(skeleton: &Skeleton, clip: Option<&Clip>, time: f32) -> Vec<Posed> {
    let mut out: Vec<Posed> = skeleton
        .bones
        .iter()
        .map(|b| Posed {
            name: b.name.clone(),
            parent: b.parent,
            track: None,
            local: b.local,
            world: b.world,
        })
        .collect();
    let Some(clip) = clip else { return out };
    let frame = clip.frame(time);
    for (i, t) in clip.tracks.iter().enumerate() {
        let (at, turned) = t.sample(frame);
        let local = matrix(at, turned);
        let own = out[..skeleton.bones.len()]
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(t.name()));
        match own.or_else(|| bone_of(&out, t.name())) {
            Some(b) => {
                let mut local = local;
                if t.turns.is_empty() {
                    local[..12].copy_from_slice(&out[b].local[..12]);
                }
                if t.places.is_empty() {
                    local[12..].copy_from_slice(&out[b].local[12..]);
                }
                (out[b].track, out[b].local) = (Some(i), local);
            }
            None => {
                let from = HUNG.iter().find(|h| h.0.eq_ignore_ascii_case(t.name()));
                let parent = bone_of(&out, from.map_or("hips", |h| h.1));
                out.push(Posed {
                    name: t.name().to_owned(),
                    parent,
                    track: Some(i),
                    local,
                    world: local,
                });
            }
        }
    }
    settle(&mut out);
    out
}

/// Places bones in the model from their places under their parents.
pub fn settle(bones: &mut [Posed]) {
    for i in 0..bones.len() {
        let above = bones[i].parent.filter(|p| *p < i).map(|p| bones[p].world);
        bones[i].world = above.map_or(bones[i].local, |w| multiply(&w, &bones[i].local));
    }
}

/// Where a weapon is held: the clip's own place for it, else the right hand.
pub fn held(bones: &[Posed]) -> Option<&Matrix> {
    let named = |n: &str| bones.iter().find(|b| b.name.eq_ignore_ascii_case(n));
    named("rifle")
        .or_else(|| bone_of(bones, "rhand").map(|b| &bones[b]))
        .map(|b| &b.world)
}

/// A place and turn in degrees of a worn thing on its bone, which are Maya's: about X, then Y, then Z.
pub fn worn(place: Vec3, degrees: Vec3) -> Matrix {
    let [x, y, z] = [
        crate::matrix::turn([1., 0., 0.], degrees[0]),
        crate::matrix::turn([0., 1., 0.], degrees[1]),
        crate::matrix::turn([0., 0., 1.], degrees[2]),
    ];
    let mut m = multiply(&z, &multiply(&y, &x));
    m[12..15].copy_from_slice(&place);
    m
}

// -- a package's clips

/// The clips all maps share, from beside the package.
#[derive(Default)]
pub struct Library {
    pub path: Option<PathBuf>,
    clips: Vec<(String, Vec<u8>)>,
    /// Those of another game.
    guests: Arc<Vec<(String, Clip)>>,
}

impl Library {
    pub fn of(p: &Package) -> Self {
        if let Some(g) = &p.guest {
            return Self {
                guests: g.clips(),
                ..Self::default()
            };
        }
        let own = p.file(SHARED).ok().and_then(|f| f.zed().ok());
        if let Some(z) = own {
            return Self {
                clips: clips_in(z),
                ..Self::default()
            };
        }
        let path = beside(p, SHARED);
        let read = || Zed::parse(&store::read(path.as_ref()?).ok()?).ok();
        Self {
            clips: read().map(|z| clips_in(&z)).unwrap_or_default(),
            path,
            guests: Arc::default(),
        }
    }
}

fn clips_in(z: &Zed) -> Vec<(String, Vec<u8>)> {
    let all = z.nodes.iter().filter(|n| is_clip(&n.data));
    all.map(|n| (n.name.clone(), n.data.clone())).collect()
}

/// A clip that can be played, and whether it is the package's own.
#[derive(Clone, Debug)]
pub struct Named {
    pub name: String,
    pub own: bool,
}

/// The package's clips, then the shared ones it has none of the same name for.
pub fn names(p: &Package, library: &Library) -> Vec<Named> {
    let own = p.file(OWN).ok().and_then(|f| f.zed().ok());
    let own = own.map(|z| z.nodes.iter().filter(|n| is_clip(&n.data)));
    let mut out: Vec<Named> = own
        .into_iter()
        .flatten()
        .map(|n| Named {
            name: n.name.clone(),
            own: true,
        })
        .collect();
    let mine: std::collections::HashSet<String> =
        out.iter().map(|c| c.name.to_lowercase()).collect();
    let guests = library.guests.iter().map(|(n, _)| n);
    let others = library.clips.iter().map(|(n, _)| n).chain(guests);
    out.extend(
        others
            .filter(|n| !mine.contains(&n.to_lowercase()))
            .map(|n| Named {
                name: n.clone(),
                own: false,
            }),
    );
    out
}

/// A clip by its name; the package's own first. `own` asks for one of the two only.
pub fn find(p: &Package, library: &Library, name: &str, own: Option<bool>) -> Res<(Clip, bool)> {
    let is = |n: &str| n.eq_ignore_ascii_case(name);
    let mine = p.file(OWN).ok().and_then(|f| f.zed().ok()).and_then(|z| {
        let mut all = z.nodes.iter();
        all.find(|n| is(&n.name) && is_clip(&n.data))
    });
    if let Some(n) = mine.filter(|_| own != Some(false)) {
        return Ok((Clip::parse(&n.data)?, true));
    }
    let guest = library.guests.iter().find(|(n, _)| is(n));
    if let Some((_, clip)) = guest.filter(|_| own != Some(true)) {
        return Ok((clip.clone(), false));
    }
    let shared = library.clips.iter().find(|(n, _)| is(n));
    match shared.filter(|_| own != Some(true)) {
        Some((_, d)) => Ok((Clip::parse(d)?, false)),
        None if own == Some(true) => Err(format!(
            "The package has no clip {name} of its own. A shared one has to be copied into it first (addAnimation)."
        )),
        None => Err(format!("There is no clip {name}.")),
    }
}

fn check_name(name: &str) -> Res<()> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if (1..=63).contains(&name.len()) && name.bytes().all(plain) {
        Ok(())
    } else {
        Err(format!(
            "{name} is not a clip's name: 1 to 63 letters, digits and _."
        ))
    }
}

/// The package's file of clips, a copy to change.
fn open(p: &Package) -> Res<(String, Zed)> {
    let f = p
        .file(OWN)
        .map_err(|_| format!("The package has no {OWN} for clips of its own."))?;
    Ok((f.name.clone(), f.zed()?.clone()))
}

fn record(z: &Zed, name: &str) -> Res<usize> {
    z.find(name)
        .ok_or_else(|| format!("The package has no clip {name} of its own."))
}

fn one((name, z): (String, Zed)) -> Changed {
    vec![(name, z.to_bytes())]
}

/// Adds a clip, after another or at the end.
pub fn add(p: &Package, name: &str, clip: &Clip, after: Option<&str>) -> Res<Changed> {
    check_name(name)?;
    let (file, mut z) = open(p)?;
    if z.find(name).is_some() {
        return Err(format!("The package already has a clip {name}."));
    }
    let children = z.nodes.first().map_or(0, |n| n.children);
    let at = match after {
        Some(a) => record(&z, a)? + 1,
        None => z.nodes.len(),
    };
    z.push(name, clip.to_bytes(), children);
    z.root_value += 1;
    let last = z.nodes.pop().expect("it was just added");
    z.nodes.insert(at, last);
    Ok(one((file, z)))
}

pub fn replace(p: &Package, name: &str, clip: &Clip) -> Res<Changed> {
    let (file, mut z) = open(p)?;
    let at = record(&z, name)?;
    z.nodes[at].data = clip.to_bytes();
    Ok(one((file, z)))
}

pub fn delete(p: &Package, name: &str) -> Res<Changed> {
    let (file, mut z) = open(p)?;
    let at = record(&z, name)?;
    z.cut(at);
    Ok(one((file, z)))
}

pub fn rename(p: &Package, name: &str, new: &str) -> Res<Changed> {
    check_name(new)?;
    let (file, mut z) = open(p)?;
    let at = record(&z, name)?;
    if z.find(new).is_some_and(|i| i != at) {
        return Err(format!("The package already has a clip {new}."));
    }
    z.rename(at, new);
    Ok(one((file, z)))
}

fn about(name: &str, own: bool, c: &Clip) -> Value {
    json!({
        "name": name, "source": if own { "package" } else { "shared" }, "editable": own,
        "duration": c.seconds, "frames": c.intervals, "samples": c.samples(), "fps": c.rate(),
    })
}

/// The clips by a part of their name and where they are from, for an AI.
pub fn list_json(
    p: &Package,
    library: &Library,
    query: Option<&str>,
    source: Option<&str>,
) -> Value {
    let query = query.unwrap_or_default().to_lowercase();
    let clips: Vec<Value> = names(p, library)
        .into_iter()
        .filter(|n| n.name.to_lowercase().contains(&query))
        .filter(|n| source.is_none_or(|s| (s == "package") == n.own))
        .filter_map(|n| {
            let (clip, own) = find(p, library, &n.name, Some(n.own)).ok()?;
            let mut v = about(&n.name, own, &clip);
            v["bones"] = clip.tracks.len().into();
            Some(v)
        })
        .collect();
    json!({ "sharedPath": library.path, "clips": clips })
}

/// A clip with all its keys, for an AI.
pub fn json(name: &str, own: bool, c: &Clip) -> Value {
    let mut out = about(name, own, c);
    let tracks = c.tracks.iter().map(|t| {
        let turns = t.turns.iter().map(|q| even(q.map(|v| v as f32 / ONE)));
        json!({
            "name": t.name(),
            "positions": t.places.iter().map(units).collect::<Vec<_>>(),
            "rotations": turns.collect::<Vec<_>>(),
        })
    });
    out["bones"] = tracks.collect();
    out
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use super::*;

    /// A clip of one second and four intervals: the hips go up, the head turns and the rifle stays.
    pub fn clip() -> Clip {
        let track = |name: &str, places: Vec<Vec3>, turns: Vec<[f32; 4]>| Track {
            stored: name.into(),
            record: [7; 16],
            places: places.into_iter().map(|p| place(p).unwrap()).collect(),
            turns: turns.into_iter().map(turn).collect(),
            gap: Vec::new(),
        };
        let quarter = |much: f32| {
            let (s, c) = (much * std::f32::consts::FRAC_PI_4).sin_cos();
            [s, 0., 0., c]
        };
        let still = vec![[0., 0., 0., 1.]];
        let up = (0..5).map(|i| [0., 4. + i as f32 / 4., 0.]).collect();
        let head = (0..5).map(|i| quarter(i as f32 / 4.)).collect();
        Clip {
            seconds: 1.,
            intervals: 4,
            range: [-1., 1.],
            tracks: vec![
                track("--hips", up, still.clone()),
                track("---head", vec![[0., 4., 0.]], head),
                track("rifle", vec![[1., 0., 0.]], still),
            ],
            pad: Vec::new(),
            tail: vec![1, 2, 3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, matrix::apply, zipper::character};

    #[test]
    fn clips_are_written_as_they_were() {
        let clip = sample::clip();
        let d = clip.to_bytes();
        let mut read = Clip::parse(&d).unwrap();
        assert_eq!(read.to_bytes(), d);
        assert_eq!(read.tracks[0].gap.len(), 2);
        read.tracks[0].gap = vec![9, 9];
        let odd = read.to_bytes();
        assert_eq!(Clip::parse(&odd).unwrap().to_bytes(), odd);
        for len in 0..d.len() {
            let _ = Clip::parse(&d[..len]);
        }
    }

    #[test]
    fn a_character_follows_a_clip() {
        let dir = Folder::new("motion-pose");
        let p = Package::open(&dir.people()).unwrap();
        let m = p.models().iter().find(|m| m.name == "MESH_man").unwrap();
        let skeleton = character::skeleton(&p, m).unwrap();
        let clip = sample::clip();
        let bones = pose(&skeleton, Some(&clip), 1.);
        assert_eq!(bones.len(), 5);
        let at = |name: &str, p| apply(&bones[bone_of(&bones, name).unwrap()].world, p);
        let near = |a: Vec3, b: Vec3| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01);
        assert!(near(at("hips", [0.; 3]), [0., 5., 0.]));
        assert!(
            near(at("head", [0., 1., 0.]), [0., 9., 1.]),
            "{:?}",
            at("head", [0., 1., 0.])
        );
        // There is no hand here for the rifle to hang from.
        assert!(near(at("rifle", [0.; 3]), [1., 0., 0.]));
        assert!(held(&bones).is_some());
        let half = pose(&skeleton, Some(&clip), 0.125);
        assert!((half[1].world[13] - 4.125).abs() < 0.01);
        for q in [
            [0.5, 0.5, 0.5, 0.5],
            [0., 1., 0., 0.],
            [0.1, -0.7, 0.2, 0.3],
            [1., 0., 0., 0.],
        ] {
            let q = even(q);
            let back = turn_of(&matrix([0.; 3], q));
            let dot: f32 = (0..4).map(|k| q[k] * back[k]).sum();
            assert!(dot.abs() > 0.9999, "{q:?} {back:?}");
        }
        assert!(near(
            apply(&worn([1., 0., 0.], [90., 0., 90.]), [0., 1., 0.]),
            [1., 0., 1.]
        ));
    }

    #[test]
    fn a_clip_has_other_frames_and_keys() {
        let mut clip = sample::clip();
        clip.resample(8).unwrap();
        assert_eq!(clip.samples(), 9);
        let hips = clip.track("HIPS").unwrap();
        assert!((hips.sample(1.).0[1] - 4.125).abs() < 0.01);
        assert_eq!(clip.tracks[2].places.len(), 1);
        let count = clip.samples();
        clip.tracks[2]
            .set_place(Some(3), count, [0., 2., 0.])
            .unwrap();
        assert_eq!(clip.tracks[2].sample(3.).0, [0., 2., 0.]);
        assert_eq!(clip.tracks[2].sample(4.).0, [1., 0., 0.]);
        assert!(
            clip.tracks[2]
                .set_place(None, count, [200., 0., 0.])
                .is_err()
        );
        clip.tracks[1].set_turn(None, count, [0., 0., 0., 2.]);
        assert!(!clip.tracks[1].moves());
        assert_eq!(
            Clip::parse(&clip.to_bytes()).unwrap().tracks[1]
                .sample(5.)
                .1,
            [0., 0., 0., 1.]
        );
        assert!(clip.resample(0).is_err());
    }
}
