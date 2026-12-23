//! The map of San Andreas: 48,000 things in the parts the game's files have, each of which can be looked at with what
//! is seen of its neighbours from far away, and the whole cities as they are seen from far away.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, Vec3, inverse, multiply, position_of},
    zipper::{
        edits::Changed,
        geo::{At, Instance, Kind},
        model::Chunk,
        package::{Model, ModelKind},
    },
};

use super::{
    files::words,
    placed::{Placed, Row},
    shelf::Shelf,
};

/// Where the player's home is, which a disc is opened at.
const HOME: [f32; 2] = [2495., 1680.];
/// How far round a part its neighbours and the water are shown.
const MARGIN: f32 = 600.;
const INSIDE: &str = "#interiors";
const FAR: &str = "lod-";
/// What the water is called.
pub const WATER: &str = "@water";
const WATER_COLOR: [u8; 4] = [52, 84, 92, 96];

/// The names people know the folders of the map by.
fn region(name: &str) -> &str {
    match name {
        "LA" => "Los Santos",
        "SF" => "San Fierro",
        "VEGAS" => "Las Venturas",
        "COUNTRY" => "Countryside",
        "INTERIOR" => "Interiors",
        "LEVELDES" => "Level design",
        "GENERIC" => "Generic",
        "" => "Other",
        n => n,
    }
}

/// A file, with where its things are and what they draw.
pub struct Sheet {
    pub placed: Placed,
    models: Vec<Option<usize>>,
    matrices: Vec<Matrix>,
}

impl Sheet {
    pub fn new(shelf: &Shelf, placed: Placed) -> Self {
        let model = |r: &Option<Row>| {
            let r = r.as_ref()?;
            let found = shelf.numbered(r.id, r.is_inside());
            let is = |i: usize| shelf.models[i].name.eq_ignore_ascii_case(&r.name);
            if r.name.is_empty() || found.is_some_and(is) {
                return found;
            }
            // The name counts when it is not that of the number.
            shelf.find(&r.name).or(found)
        };
        let models = placed.rows.iter().map(model).collect();
        let matrix = |r: &Option<Row>| r.as_ref().map_or(IDENTITY, Row::matrix);
        let matrices = placed.rows.iter().map(matrix).collect();
        Self {
            placed,
            models,
            matrices,
        }
    }

    /// Its rows that say something, with where they are.
    fn rows(&self) -> impl Iterator<Item = (usize, &Row)> {
        let all = self.placed.rows.iter().enumerate();
        all.filter_map(|(i, r)| Some((i, r.as_ref()?)))
    }

    /// The last of its name, without its ending.
    fn stem(&self) -> &str {
        let name = self.placed.name.rsplit('/').next().unwrap_or_default();
        name.split('.').next().unwrap_or_default()
    }
}

/// A part of the map that can be looked at.
#[derive(Clone, Debug)]
pub struct Area {
    pub id: String,
    pub about: String,
    count: usize,
    pub low: Vec3,
    pub high: Vec3,
}

impl Area {
    fn new(id: String, about: String) -> Self {
        Self {
            id,
            about,
            count: 0,
            low: [f32::MAX; 3],
            high: [f32::MIN; 3],
        }
    }

    fn add(&mut self, at: Vec3) {
        self.count += 1;
        for k in 0..3 {
            self.low[k] = self.low[k].min(at[k]);
            self.high[k] = self.high[k].max(at[k]);
        }
    }

    fn is_inside(&self) -> bool {
        self.id.ends_with(INSIDE)
    }

    fn is_far(&self) -> bool {
        self.id.starts_with(FAR)
    }

    /// Whether a place is in it or near it. One of everything seen from far has nothing round it.
    fn has(&self, at: Vec3) -> bool {
        let margin = if self.is_far() { 0. } else { MARGIN };
        [0, 2]
            .iter()
            .all(|k| (self.low[*k] - margin..=self.high[*k] + margin).contains(&at[*k]))
    }
}

/// A thing: its file, and its row there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spot {
    sheet: usize,
    row: usize,
    model: usize,
    /// Of the part that is looked at, and not only seen from it.
    own: bool,
}

#[derive(Clone, Default)]
pub struct Map {
    sheets: Vec<Arc<Sheet>>,
    areas: OnceLock<Arc<Vec<Area>>>,
}

impl Map {
    pub fn read(shelf: &Shelf) -> Self {
        let mut out = Self::default();
        if !shelf.is_disc {
            return out;
        }
        let mut zones: HashMap<String, String> = HashMap::new();
        let start = |name: &str, zone: &str, region: &str, is_text: bool, data: Vec<u8>| {
            Placed {
                name: name.to_owned(),
                zone: zone.to_owned(),
                region: region.to_owned(),
                is_text,
                data: data.into(),
                rows: Vec::new(),
            }
            .read()
        };
        for name in shelf.files.keys().filter(|f| f.ends_with(".IPL")) {
            let file = name.rsplit('/').next().unwrap_or_default();
            let zone = file[..file.len() - 4].to_lowercase();
            let inner = name
                .strip_prefix("DATA/MAPS/")
                .and_then(|r| r.split_once('/'));
            let region = inner.map_or("", |r| r.0).to_owned();
            if !zones.contains_key(&zone)
                && let Some(p) = start(name, &zone, &region, true, shelf.loose(name))
            {
                out.sheets.push(Arc::new(Sheet::new(shelf, p)));
                zones.insert(zone, region);
            }
        }
        for a in &shelf.archives {
            for e in &a.entries {
                let lower = e.name.to_lowercase();
                let Some((zone, number)) = lower
                    .strip_suffix(".ipl")
                    .and_then(|n| n.rsplit_once("_stream"))
                else {
                    continue;
                };
                let (Some(region), Ok(_)) = (zones.get(zone), number.parse::<u32>()) else {
                    continue;
                };
                let name = format!("{}/{}", a.name, e.name);
                if let Ok(d) = a.read(e)
                    && let Some(p) = start(&name, zone, region, false, d)
                {
                    out.sheets.push(Arc::new(Sheet::new(shelf, p)));
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.sheets.is_empty()
    }

    pub fn sheet(&self, name: &str) -> Option<usize> {
        let is = |s: &Arc<Sheet>| s.placed.name.eq_ignore_ascii_case(name);
        self.sheets.iter().position(is)
    }

    pub fn data(&self, sheet: usize) -> Arc<[u8]> {
        self.sheets[sheet].placed.data.clone()
    }

    pub fn count(&self) -> usize {
        self.sheets.len()
    }

    /// The same with other bytes in a file.
    pub fn with(&self, shelf: &Shelf, sheet: usize, data: Arc<[u8]>) -> Res<Self> {
        let old = &self.sheets[sheet].placed;
        let placed = Placed {
            data,
            rows: Vec::new(),
            ..old.clone()
        };
        let placed = placed.read();
        let placed =
            placed.ok_or_else(|| format!("That is not a list of things as {}.", old.name))?;
        let mut sheets = self.sheets.clone();
        sheets[sheet] = Arc::new(Sheet::new(shelf, placed));
        Ok(Self {
            sheets,
            // They stay as they were opened, also when the last thing of one is taken away.
            areas: self.areas.clone(),
        })
    }

    /// The rows of each zone's text that stand for others far away.
    fn far(&self) -> HashSet<(&str, usize)> {
        let mut out = HashSet::new();
        for s in &self.sheets {
            let all = s.rows().filter_map(|r| r.1.far);
            out.extend(all.map(|f| (s.placed.zone.as_str(), f)));
        }
        out
    }

    /// For each model that is seen from far, those it stands for.
    pub fn near(&self) -> HashMap<usize, Vec<usize>> {
        let mut texts: HashMap<&str, &Sheet> = HashMap::new();
        for s in self.sheets.iter().filter(|s| s.placed.is_text) {
            texts.insert(&s.placed.zone, s);
        }
        let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
        for s in &self.sheets {
            let Some(text) = texts.get(s.placed.zone.as_str()) else {
                continue;
            };
            for (i, r) in s.rows() {
                let far = r.far.and_then(|f| *text.models.get(f)?);
                if let (Some(far), Some(near)) = (far, s.models[i]) {
                    let all = out.entry(far).or_default();
                    if far != near && !all.contains(&near) {
                        all.push(near);
                    }
                }
            }
        }
        out
    }

    pub fn areas(&self) -> &Arc<Vec<Area>> {
        self.areas.get_or_init(|| {
            let far = self.far();
            let mut zones: BTreeMap<(bool, String), Area> = BTreeMap::new();
            let mut seen: Vec<Area> = Vec::new();
            for name in ["LA", "SF", "VEGAS", "COUNTRY", "all"] {
                let about = match name {
                    "all" => "All of San Andreas, seen from far away".to_owned(),
                    n => format!("{}, seen from far away", region(n)),
                };
                seen.push(Area::new(format!("{FAR}{}", name.to_lowercase()), about));
            }
            for s in &self.sheets {
                let p = &s.placed;
                for (i, r) in s.rows() {
                    let at = position_of(&s.matrices[i]);
                    let inside = r.is_inside();
                    if p.is_text && far.contains(&(p.zone.as_str(), i)) {
                        if !inside && s.models[i].is_some() {
                            let is = |a: &&mut Area| {
                                let own = &a.id[FAR.len()..];
                                own == "all" || own.eq_ignore_ascii_case(&p.region)
                            };
                            seen.iter_mut().filter(is).for_each(|a| a.add(at));
                        }
                        continue;
                    }
                    let key = (inside, format!("{}/{}", p.region, p.zone));
                    let area = zones.entry(key).or_insert_with(|| {
                        let rooms = if inside { ", inside" } else { "" };
                        Area::new(
                            format!("{}{}", p.zone, if inside { INSIDE } else { "" }),
                            format!("{}{rooms}", region(&p.region)),
                        )
                    });
                    area.add(at);
                }
            }
            seen.retain(|a| a.count > 0);
            let mut out: Vec<Area> = zones.into_values().chain(seen).collect();
            for a in &mut out {
                a.about = format!("{}: {} things", a.about, a.count);
            }
            out.into()
        })
    }

    pub fn area(&self, id: &str) -> Option<&Area> {
        self.areas().iter().find(|a| a.id.eq_ignore_ascii_case(id))
    }

    /// The part a disc is opened at: the one with most things near the player's home, or the first.
    pub fn home(&self) -> Option<String> {
        let mut near: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &self.sheets {
            for (i, r) in s.rows() {
                let [x, _, z] = position_of(&s.matrices[i]);
                if !r.is_inside() && (x - HOME[0]).hypot(z - HOME[1]) < 150. {
                    *near.entry(&s.placed.zone).or_default() += 1;
                }
            }
        }
        let most = near.into_iter().max_by_key(|n| n.1).map(|n| n.0.to_owned());
        most.or_else(|| Some(self.areas().first()?.id.clone()))
    }

    /// The things that are seen in a part at an hour.
    pub fn spots(&self, shelf: &Shelf, area: &Area, hour: u32) -> Vec<Spot> {
        let far = self.far();
        let mut out = Vec::new();
        let region = area.id.strip_prefix(FAR);
        let zone = area.id.strip_suffix(INSIDE).unwrap_or(&area.id);
        for (sheet, s) in self.sheets.iter().enumerate() {
            let p = &s.placed;
            for (row, r) in s.rows() {
                let Some(model) = s.models[row].filter(|m| shelf.is_there(*m, hour)) else {
                    continue;
                };
                let is_far = p.is_text && far.contains(&(p.zone.as_str(), row));
                let own = match region {
                    Some(name) => {
                        if !is_far
                            || r.is_inside()
                            || name != "all" && !name.eq_ignore_ascii_case(&p.region)
                        {
                            continue;
                        }
                        false
                    }
                    None => {
                        let mine =
                            p.zone.eq_ignore_ascii_case(zone) && r.is_inside() == area.is_inside();
                        // One thing is drawn near, and the other far away: both at once would fight.
                        let seen = || {
                            is_far
                                && !area.is_inside()
                                && !r.is_inside()
                                && area.has(position_of(&s.matrices[row]))
                        };
                        if if mine { is_far } else { !seen() } {
                            continue;
                        }
                        mine
                    }
                };
                out.push(Spot {
                    sheet,
                    row,
                    model,
                    own,
                });
            }
        }
        out
    }

    pub fn instance(&self, shelf: &Shelf, at: usize, spot: &Spot) -> Instance {
        let s = &self.sheets[spot.sheet];
        let model = shelf.name_of(spot.model);
        let name = format!("{}:{}", s.stem(), spot.row);
        Instance {
            kind: if spot.own {
                Kind::Reference
            } else {
                Kind::Model
            },
            path: format!("/{}/{model}/{name}", s.placed.zone),
            model,
            name,
            matrix: s.matrices[spot.row],
            at: At::Placed(at),
            resolved: true,
            fixed: !spot.own,
        }
    }

    // -- edits

    fn row(&self, spot: &Spot) -> &Row {
        let row = &self.sheets[spot.sheet].placed.rows[spot.row];
        row.as_ref().expect("spots are of rows that say something")
    }

    /// Where the row is that stands for a thing far away.
    fn far_of(&self, spot: &Spot) -> Option<(usize, usize)> {
        let row = self.row(spot).far?;
        let zone = &self.sheets[spot.sheet].placed.zone;
        let is = |s: &Arc<Sheet>| s.placed.is_text && s.placed.zone == *zone;
        let sheet = self.sheets.iter().position(is)?;
        self.sheets[sheet].placed.rows.get(row)?.as_ref()?;
        Some((sheet, row))
    }

    /// Whether another thing is the same one from far away.
    fn shares(&self, spot: &Spot) -> bool {
        let far = self.row(spot).far;
        let zone = &self.sheets[spot.sheet].placed.zone;
        let of_zone = self
            .sheets
            .iter()
            .enumerate()
            .filter(|s| s.1.placed.zone == *zone);
        let mut all = of_zone.flat_map(|(i, s)| s.rows().map(move |r| (i, r.0, r.1.far)));
        all.any(|(sheet, row, f)| f == far && (sheet, row) != (spot.sheet, spot.row))
    }

    /// Moves a thing, and what stands for it far away. What has to be known of that.
    pub fn move_to(&self, spot: &Spot, to: &Matrix, follow: bool) -> Res<(Changed, Vec<String>)> {
        let mut rows: BTreeMap<usize, Vec<Option<Row>>> = BTreeMap::new();
        let mut put = |sheet: usize, row: usize, m: &Matrix| {
            let own = || self.sheets[sheet].placed.rows.clone();
            if let Some(r) = &mut rows.entry(sheet).or_insert_with(own)[row] {
                r.put(m);
            }
        };
        put(spot.sheet, spot.row, to);
        let mut warnings = Vec::new();
        if let Some((sheet, row)) = self.far_of(spot).filter(|_| follow) {
            if self.shares(spot) {
                warnings.push(
                    "What stands for it far away stands for other things too, and stays."
                        .to_owned(),
                );
            } else {
                let was = self.sheets[spot.sheet].matrices[spot.row];
                let back = inverse(&was).ok_or("The thing is flat.")?;
                let by = multiply(&back, &self.sheets[sheet].matrices[row]);
                put(sheet, row, &multiply(to, &by));
            }
        }
        let write = |(sheet, own): (usize, Vec<Option<Row>>)| {
            let p = &self.sheets[sheet].placed;
            Ok((p.name.clone(), p.write(&own, &[], &[])?))
        };
        let changed = rows.into_iter().map(write).collect::<Res<_>>()?;
        Ok((changed, warnings))
    }

    /// Takes a thing away, and what stands for it alone far away. Things name those by their rows, so the others of the
    /// zone change with them.
    pub fn delete(&self, spot: &Spot) -> Res<Changed> {
        let zone = &self.sheets[spot.sheet].placed.zone;
        let mut gone = vec![(spot.sheet, spot.row)];
        gone.extend(self.far_of(spot).filter(|_| !self.shares(spot)));
        let of = |sheet: usize| -> Vec<usize> {
            gone.iter().filter(|g| g.0 == sheet).map(|g| g.1).collect()
        };
        let of_zone = || {
            self.sheets
                .iter()
                .enumerate()
                .filter(|s| s.1.placed.zone == *zone)
        };
        let text: Vec<usize> = of_zone()
            .filter(|s| s.1.placed.is_text)
            .flat_map(|s| of(s.0))
            .collect();
        let mut out = Changed::new();
        for (i, s) in of_zone() {
            let mut rows = s.placed.rows.clone();
            for r in rows.iter_mut().flatten() {
                r.far = r.far.filter(|f| !text.contains(f));
                r.far = r.far.map(|f| f - text.iter().filter(|t| **t < f).count());
            }
            let gone = of(i);
            if !gone.is_empty() || rows != s.placed.rows {
                out.push((s.placed.name.clone(), s.placed.write(&rows, &gone, &[])?));
            }
        }
        Ok(out)
    }

    /// Puts another thing beside those of a file. Its name is answered too.
    fn add(&self, sheet: usize, row: &Row) -> Res<(Changed, String)> {
        let s = &self.sheets[sheet];
        let p = &s.placed;
        let data = p.write(&p.rows, &[], std::slice::from_ref(row))?;
        let name = format!("{}:{}", s.stem(), p.rows.len());
        Ok((vec![(p.name.clone(), data)], name))
    }

    pub fn copy(&self, shelf: &Shelf, spot: &Spot, to: &Matrix) -> Res<(Changed, String)> {
        let row = self.row(spot);
        let row = row.another(row.id, &shelf.models[spot.model].name, to);
        self.add(spot.sheet, &row)
    }

    /// Puts a model into the part of the map: into the file of the thing that is nearest.
    pub fn place(
        &self,
        shelf: &Shelf,
        area: &Area,
        model: usize,
        to: &Matrix,
    ) -> Res<(Changed, String)> {
        let m = &shelf.models[model];
        if area.is_far() {
            return Err(
                "Choose a part of the map and not a view from far away to add things.".into(),
            );
        }
        let of_world = ["GTA3.IMG", "GTA_INT.IMG"].contains(&m.archive.as_str());
        let id = shelf.ids[model].filter(|_| of_world && m.kind == ModelKind::Prop);
        let id = id.filter(|_| !shelf.is_car(m));
        let id = id.ok_or_else(|| {
            format!(
                "{} is not a thing of the world: the game's lists have no such object.",
                m.name
            )
        })?;
        let inside = area.is_inside();
        if shelf.numbered(id, inside) != Some(model) {
            return Err(format!(
                "The game would show another model of the number {id} there."
            ));
        }
        let zone = area.id.strip_suffix(INSIDE).unwrap_or(&area.id);
        let at = position_of(to);
        let far = self.far();
        let mut best: Option<(bool, f32, usize, &Row)> = None;
        for (sheet, s) in self.sheets.iter().enumerate() {
            if !s.placed.zone.eq_ignore_ascii_case(zone) {
                continue;
            }
            for (i, r) in s.rows().filter(|r| r.1.is_inside() == inside) {
                let p = position_of(&s.matrices[i]);
                let away = (0..3).map(|k| (p[k] - at[k]).powi(2)).sum::<f32>();
                let is_far = s.placed.is_text && far.contains(&(s.placed.zone.as_str(), i));
                if best.is_none_or(|b| (is_far, away) < (b.0, b.1)) {
                    best = Some((is_far, away, sheet, r));
                }
            }
        }
        let best = best.ok_or("There is nothing left there to put another thing beside.")?;
        let mut row = best.3.another(id, &m.name, to);
        row.keep_room();
        self.add(best.2, &row)
    }
}

/// The water of a part of the map, as a model of its own; none where there is none.
pub fn water(shelf: &Shelf, area: &Area, index: usize) -> Option<(Model, Vec<Chunk>)> {
    if area.is_inside() {
        return None;
    }
    let margin = if area.is_far() { 0. } else { MARGIN };
    let (low, high) = (area.low.map(|v| v - margin), area.high.map(|v| v + margin));
    let mut c = Chunk {
        visual: "water".into(),
        matrix: IDENTITY,
        blend: Some(true),
        ..Chunk::default()
    };
    let has = shelf
        .dictionary("MODELS", "particle")
        .is_some_and(|d| d.has("waterclear256"));
    c.texture = has.then(|| "MODELS|particle/waterclear256".to_owned());
    for w in words(&shelf.loose("DATA/WATER.DAT")) {
        let corners = match w.len() {
            29 => 4,
            22 => 3,
            _ => continue,
        };
        let real = |k: usize| w[k].parse::<f32>().ok().filter(|v| v.is_finite());
        let of = |i: usize| Some([real(i * 7)?, real(i * 7 + 2)?, -real(i * 7 + 1)?]);
        let Some(mut rim) = (0..corners).map(of).collect::<Option<Vec<Vec3>>>() else {
            continue;
        };
        if corners == 4 {
            // They are two rows of two.
            rim.swap(2, 3);
        }
        for (axis, limit, above) in [
            (0, low[0], true),
            (0, high[0], false),
            (2, low[2], true),
            (2, high[2], false),
        ] {
            rim = cut(&rim, axis, limit, above);
        }
        let Ok(first) = u16::try_from(c.positions.len()) else {
            break;
        };
        if rim.len() < 3 || first as usize + rim.len() > u16::MAX as usize {
            continue;
        }
        let turned = |(i, p): (usize, &Vec3)| {
            let q = rim[(i + 1) % rim.len()];
            p[2] * q[0] - q[2] * p[0]
        };
        let up = rim.iter().enumerate().map(turned).sum::<f32>() >= 0.;
        for i in 1..rim.len() as u16 - 1 {
            let (a, b) = if up { (i, i + 1) } else { (i + 1, i) };
            c.triangles.push([first, first + a, first + b]);
        }
        for p in rim {
            c.positions.push(p);
            c.normals.push([0., 1., 0.]);
            c.uvs.push([p[0] / 32., -p[2] / 32.]);
        }
    }
    if c.triangles.is_empty() {
        return None;
    }
    c.colors = Some(vec![WATER_COLOR; c.positions.len()]);
    let model = Model {
        archive: "WATER.DAT".into(),
        index,
        namespace: String::new(),
        name: WATER.into(),
        size: 0,
        visuals: 1,
        kind: ModelKind::World,
    };
    Some((model, vec![c]))
}

/// What of a flat shape is on one side of a limit.
fn cut(rim: &[Vec3], axis: usize, limit: f32, above: bool) -> Vec<Vec3> {
    let mut out = Vec::new();
    for (i, a) in rim.iter().enumerate() {
        let b = rim[(i + 1) % rim.len()];
        let (da, db) = (a[axis] - limit, b[axis] - limit);
        let is_in = |d: f32| if above { d >= 0. } else { d <= 0. };
        if is_in(da) {
            out.push(*a);
        }
        if is_in(da) != is_in(db) {
            let t = da / (da - db);
            out.push(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t));
        }
    }
    out
}

/// The water where it is: it has its place in its model.
pub fn water_instance(at: usize) -> Instance {
    Instance {
        kind: Kind::Model,
        model: WATER.into(),
        name: "water".into(),
        path: "/water".into(),
        matrix: IDENTITY,
        at: At::Placed(at),
        resolved: true,
        fixed: true,
    }
}
