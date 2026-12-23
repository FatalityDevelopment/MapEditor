//! AIMAPS.MPS: the AI maps (grids with the floor's height in each cell) and the map's named points, which are its
//! starts and waypoints. A point is 24 bytes: name[16], team, kind, two bytes, and its cell in the first grid.

use crate::{
    Res,
    bytes::{f32, put, put_u32, u16, u32},
};

const RECORD: usize = 24;
const MOST: usize = 256;

#[derive(Clone, Debug)]
pub struct Grid {
    offset: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub scale_x: f32,
    pub scale_z: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Start,
    Waypoint,
    Spectator,
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Start => "start",
            Kind::Waypoint => "waypoint",
            Kind::Spectator => "spectator",
            Kind::Other => "other",
        }
    }

    pub fn parse(name: &str) -> Res<Self> {
        match name.to_lowercase().as_str() {
            "start" => Ok(Kind::Start),
            "waypoint" => Ok(Kind::Waypoint),
            "other" => Ok(Kind::Other),
            _ => Err("A point's kind is start, waypoint or other.".into()),
        }
    }

    fn byte(self) -> u8 {
        match self {
            Kind::Start => 2,
            Kind::Waypoint => 1,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Point {
    pub name: String,
    pub team: u8,
    pub kind: Kind,
    pub cell: [u32; 2],
    pub x: f32,
    /// The floor in its cell, where the grid has one.
    pub y: Option<f32>,
    pub z: f32,
    at: usize,
}

impl Point {
    /// One of another game, which this file does not have.
    pub fn at(name: &str, team: u8, kind: Kind, cell: [u32; 2], [x, y, z]: [f32; 3]) -> Self {
        Self {
            name: name.to_owned(),
            team,
            kind,
            cell,
            x,
            y: Some(y),
            z,
            at: 0,
        }
    }
}

struct Table {
    at: usize,
    points: Vec<Point>,
}

/// The first AI map, whose grid the points are in.
pub fn grid(mps: &[u8]) -> Option<Grid> {
    all_grids(mps).next()
}

pub fn grids(mps: &[u8]) -> Vec<Grid> {
    all_grids(mps).collect()
}

fn all_grids(mps: &[u8]) -> impl Iterator<Item = Grid> {
    let end = (mps.len() + 1).saturating_sub(0x80);
    (0x28..end).step_by(4).filter_map(move |at| {
        if u32(mps, at).ok()? != 0x17 {
            return None;
        }
        let f = |k| f32(mps, at + k).unwrap_or(f32::NAN);
        let (width, height) = (u32(mps, at + 0x1C).ok()?, u32(mps, at + 0x20).ok()?);
        let (scale_x, scale_z) = (f(0x24), f(0x28));
        let size = 1..=5000;
        let scale = |s: f32| s > 0. && s < 1e6;
        if !size.contains(&width) || !size.contains(&height) || !scale(scale_x) || !scale(scale_z) {
            return None;
        }
        let name: Vec<u8> = mps[at + 0x38..at + 0x58]
            .iter()
            .copied()
            .take_while(|b| *b != 0)
            .collect();
        if !name.iter().all(|b| (0x20..0x7F).contains(b)) {
            return None;
        }
        let name = String::from_utf8(name).ok()?.trim().to_owned();
        (!name.is_empty()).then(|| Grid {
            offset: at,
            name,
            width,
            height,
            min: [f(4), f(8), f(0xC)],
            max: [f(0x10), f(0x14), f(0x18)],
            scale_x,
            scale_z,
        })
    })
}

impl Grid {
    /// The cell at a place, when it is on the grid.
    fn cell(&self, x: f32, z: f32) -> Option<[u32; 2]> {
        let cx = ((x - self.min[0]) / self.scale_x).floor();
        let cz = ((z - self.min[2]) / self.scale_z).floor();
        (cx >= 0. && cz >= 0. && cx < self.width as f32 && cz < self.height as f32)
            .then_some([cx as u32, cz as u32])
    }

    /// The floor in a cell. The grid keeps, a row, where its cells start and end and the index of the first, and
    /// 8 bytes a cell, with the height in 11 bits between the grid's lowest and highest.
    pub fn floor(&self, mps: &[u8], cell: [u32; 2]) -> Option<f32> {
        let level = u16(mps, self.cell_at(mps, cell)? + 1).ok()? & 0x7FF;
        Some(self.min[1] + level as f32 / 2047. * (self.max[1] - self.min[1]))
    }

    /// Where a cell's bytes are, when the grid keeps it.
    pub fn cell_at(&self, mps: &[u8], [x, z]: [u32; 2]) -> Option<usize> {
        if x >= self.width || z >= self.height {
            return None;
        }
        let sub = self.offset + 0x58;
        let count = u32(mps, sub + 0x1C).ok()?;
        let cells = sub + 0x50;
        let row = cells + count as usize * 8 + z as usize * 12;
        let (first, end) = (u16(mps, row).ok()? as u32, u16(mps, row + 2).ok()? as u32);
        if !(first..end).contains(&x) {
            return None;
        }
        let index = u32(mps, row + 4).ok()?.checked_add(x - first)?;
        let at = cells + index as usize * 8;
        (index < count && at + 8 <= mps.len()).then_some(at)
    }

    /// The floor under a place.
    pub fn height_at(&self, mps: &[u8], x: f32, z: f32) -> Option<f32> {
        self.floor(mps, self.cell(x, z)?)
    }

    pub fn contains(&self, x: f32, z: f32) -> bool {
        (self.min[0]..=self.max[0]).contains(&x) && (self.min[2]..=self.max[2]).contains(&z)
    }
}

/// Changes the name, the bounds or the size of the cells of an AI map.
pub fn set_grid(
    mps: &[u8],
    map: usize,
    name: Option<&str>,
    min: Option<[f32; 3]>,
    max: Option<[f32; 3]>,
    scale: Option<[f32; 2]>,
) -> Res<Vec<u8>> {
    let g = all_grids(mps)
        .nth(map)
        .ok_or_else(|| format!("There is no AI map {map}."))?;
    let mut out = mps.to_vec();
    if let Some(n) = name {
        if n.trim().is_empty() || n.len() > 31 || !n.bytes().all(|b| (0x20..0x7F).contains(&b)) {
            return Err("An AI map's name is 1 to 31 plain characters.".into());
        }
        out[g.offset + 0x38..g.offset + 0x58].fill(0);
        put(&mut out, g.offset + 0x38, n.as_bytes());
    }
    let (min, max) = (min.unwrap_or(g.min), max.unwrap_or(g.max));
    let scale = scale.unwrap_or([g.scale_x, g.scale_z]);
    if (0..3).any(|k| min[k] > max[k]) || scale.iter().any(|s| *s <= 0. || *s >= 1e6) {
        return Err("An AI map ends after it starts, and its cells are larger than 0.".into());
    }
    for (at, v) in [(4, &min[..]), (0x10, &max), (0x24, &scale)] {
        for (k, v) in v.iter().enumerate() {
            put(&mut out, g.offset + at + k * 4, &v.to_le_bytes());
        }
    }
    Ok(out)
}

/// The table is found by its content: nothing in the file says where it is.
fn table(mps: &[u8]) -> Option<Table> {
    let grid = grid(mps)?;
    let end = mps.len().checked_sub(8 + RECORD)?;
    (0..=end).step_by(4).find_map(|at| {
        let count = u32(mps, at).ok()? as usize;
        if !(1..=MOST).contains(&count) || at + 8 + count * RECORD > mps.len() {
            return None;
        }
        let points: Option<Vec<Point>> = (0..count)
            .map(|i| point(mps, &grid, at + 8 + i * RECORD))
            .collect();
        points
            .filter(|p| {
                p.iter()
                    .any(|p| matches!(p.kind, Kind::Start | Kind::Waypoint))
            })
            .map(|points| Table { at, points })
    })
}

fn point(mps: &[u8], grid: &Grid, at: usize) -> Option<Point> {
    let r = mps.get(at..at + RECORD)?;
    let len = r[..16].iter().position(|b| *b == 0).unwrap_or(16);
    let name = &r[..len];
    if len < 2
        || !name.iter().all(|b| (0x20..0x7F).contains(b))
        || name[0] == b' '
        || name[len - 1] == b' '
        || r[len..16].iter().any(|b| *b != 0)
    {
        return None;
    }
    let packed = u32(r, 20).ok()?;
    let cell = [packed >> 6 & 0x1FFF, packed >> 19 & 0x1FFF];
    if packed != 0 && (cell[0] >= grid.width || cell[1] >= grid.height) {
        return None;
    }
    Some(Point {
        name: String::from_utf8_lossy(name).into_owned(),
        team: r[16],
        kind: match r[17] {
            2 => Kind::Start,
            1 => Kind::Waypoint,
            0 if packed == 0 => Kind::Spectator,
            0 => Kind::Other,
            _ => return None,
        },
        cell,
        x: grid.min[0] + (cell[0] as f32 + 0.5) * grid.scale_x,
        y: grid.floor(mps, cell),
        z: grid.min[2] + (cell[1] as f32 + 0.5) * grid.scale_z,
        at,
    })
}

/// The map's points; the spectator's record has no place, so it is not one.
pub fn points(mps: &[u8]) -> Vec<Point> {
    table(mps)
        .map(|t| t.points)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.kind != Kind::Spectator)
        .collect()
}

fn find(mps: &[u8], name: &str) -> Res<Point> {
    points(mps)
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("No point is named {name}."))
}

fn check_name(name: &str, points: &[Point], except: Option<usize>) -> Res<()> {
    if !(2..=15).contains(&name.len())
        || !name.bytes().all(|b| (0x20..0x7F).contains(&b))
        || name.trim() != name
    {
        return Err(
            "A point's name is 2 to 15 plain characters, with spaces only inside it.".into(),
        );
    }
    if points
        .iter()
        .any(|p| Some(p.at) != except && p.name.eq_ignore_ascii_case(name))
    {
        return Err(format!("There is a point named {name} already."));
    }
    Ok(())
}

/// Moves a point to the cell a place is in; its height is the floor's.
pub fn move_to(mps: &[u8], name: &str, x: f32, z: f32) -> Res<Vec<u8>> {
    let grid = grid(mps).ok_or("AIMAPS.MPS has no AI map.")?;
    let at = find(mps, name)?.at + 20;
    // The record has 13 bits for each.
    let [cx, cz] = grid
        .cell(x, z)
        .filter(|c| c.iter().all(|v| *v <= 0x1FFF))
        .ok_or_else(|| {
            format!(
                "({x}, {z}) is outside the AI map ({} to {}, {} to {}).",
                grid.min[0], grid.max[0], grid.min[2], grid.max[2]
            )
        })?;
    let mut out = mps.to_vec();
    let packed = u32(mps, at)? & 0x3F | cx << 6 | cz << 19;
    put_u32(&mut out, at, packed);
    Ok(out)
}

/// Changes a point's name, team or kind.
pub fn update(
    mps: &[u8],
    name: &str,
    new_name: Option<&str>,
    team: Option<u8>,
    kind: Option<Kind>,
) -> Res<Vec<u8>> {
    let at = find(mps, name)?.at;
    let mut out = mps.to_vec();
    if let Some(n) = new_name {
        check_name(n, &points(mps), Some(at))?;
        out[at..at + 16].fill(0);
        put(&mut out, at, n.as_bytes());
    }
    if let Some(t) = team {
        out[at + 16] = t;
    }
    if let Some(k) = kind {
        out[at + 17] = k.byte();
    }
    Ok(out)
}

/// Adds a point at the table's end, a copy of one of its kind; what follows the table moves down.
pub fn add(mps: &[u8], name: &str, kind: Kind, team: Option<u8>, x: f32, z: f32) -> Res<Vec<u8>> {
    let t = table(mps).ok_or("AIMAPS.MPS has no points.")?;
    check_name(name, &t.points, None)?;
    if t.points.len() >= MOST {
        return Err(format!("A map has at most {MOST} points."));
    }
    let like = t
        .points
        .iter()
        .filter(|p| p.kind != Kind::Spectator)
        .find(|p| mps[p.at + 17] == kind.byte())
        .or(t.points.iter().find(|p| p.kind != Kind::Spectator))
        .expect("the table has a start or waypoint");
    let mut record = mps[like.at..like.at + RECORD].to_vec();
    record[..16].fill(0);
    put(&mut record, 0, name.as_bytes());
    record[17] = kind.byte();
    if let Some(t) = team {
        record[16] = t;
    }
    let end = t.at + 8 + t.points.len() * RECORD;
    let mut out = mps.to_vec();
    out.splice(end..end, record);
    put_u32(&mut out, t.at, t.points.len() as u32 + 1);
    move_to(&out, name, x, z)
}

pub fn remove(mps: &[u8], name: &str) -> Res<Vec<u8>> {
    let t = table(mps).ok_or("AIMAPS.MPS has no points.")?;
    let p = find(mps, name)?;
    let real = |p: &Point| matches!(p.kind, Kind::Start | Kind::Waypoint);
    if real(&p) && t.points.iter().filter(|p| real(p)).count() == 1 {
        return Err(format!("{name} is the map's last start or waypoint."));
    }
    let mut out = mps.to_vec();
    out.drain(p.at..p.at + RECORD);
    put_u32(&mut out, t.at, t.points.len() as u32 - 1);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn points_move_change_come_and_go() {
        let mps = fixture::aimaps();
        let names = |m: &[u8]| -> Vec<String> { points(m).into_iter().map(|p| p.name).collect() };
        assert_eq!(names(&mps), ["Alpha1", "Bravo1"]);

        let moved = move_to(&mps, "alpha1", 72., 39.).unwrap();
        assert_eq!(points(&moved)[0].cell, [7, 3]);
        assert!(move_to(&mps, "Alpha1", 1e6, 0.).is_err());

        let named = update(&mps, "Bravo1", Some("Demo Site 1"), Some(2), None).unwrap();
        assert_eq!(
            (names(&named)[1].as_str(), points(&named)[1].team),
            ("Demo Site 1", 2)
        );
        assert!(update(&mps, "Bravo1", Some("Alpha1"), None, None).is_err());

        let more = add(&mps, "Charlie1", Kind::Start, Some(1), 2., 2.).unwrap();
        assert_eq!(names(&more), ["Alpha1", "Bravo1", "Charlie1"]);
        assert_eq!(more.len(), mps.len() + RECORD);
        assert_eq!(remove(&more, "Charlie1").unwrap(), mps);
    }
}
