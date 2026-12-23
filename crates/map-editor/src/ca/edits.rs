//! What a mission of Combined Assault or a Fireteam Bravo has, as the pages show it, and the edits on it. The game
//! holds offsets into its files, so an edit only changes what is there: nothing is added or taken away.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{put, put_f32, put_u32},
    guest::{Guest, instance_of, unknown},
    ops::{numbers, placement, text},
    zipper::{
        edits::Changed,
        package::{Model, ModelKind},
        points::{Kind, Point},
    },
};

use super::{
    missions::{self, Grid, Mission, packed},
    names,
    package::{Ca, Game, Resource},
    tables::{self, Actor, Start},
};

const CAN: &str = "moveInstance, movePoint, setPoint and mapTable";
const LAYOUT: &str = "The AI map and what is seen from where still are for the old layout.";

/// The point a vehicle's own place is shown as.
fn own_place(a: &Actor, i: usize) -> String {
    match i {
        0 => a.name.clone(),
        _ => format!("{}~{i}", a.name),
    }
}

fn kind_of(p: &missions::Point) -> Kind {
    let name = p.name.to_lowercase();
    let squad = ["able", "bravo"].iter().any(|t| {
        let rest = name.strip_prefix(t).unwrap_or_default();
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    });
    match () {
        _ if p.marker => Kind::Other,
        _ if name == "spectator" => Kind::Spectator,
        _ if name.starts_with("s_") || name.ends_with("_start") || squad => Kind::Start,
        _ if name.starts_with("n_") => Kind::Waypoint,
        _ => Kind::Other,
    }
}

/// Puts a name in its field; what is after its end stays.
fn put_name(d: &mut [u8], at: usize, name: &str) {
    put(d, at, name.as_bytes());
    d[at + name.len()] = 0;
}

fn record(m: &Model) -> String {
    format!("{}:{}", m.archive, m.name)
}

impl Ca {
    fn resource(&self, tag: &str) -> Res<&Resource> {
        let found = self.of_mission(tag).map(|r| &**r);
        found.ok_or_else(|| format!("The mission has no {tag} resource, which this edit is of."))
    }

    /// The mission's places and the grids they are on.
    fn places_of(&self) -> Option<(Mission, HashMap<usize, Grid>, &Resource)> {
        let r = self.of_mission("AIMm")?;
        let m = missions::parse(&r.data).ok()?;
        let maps = self.resources.iter().filter(|r| r.tag == "AIMi");
        let grids = m.grids(maps.map(|r| &*r.data));
        Some((m, grids, r))
    }

    fn actors(&self) -> Vec<Actor> {
        let r = self.of_mission("MSNv");
        r.and_then(|r| tables::actors(&r.data, self.game).ok())
            .unwrap_or_default()
    }

    pub(super) fn mission_points(&self) -> Vec<Point> {
        let Some((m, grids, r)) = self.places_of() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, zone) in m.zones.iter().enumerate() {
            for p in &zone.points {
                let [x, z] = m.place(i, p.cell, &grids);
                out.push(Point::at(&p.name, 0, kind_of(p), p.cell, [x, p.y, z]));
            }
        }
        // The teams' own starts have no names, and are only known for certain in demolition maps.
        let info = self.mission_info();
        if info.is_some_and(|m| m.kind == "MP" && m.mode == "DEM") && !self.is_psp() {
            let tent = |name: &str| {
                let mut all = out.iter().filter(|p| p.name.eq_ignore_ascii_case(name));
                all.next()
                    .filter(|_| all.next().is_none())
                    .map(|p| (p.x, p.z, p.y))
            };
            if let (Some(seals), Some(others)) = (tent("seal_tent"), tent("terrorist_tent")) {
                let far = |[x, z]: [f32; 2], t: (f32, f32, Option<f32>)| (x - t.0).hypot(z - t.1);
                let teams = m.teams(&r.data, &grids, |at| far(at, seals) < far(at, others));
                for (name, team, cell, [x, z]) in teams {
                    let y = if team == 1 { seals.2 } else { others.2 }.unwrap_or(0.);
                    out.push(Point::at(&name, team, Kind::Start, cell, [x, y, z]));
                }
            }
        }
        for a in self.actors() {
            let places = a.starts.iter().filter_map(|s| match &s.0 {
                Start::Place(p) => Some(*p),
                Start::Point(_) => None,
            });
            for (i, p) in places.enumerate() {
                out.push(Point::at(&own_place(&a, i), 0, Kind::Other, [0; 2], p));
            }
        }
        out
    }

    pub(super) fn mission_tables(&self) -> Value {
        let Some(info) = self.mission_info() else {
            return json!({ "hasReader": false });
        };
        let global = self.game == Game::First;
        let people = if global {
            self.of_global("CHAR")
        } else {
            self.of_mission("CHAR")
        };
        let people = people
            .and_then(|r| tables::people(&r.data, self.game).ok())
            .unwrap_or_default();
        // How the headers of the PSP's missions are laid out is not known.
        let header = self.of_mission("MISN").filter(|_| !self.is_psp());
        let header = header.and_then(|r| tables::header(&r.data).ok());
        let slots = header.as_ref().map(|h| h.weapons.clone());
        let slots = slots.unwrap_or_default();
        let wanted: HashSet<u32> = people
            .iter()
            .flat_map(|p| &p.weapons)
            .chain(&slots)
            .copied()
            .collect();
        let models = self.weapon_models();
        let weapons = self
            .of_global("WEAP")
            .map(|r| tables::weapons(&r.data, &wanted, self.game, &models))
            .unwrap_or_default();
        let model_of = |hash: u32| {
            let w = weapons.get(&hash)?;
            self.by_hash(w.model?, ModelKind::Weapon)
        };
        let named = |hash: u32| -> String {
            let Some(w) = weapons.get(&hash) else {
                return format!("w{hash:08x}");
            };
            let model = || Some(&model_of(hash)?.name).filter(|n| !tables::is_unnamed(n));
            w.display
                .clone()
                .or_else(|| model().cloned())
                .or_else(|| Some(format!("{}…", tables::said(w.key.as_ref()?))))
                .unwrap_or_else(|| format!("w{hash:08x}"))
        };
        let mut texts = serde_json::Map::new();
        let mut say = |key: Option<&str>| -> Value {
            if let Some(k) = key.filter(|k| k.ends_with("_MSG")) {
                texts.insert(k.to_owned(), tables::said(k).into());
            }
            key.into()
        };
        let actors: Vec<Value> = self
            .actors()
            .iter()
            .map(|a| {
                let person = people.iter().find(|p| p.hash == a.kind);
                let model = match person {
                    Some(p) if p.model != 0 => self.by_hash(p.model, ModelKind::Character),
                    _ if matches!(a.group, 2 | 3) => self.vehicle(a.kind),
                    _ => None,
                };
                let carried = person.map(|p| p.weapons.as_slice()).unwrap_or_default();
                let gun = |h: &&u32| {
                    weapons
                        .get(h)
                        .is_some_and(|w| w.is_gun && w.display.is_some())
                };
                let held = carried.iter().filter(gun).find_map(|h| model_of(*h));
                let mut own = 0;
                let starts: Vec<Value> = a
                    .starts
                    .iter()
                    .map(|(start, heading, _)| {
                        let point = match start {
                            Start::Point(name) => name.clone(),
                            Start::Place(_) => {
                                own += 1;
                                own_place(a, own - 1)
                            }
                        };
                        json!({ "point": point, "value": heading })
                    })
                    .collect();
                let title = person.and_then(|p| p.display.as_deref());
                json!({
                    "row": a.row, "path": [a.row], "name": a.name,
                    "display": say(a.display.as_deref()),
                    "character": {
                        "character": format!("{} {:08x}", title.unwrap_or(a.group_name()), a.kind),
                        "model": model.map(record),
                        "weapon": held.map(record),
                        "weapons": carried.iter().map(|h| json!({
                            "name": named(*h), "model": model_of(*h).map(record),
                        })).collect::<Vec<_>>(),
                    },
                    "starts": starts,
                    "teams": null,
                    "flags": [{ "name": a.group_name(), "values": [] }],
                    "ai": null,
                })
            })
            .collect();
        let values = self.of_mission("VALV").map(|r| tables::valves(&r.data));
        let values: HashMap<u32, u16> = values.unwrap_or_default().into_iter().collect();
        let hashes = header.iter().flat_map(|h| &h.valves);
        let valves: Vec<Value> = hashes
            .enumerate()
            .map(|(i, h)| json!({ "id": i, "name": names::valve(*h), "value": values.get(h) }))
            .collect();
        let objectives: Vec<Value> = self
            .places_of()
            .map(|(m, grids, r)| m.objectives(&r.data, &grids))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, (name, secondary, at))| {
                json!({
                    "row": i, "path": null, "name": name, "descriptions": [], "location": at,
                    "secondary": secondary, "subObjective": false,
                })
            })
            .collect();
        let mission = header.as_ref().map(|h| {
            let mut keys = h.texts.iter().filter(|t| t.ends_with("_MSG"));
            let picture = h.texts.iter().find(|t| t.to_lowercase().ends_with(".raw"));
            let mut known: Vec<u32> = wanted.iter().copied().filter(|h| *h != 0).collect();
            known.sort_by_key(|h| named(*h));
            json!({
                "description": say(keys.next().map(String::as_str)),
                "briefing": say(keys.next().map(String::as_str)),
                "mapImage": picture,
                "valves": valves,
                "weaponSlots": slots.iter().enumerate().map(|(i, h)| json!({
                    "index": i, "hash": h, "name": named(*h),
                })).collect::<Vec<_>>(),
                "weaponChoices": known.iter().map(|h| json!({
                    "hash": h, "name": named(*h),
                })).collect::<Vec<_>>(),
            })
        });
        json!({
            "hasReader": true,
            "mission": mission,
            "missionId": info.id,
            "missionKind": info.kind,
            "missionMode": info.mode,
            "objectives": objectives,
            "actors": actors,
            "valves": valves,
            "cams": [],
            "texts": texts,
        })
    }

    pub(super) fn make(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let place = self.mission.as_deref().unwrap_or_default();
        match text(op, "op")? {
            "moveInstance" => {
                let all = self.instances()?;
                let (i, x) = instance_of(&all, op)?;
                let changed = self.move_instance(i, |now| placement(op, now, false))?;
                Ok((
                    format!("Move {}", x.name),
                    vec![changed],
                    json!({ "warnings": [LAYOUT] }),
                ))
            }
            "movePoint" | "setPoint" => {
                if !op["team"].is_null() || !op["kind"].is_null() {
                    return Err("The points of these games have a name and a position only.".into());
                }
                let name = text(op, "name")?;
                let new = op["newName"].as_str().filter(|n| *n != name);
                let (changed, warnings) = self.set_point(name, new, numbers(op, "position")?)?;
                let what = if new.is_some() { "rename" } else { "move" };
                Ok((
                    format!("{place}: {what} {name}"),
                    changed,
                    json!({ "warnings": warnings }),
                ))
            }
            "mapTable" => {
                let changed = self.set_table(op)?;
                let table = text(op, "table")?;
                Ok((format!("{place}: edit {table}"), vec![changed], json!({})))
            }
            _ => Err(unknown(self.game(), op, CAN)),
        }
    }

    fn set_point(
        &self,
        name: &str,
        new: Option<&str>,
        to: Option<[f32; 3]>,
    ) -> Res<(Changed, Vec<String>)> {
        if new.is_none() && to.is_none() {
            return Err("Nothing to change: give \"newName\" or \"position\".".into());
        }
        let (m, grids, r) = self.places_of().ok_or("The mission has no points.")?;
        let all: Vec<_> = m
            .zones
            .iter()
            .enumerate()
            .flat_map(|(i, z)| z.points.iter().map(move |p| (i, p)))
            .collect();
        let named: Vec<_> = all
            .iter()
            .filter(|(_, p)| p.name.eq_ignore_ascii_case(name))
            .collect();
        let (zone, point) = match named[..] {
            [one] => *one,
            [] if self.mission_points().iter().any(|p| p.name == name) => {
                return Err(format!(
                    "{name} is a place without a name in the game's files, and can only be looked at."
                ));
            }
            [] => return Err(format!("There is no point {name} in this mission.")),
            _ => return Err(format!("More than one point is named {name}.")),
        };
        let mut d = r.data.to_vec();
        let mut warnings = Vec::new();
        let mut out = Vec::new();
        if let Some([x, y, z]) = to {
            if zone != point.zone {
                return Err(format!(
                    "{name} says it is in another zone than it is listed in."
                ));
            }
            let own = grids.get(&zone).ok_or(
                "The AI map of the point's island is not in this package. Open the location's archive.",
            )?;
            let Some(cell) = own.cell_of(x, z) else {
                return Err(if grids.values().any(|g| g.cell_of(x, z).is_some()) {
                    format!("{name} stays in its zone: the game's lists of points cannot grow.")
                } else {
                    "The position is outside the mission's AI maps.".into()
                });
            };
            let (old, new) = (packed(zone, point.cell), packed(zone, cell));
            let kind = self.mission_info().map(|m| m.kind.as_str());
            if old != new && matches!(kind, Some("SP" | "IA")) {
                // The squad starts in cells of its own, which go with the point when it is plain that they are its.
                let slots = m.slots(&d);
                let here: Vec<_> = slots.iter().filter(|s| s.1 == old).collect();
                let mut order: Vec<u32> = slots.iter().map(|s| s.2 >> 24).collect();
                order.sort();
                let squad = order == [0, 1, 2, 3] && slots.iter().all(|s| s.2 & 0xFF_FFF8 == 0);
                let same = |p: &&missions::Point| p.at != point.at && p.cell == point.cell;
                match here[..] {
                    [] => {}
                    [slot] if squad && !m.zones[zone].points.iter().any(|p| same(&p)) => {
                        put_u32(&mut d, slot.0, new);
                    }
                    _ => warnings.push(format!(
                        "One of the squad starts where {name} was, and still does: it is not clear that it is for this point."
                    )),
                }
            }
            put_u32(&mut d, point.at, new);
            put_f32(&mut d, point.at + 4, y);
        }
        if let Some(new) = new {
            let fits = (2..=15).contains(&new.len())
                && new.bytes().all(|b| (0x20..0x7F).contains(&b))
                && new.trim() == new;
            if !fits {
                return Err("A point's name is 2 to 15 plain characters.".into());
            }
            let taken = |(_, p): &(usize, &missions::Point)| {
                p.at != point.at && p.name.eq_ignore_ascii_case(new)
            };
            if all.iter().any(taken) {
                return Err(format!("There already is a point {new}."));
            }
            put_name(&mut d, point.at + 8, new);
            if let Some(actors) = self.of_mission("MSNv") {
                let mut d = actors.data.to_vec();
                let mut any = false;
                for (start, _, at) in self.actors().iter().flat_map(|a| &a.starts) {
                    if matches!(start, Start::Point(p) if p.eq_ignore_ascii_case(name)) {
                        put_name(&mut d, *at, new);
                        any = true;
                    }
                }
                if any {
                    out.push((actors.id.clone(), d));
                }
            }
            warnings.push(
                "The actors that start there follow. The mission's compiled actions may still ask for the old name."
                    .to_owned(),
            );
        }
        out.insert(0, (r.id.clone(), d));
        Ok((out, warnings))
    }

    fn set_table(&self, op: &Value) -> Res<(String, Vec<u8>)> {
        let table = text(op, "table")?.to_lowercase();
        let empty = Vec::new();
        let path = op["path"].as_array().unwrap_or(&empty);
        let values = op["values"].as_array().unwrap_or(&empty);
        let word = |i: usize| {
            let v = path.get(i).and_then(Value::as_str);
            v.unwrap_or_default().to_lowercase()
        };
        let number = |v: Option<&Value>, count: usize, what: &str| -> Res<usize> {
            let n = v.and_then(Value::as_u64).map(|n| n as usize);
            n.filter(|n| *n < count)
                .ok_or_else(|| format!("{what} is a number from 0 to {}.", count.max(1) - 1))
        };
        let of = |p: usize| (table.as_str(), path.len(), p);
        match of(values.len()) {
            ("vehicles.rdr", 3, 2) if word(1) == "starts" => {
                let r = self.resource("MSNv")?;
                let actors = tables::actors(&r.data, self.game)?;
                let actor = &actors[number(path.first(), actors.len(), "The actor's row")?];
                let slot = number(path.get(2), actor.starts.len(), "The start")?;
                let (Start::Point(_), _, at) = &actor.starts[slot] else {
                    return Err("This start is a place of its own, which has no point.".into());
                };
                let name = values[0].as_str().ok_or("A start is [point, heading].")?;
                let (m, ..) = self.places_of().ok_or("The mission has no points.")?;
                let mut points = m.zones.iter().flat_map(|z| &z.points);
                let point = points
                    .find(|p| p.name.eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("There is no point {name} in this mission."))?;
                let heading = number(values.get(1), 8, "The heading")?;
                let mut d = r.data.to_vec();
                put_name(&mut d, *at, &point.name);
                put_u32(&mut d, at + 28, heading as u32);
                Ok((r.id.clone(), d))
            }
            _ if self.is_psp() => Err(
                "Of the tables of a Fireteam Bravo only the actors' starts can be edited: table vehicles.rdr, path [row, \"starts\", index], values [point, heading]."
                    .into(),
            ),
            ("mission.rdr", 3, 1) if word(0) == "valves" && word(2) == "value" => {
                let valves = tables::header(&self.resource("MISN")?.data)?.valves;
                let hash = valves[number(path.get(1), valves.len(), "The valve")?];
                let value = number(values.first(), 0x10000, "A valve's value")?;
                let r = self.resource("VALV")?;
                let all = tables::valves(&r.data);
                let mut rows = all.iter().enumerate().filter(|(_, v)| v.0 == hash);
                let (Some((row, _)), None) = (rows.next(), rows.next()) else {
                    let name = names::valve(hash);
                    return Err(format!("{name} does not have one value at the start."));
                };
                let mut d = r.data.to_vec();
                put(&mut d, row * 8 + 4, &(value as u16).to_le_bytes());
                Ok((r.id.clone(), d))
            }
            ("mission.rdr", 2, 1) if word(0) == "weapons" => {
                let r = self.resource("MISN")?;
                let h = tables::header(&r.data)?;
                let slot = number(path.get(1), h.weapons.len(), "The weapon's slot")?;
                let hash = values[0].as_u64().and_then(|v| u32::try_from(v).ok());
                let hash = hash
                    .filter(|h| *h != 0 && self.is_weapon(*h))
                    .ok_or("No weapon known here has this hash. weaponChoices of assets_map_tables lists those that do.")?;
                let mut d = r.data.to_vec();
                put_u32(&mut d, h.weapons_at + slot * 4, hash);
                Ok((r.id.clone(), d))
            }
            _ => Err(
                "Of these games' tables these can be edited: vehicles.rdr [row, \"starts\", index] to [point, heading], mission.rdr [\"Valves\", index, \"VALUE\"] to [number] and mission.rdr [\"Weapons\", slot] to [hash]."
                    .into(),
            ),
        }
    }

    fn is_weapon(&self, hash: u32) -> bool {
        let lists = |r: &&std::sync::Arc<Resource>| match r.tag.as_str() {
            "MISN" => tables::header(&r.data).is_ok_and(|h| h.weapons.contains(&hash)),
            "CHAR" => tables::people(&r.data, self.game)
                .is_ok_and(|p| p.iter().any(|p| p.weapons.contains(&hash))),
            _ => false,
        };
        let shared = || {
            let r = self.of_global("WEAP")?;
            let all = tables::weapons(
                &r.data,
                &HashSet::from([hash]),
                self.game,
                &self.weapon_models(),
            );
            Some(!all.is_empty())
        };
        self.resources.iter().any(|r| lists(&r)) || shared().unwrap_or(false)
    }
}
