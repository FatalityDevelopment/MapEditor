//! The places of a mission: `mission.rdr` (`AIMm`) has zones, each a box with named points in its cells, and the
//! islands (`AIMi`) have the grids those cells are of.

use std::collections::HashMap;

use crate::{
    Res,
    bytes::{f32, u32},
};

use super::tables::text;

pub const POINT: usize = 28;

#[derive(Clone, Debug)]
pub struct Point {
    pub name: String,
    /// The zone it says it is in, and its cell there.
    pub zone: usize,
    pub cell: [u32; 2],
    pub y: f32,
    /// On the game's map.
    pub marker: bool,
    pub at: usize,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub min: [f32; 3],
    pub points: Vec<Point>,
}

pub struct Mission {
    pub zones: Vec<Zone>,
    /// Each island's hash, its first zone and how many it has.
    islands: Vec<(u32, usize, usize)>,
}

#[derive(Clone, Debug)]
pub struct Grid {
    pub min: [f32; 2],
    pub size: [u32; 2],
    pub cell: [f32; 2],
}

impl Grid {
    pub fn cell_of(&self, x: f32, z: f32) -> Option<[u32; 2]> {
        let mut out = [0; 2];
        for (k, v) in [x, z].into_iter().enumerate() {
            let c = ((v as f64 - self.min[k] as f64) / self.cell[k] as f64).floor();
            if self.cell[k] <= 0. || !(0. ..self.size[k].min(0x2000) as f64).contains(&c) {
                return None;
            }
            out[k] = c as u32;
        }
        Some(out)
    }

    /// The middle of a cell.
    pub fn place(&self, cell: [u32; 2]) -> [f32; 2] {
        [0, 1].map(|k| self.min[k] + (cell[k] as f32 + 0.5) * self.cell[k])
    }
}

fn word(d: &[u8], at: usize) -> Res<usize> {
    Ok(u32(d, at)? as usize)
}

pub fn packed(zone: usize, [x, z]: [u32; 2]) -> u32 {
    zone as u32 | x << 6 | z << 19
}

fn unpacked(v: u32) -> (usize, [u32; 2]) {
    (v as usize & 0x3F, [v >> 6 & 0x1FFF, v >> 19])
}

/// The records a vector at `at` is of.
fn vector(d: &[u8], at: usize, size: usize) -> Res<std::iter::StepBy<std::ops::Range<usize>>> {
    let (begin, end) = (word(d, at)?, word(d, at + 4)?);
    if begin > end || end > d.len() || (end - begin) % size != 0 {
        return Err(format!("The mission's list at 0x{at:X} is damaged."));
    }
    Ok((begin..end).step_by(size))
}

pub fn parse(d: &[u8]) -> Res<Mission> {
    let mut islands = Vec::new();
    for o in vector(d, 0x38, 24)? {
        islands.push((u32(d, o)?, word(d, o + 4)?, word(d, o + 8)?));
    }
    let root = word(d, 0)?;
    let boxes: Vec<usize> = vector(d, 0x28, 32)?.collect();
    if word(d, root)? != boxes.len() {
        return Err("The mission's zones and their boxes are not as many.".into());
    }
    let mut zones = Vec::new();
    for (i, b) in boxes.into_iter().enumerate() {
        let zone = word(d, root + 0x14 + i * 4)?;
        let mut points = Vec::new();
        for at in vector(d, zone + 0x20, POINT)? {
            // Some zones have an empty slot among the points.
            if d[at + 8] == 0 {
                continue;
            }
            let (zone, cell) = unpacked(u32(d, at)?);
            points.push(Point {
                name: text(d, at + 8, 16)
                    .ok_or_else(|| format!("The point at 0x{at:X} has a damaged name."))?,
                zone,
                cell,
                y: f32(d, at + 4)?,
                marker: d[at + 25] == 1,
                at,
            });
        }
        zones.push(Zone {
            min: [f32(d, b + 8)?, f32(d, b + 12)?, f32(d, b + 16)?],
            points,
        });
    }
    Ok(Mission { zones, islands })
}

/// An island's hash and its grids, one for each of its zones.
fn island(d: &[u8]) -> Res<(u32, Vec<Grid>)> {
    let count = word(d, 0)?;
    if !(1..=64).contains(&count) {
        return Err("The island's AI map is damaged.".into());
    }
    let grids = (0..count).map(|i| {
        let o = word(d, 12 + i * 4)?;
        Ok(Grid {
            min: [f32(d, o)?, f32(d, o + 8)?],
            size: [u32(d, o + 24)?, u32(d, o + 28)?],
            cell: [f32(d, o + 32)?, f32(d, o + 36)?],
        })
    });
    Ok((u32(d, 4)?, grids.collect::<Res<_>>()?))
}

impl Mission {
    /// The grid of each zone that has one, from the islands' `AIMi`.
    pub fn grids<'a>(&self, maps: impl Iterator<Item = &'a [u8]>) -> HashMap<usize, Grid> {
        let mut out = HashMap::new();
        for (hash, grids) in maps.filter_map(|d| island(d).ok()) {
            for (_, first, count) in self.islands.iter().filter(|i| i.0 == hash) {
                for (i, g) in grids.iter().take(*count).enumerate() {
                    out.entry(first + i).or_insert_with(|| g.clone());
                }
            }
        }
        out
    }

    /// Where a cell of a zone is in the world.
    pub fn place(&self, zone: usize, cell: [u32; 2], grids: &HashMap<usize, Grid>) -> [f32; 2] {
        match grids.get(&zone) {
            Some(g) => g.place(cell),
            None => Grid {
                min: [self.zones[zone].min[0], self.zones[zone].min[2]],
                size: [0; 2],
                cell: [10.; 2],
            }
            .place(cell),
        }
    }

    /// A list of a zone past its points, which a mission another tool wrote may not have.
    fn list(&self, d: &[u8], zone: usize, field: usize, size: usize) -> Vec<usize> {
        let read = || {
            let root = word(d, 0)?;
            let at = word(d, root + 0x14 + zone * 4)?;
            let end = at + field + 16;
            let points = word(d, at + 0x20)?;
            let next = match zone + 1 < self.zones.len() {
                true => word(d, root + 0x18 + zone * 4)?,
                false => 0,
            };
            if points > 0 && points < end || next > at && next < end {
                return Ok(Vec::new());
            }
            Ok::<_, String>(vector(d, at + field, size)?.collect())
        };
        read().unwrap_or_default()
    }

    /// The places of the squad and the teams: where each is stored, its cell and its flags.
    pub fn slots(&self, d: &[u8]) -> Vec<(usize, u32, u32)> {
        let all = (0..self.zones.len()).flat_map(|z| self.list(d, z, 0x64, 12));
        all.filter_map(|at| Some((at, u32(d, at).ok()?, u32(d, at + 4).ok()?)))
            .collect()
    }

    /// The objectives with a region: the name, whether it is a secondary one, and the region's middle.
    pub fn objectives(
        &self,
        d: &[u8],
        grids: &HashMap<usize, Grid>,
    ) -> Vec<(String, bool, [f32; 2])> {
        let mut out = Vec::new();
        for zone in 0..self.zones.len() {
            for at in self.list(d, zone, 0x50, 32) {
                let Some(name) = text(d, at + 16, 16) else {
                    continue;
                };
                let start = name.get(..5).unwrap_or_default().to_lowercase();
                if start != "pobj_" && start != "sobj_" {
                    continue;
                }
                let (Ok(cell), Ok(size)) = (u32(d, at), u32(d, at + 4)) else {
                    continue;
                };
                let (_, cell) = unpacked(cell);
                let [x, z] = self.place(zone, cell, grids);
                let step = grids.get(&zone).map_or([10.; 2], |g| g.cell);
                let half = [size & 0xFFFF, size >> 16].map(|s| (s as f32 - 1.) / 2.);
                let middle = [x + half[0] * step[0], z + half[1] * step[1]];
                out.push((name, start == "sobj_", middle));
            }
        }
        out
    }

    /// Where the teams of a demolition map start: a name, a team and a place each. None unless all of them are laid
    /// out as known and each is nearer to its own team's tent, as `near` tells of a seal's or a terrorist's place.
    pub fn teams(
        &self,
        d: &[u8],
        grids: &HashMap<usize, Grid>,
        is_seals: impl Fn([f32; 2]) -> bool,
    ) -> Vec<(String, u8, [u32; 2], [f32; 2])> {
        let mut slots = self.slots(d);
        slots.retain(|s| s.2 >> 16 & 0xFF == 0);
        slots.sort_by_key(|s| (s.2 & 0x30, s.2 >> 24));
        let odd = |s: &(usize, u32, u32)| s.2 & 0x00FF_FFC8 != 0 || s.2 >> 24 >= 36;
        let same = |w: &[(usize, u32, u32)]| {
            (w[0].2 >> 24, w[0].2 >> 4 & 3) == (w[1].2 >> 24, w[1].2 >> 4 & 3)
        };
        if slots.len() != 144 || slots.iter().any(odd) || slots.windows(2).any(same) {
            return Vec::new();
        }
        let all = slots.iter().map(|(_, cell, flags)| {
            let (zone, cell) = unpacked(*cell);
            let g = grids.get(&zone)?;
            let place = g.place(cell);
            let seal = flags & 0x20 == 0;
            let fits = cell[0] < g.size[0] && cell[1] < g.size[1] && is_seals(place) == seal;
            let name = format!(
                "{} start {}.{:02}",
                if seal { "SEAL" } else { "Terrorist" },
                1 + (flags >> 4 & 1),
                1 + (flags >> 24)
            );
            fits.then_some((name, if seal { 1 } else { 2 }, cell, place))
        });
        all.collect::<Option<_>>().unwrap_or_default()
    }
}
