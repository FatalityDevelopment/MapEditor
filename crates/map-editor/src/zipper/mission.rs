//! A map's mission: the tables of its reader (`READERM.ZAR`), its texts, and what of the shared tables beside the map
//! it needs. The tables say what can be acted on, the objectives, who is there and with what, the light and the fog.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

use serde_json::{Map, Value as Json, json};

use crate::{
    Res,
    bytes::{f32, latin1},
    matrix::{Vec3, apply},
    store,
};

use super::{
    edits::Changed,
    geo::{self, Scene},
    package::{Package, Role},
    rdr::{self, AnimSets, Characters, Rdr, Step, Value, Weapon},
    texture::parse_header,
    zed::{Tree, Zed, splice},
};

pub const READER: &str = "READERM.ZAR";
const ACTIONS: &str = "actions.rdr";
/// The files of the turrets every map shares. The game lets anybody man one without a row for it.
const TURRETS: [&str; 6] = ["turr", "trmg", "tlrm", "tlmg", "tllm", "t30m"];

/// A kind of character and the model that draws it, by name: no file of a map says it.
const KINDS: &str = include_str!("../../data/chartypes.tsv");

/// Carried, but not in the hands.
const NOT_HELD: [&str; 15] = [
    "grenade",
    "hegrenade",
    "a_smoke_grenade",
    "flashbang",
    "claymore",
    "pmn_mine",
    "c4",
    "detonator",
    "bleu_chem",
    "laser_designator",
    "placeholder",
    "artillery_shell",
    "rpgrenade",
    "footbomb",
    "null",
];

/// Weapons the characters name that the weapons' table does not have, with their models.
const ALIASES: [(&str, &str); 7] = [
    ("SR-25", "stoner_sr25"),
    ("SA-80 A2", "iw80a2"),
    ("SR-1 Gyurza", "SP10_gyuraz"),
    ("M16A2", "m16a2"),
    ("Dragunov", "Dragunov"),
    ("RED SMOKE GRENADE", "a_smoke_grenade"),
    ("Satchel", "c4"),
];

/// The bytes of a table of the map's reader.
fn table<'a>(p: &'a Package, name: &str) -> Option<&'a [u8]> {
    let z = p.file(READER).ok()?.zed().ok()?;
    Some(&z.nodes[z.find(name)?].data)
}

fn parsed(p: &Package, name: &str) -> Res<Option<Rdr>> {
    table(p, name)
        .map(|d| Rdr::parse(d).map_err(|e| format!("{name}: {e}")))
        .transpose()
}

fn set_table(p: &Package, name: &str, r: &Rdr) -> Res<Changed> {
    let f = p.file(READER)?;
    let z = f.zed()?;
    let data = match z.find(name) {
        Some(at) => splice(&f.data, at, &r.to_bytes())?,
        None => {
            let mut z = z.clone();
            z.add(&Tree {
                name: name.into(),
                data: r.to_bytes(),
                children: Vec::new(),
            });
            z.to_bytes()
        }
    };
    Ok(vec![(f.name.clone(), data)])
}

// -- shared tables

/// A file the maps share, looked for in the map's folder and the two above it.
pub fn beside(p: &Package, name: &str) -> Option<PathBuf> {
    let from = if p.is_zdb {
        p.source.parent()?
    } else {
        &p.source
    };
    from.ancestors()
        .take(3)
        .map(|d| d.join(name))
        .find(|f| store::is_file(f))
}

/// A shared file: the package's, or the one beside it.
pub fn shared_file(p: &Package, name: &str) -> Option<Zed> {
    if let Some(z) = p.file(name).ok().and_then(|f| f.zed().ok()) {
        return Some(z.clone());
    }
    Zed::parse(&store::read(&beside(p, name)?).ok()?).ok()
}

/// A record of a shared file: the map's own, the package's, or the one beside it.
fn shared(p: &Package, file: &str, record: &str) -> Option<(Vec<u8>, String)> {
    if let Some(own) = table(p, record) {
        return Some((own.to_vec(), READER.into()));
    }
    let of = |z: &Zed| {
        let at = z.find(record).or_else(|| {
            (record == "*.rdr").then(|| {
                z.nodes
                    .iter()
                    .position(|n| n.name.to_lowercase().ends_with(".rdr"))
            })?
        })?;
        Some(z.nodes[at].data.clone())
    };
    if let Some(d) = p.file(file).ok().and_then(|f| f.zed().ok()).and_then(of) {
        return Some((d, file.into()));
    }
    let path = beside(p, file)?;
    let z = Zed::parse(&store::read(&path).ok()?).ok()?;
    Some((of(&z)?, path.display().to_string()))
}

/// The tables the maps share, as far as they are there.
#[derive(Default)]
pub struct Shared {
    pub characters: Option<Characters>,
    pub animations: Option<AnimSets>,
    pub motions: Vec<rdr::Motion>,
    pub weapons: Vec<Weapon>,
    /// Where the characters are from.
    pub source: Option<String>,
}

impl Shared {
    pub fn of(p: &Package) -> Self {
        if let Some(g) = &p.guest {
            let all = g.weapons().into_iter();
            let weapons = all.map(|(name, model)| Weapon {
                name,
                model,
                ..Weapon::default()
            });
            return Self {
                weapons: weapons.collect(),
                ..Self::default()
            };
        }
        let read = |record| shared(p, "READERC.ZAR", record);
        let characters = read("character.rdr");
        Self {
            source: characters.as_ref().map(|(_, s)| s.clone()),
            characters: characters.and_then(|(d, _)| Characters::parse(&d).ok()),
            animations: read("animset.rdr").and_then(|(d, _)| AnimSets::parse(&d).ok()),
            motions: read("motion.rdr")
                .and_then(|(d, _)| rdr::motions(&d).ok())
                .unwrap_or_default(),
            weapons: shared(p, "ZWEAPON.ZAR", "*.rdr")
                .and_then(|(d, _)| rdr::weapons(&d).ok())
                .unwrap_or_default(),
        }
    }

    pub fn weapon(&self, name: &str) -> Option<&Weapon> {
        self.weapons
            .iter()
            .find(|w| w.name.eq_ignore_ascii_case(name))
    }
}

/// The name of the package's own record of a model, as `FILE.ZED:name`.
fn model_record(p: &Package, name: &str) -> Option<String> {
    p.models()
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .map(|m| format!("{}:{}", m.archive, m.name))
}

/// The model that draws a kind of character.
pub fn character_model(p: &Package, shared: &Shared, kind: &str) -> Option<String> {
    let listed = |kind: &str| {
        KINDS
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('\t'))
            .find(|(k, m)| k.trim().eq_ignore_ascii_case(kind) && !m.trim().is_empty())
            .and_then(|(_, m)| m.split('\t').next())
            .map(|m| m.trim().to_owned())
    };
    let find = |kind: &str| {
        listed(kind)
            .into_iter()
            .chain([kind.to_owned()])
            .find_map(|n| model_record(p, &format!("MESH_{n}")).or_else(|| model_record(p, &n)))
    };
    find(kind).or_else(|| find(&shared.characters.as_ref()?.get(kind)?.model?))
}

/// The model of a weapon a character carries, and whether it is held in the hands.
pub fn weapon_model(p: &Package, shared: &Shared, name: &str) -> Option<(String, bool)> {
    let model = match shared.weapon(name) {
        Some(w) => w.model.clone(),
        None => ALIASES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, m)| (*m).to_owned())?,
    };
    let held = !NOT_HELD.contains(&model.to_lowercase().as_str());
    model_record(p, &model).map(|m| (m, held))
}

fn vector(v: Option<Vec<f32>>) -> Json {
    v.map_or(Json::Null, |v| json!(v))
}

fn character(p: &Package, shared: &Shared, kind: &str) -> Json {
    let known = shared.characters.as_ref().and_then(|c| c.get(kind));
    let mut out = json!({ "character": kind, "model": character_model(p, shared, kind) });
    let Some(c) = known else { return out };
    let carried = c.weapons.unwrap_or_default();
    let weapons: Vec<_> = carried
        .iter()
        .map(|w| (w, weapon_model(p, shared, &w.name)))
        .collect();
    let held = weapons
        .iter()
        .find_map(|(_, m)| m.as_ref().filter(|(_, held)| *held).map(|(m, _)| m));
    // Gear named after a weapon is that weapon on the body, worn only by those who carry it.
    let gear: Vec<Json> = c
        .gear
        .iter()
        .flatten()
        .filter_map(|n| shared.characters.as_ref()?.gear(n))
        .filter(|g| !g.is_eye())
        .filter(|g| {
            shared.weapon(&g.name).is_none()
                || carried.iter().any(|w| w.name.eq_ignore_ascii_case(&g.name))
        })
        .filter_map(|g| {
            let model = model_record(p, &g.model)?;
            Some(json!({
                "name": g.name, "model": model, "bone": g.bone,
                "position": g.position, "rotation": g.rotation,
            }))
        })
        .collect();
    let stand = c
        .animations
        .as_ref()
        .and_then(|a| shared.animations.as_ref()?.clip(a, "Stand"));
    let more = json!({
        "chain": c.chain,
        "textures": c.textures,
        "animSet": c.animations,
        "stand": stand,
        "weapon": held,
        "weapons": weapons.iter().map(|(w, m)| json!({
            "name": w.name, "ammo": w.ammo, "magazines": w.magazines,
            "model": m.as_ref().map(|(m, _)| m),
        })).collect::<Vec<_>>(),
        "gear": gear,
    });
    if let (Some(out), Json::Object(more)) = (out.as_object_mut(), more) {
        out.extend(more);
    }
    out
}

/// The kinds of character drawn with a model: those that wear something first, and those that stand for others.
pub fn kinds_drawn(all: &Characters, model: Option<&str>) -> Vec<rdr::Character> {
    let want = model.map(|m| {
        let m = m.to_lowercase();
        let m = m.strip_prefix("mesh_").unwrap_or(&m);
        // The same body with less detail.
        match m.strip_suffix("_1_lo") {
            Some(m) => format!("{m}_lo"),
            None => m.strip_suffix("_1").unwrap_or(m).to_owned(),
        }
    });
    let mut kinds: Vec<_> = all
        .all()
        .filter(|c| want.is_some() && c.model.as_ref().map(|m| m.to_lowercase()) == want)
        .collect();
    kinds.sort_by_key(|c| {
        let bare = c.gear.as_ref().is_none_or(Vec::is_empty);
        (bare, c.chain.len(), c.name.to_lowercase())
    });
    kinds
}

/// The kinds of character drawn with a model, and all that can be worn.
pub fn character_gear(p: &Package, model: Option<&str>) -> Json {
    let shared = Shared::of(p);
    let Some(all) = &shared.characters else {
        return json!({
            "types": [], "gear": [],
            "note": "There is no READERC.ZAR in the map's folder or the two above it, which says who wears what.",
        });
    };
    let kinds = kinds_drawn(all, model);
    json!({
        "source": shared.source,
        "types": kinds.iter().take(60).map(|c| json!({
            "name": c.name, "chain": c.chain, "animSet": c.animations, "gear": c.gear,
            "weapons": c.weapons.iter().flatten().map(|w| &w.name).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "gear": all.gear.iter().filter(|g| !g.is_eye()).map(|g| json!({
            "name": g.name, "model": model_record(p, &g.model), "bone": g.bone,
            "position": g.position, "rotation": g.rotation,
            "weapon": shared.weapon(&g.name).is_some(),
        })).collect::<Vec<_>>(),
    })
}

// -- actions

/// The list of rows, of a table made as the game's are.
fn action_rows(r: &Rdr) -> Res<usize> {
    let root = r.children(0);
    let pair = r.children(root.start);
    (root.len() == 1
        && pair.len() == 2
        && r.text(pair.start).as_deref() == Some("actions")
        && r.is_list(pair.start + 1))
    .then_some(pair.start + 1)
    .ok_or_else(|| "The map's actions.rdr is not laid out as the game's.".to_owned())
}

/// The nodes under the world, each with its path.
fn targets(s: &Scene) -> Vec<(usize, String)> {
    fn visit(s: &Scene, i: usize, path: &str, out: &mut Vec<(usize, String)>) {
        for c in s.z.children(i) {
            if s.is_node(c) {
                let path = format!("{path}/{}", s.node(c).name);
                out.push((c, path.clone()));
                visit(s, c, &path, out);
            } else if s.node(c).name == "children" {
                visit(s, c, path, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(w) = s.world() {
        visit(s, w, "", &mut out);
    }
    out
}

/// Where a node's mark stands: the middle of the top of its room. Doors draw nothing of their own.
fn anchor(s: &Scene, i: usize) -> Vec3 {
    let m = s.matrix(i);
    let Some([a, b]) = s.part(i, "nparams").and_then(geo::bounds) else {
        return apply(&m, [0.; 3]);
    };
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for corner in 0..8 {
        let p = [0, 1, 2].map(|k| if corner >> k & 1 == 0 { a[k] } else { b[k] });
        for (k, v) in apply(&m, p).into_iter().enumerate() {
            min[k] = min[k].min(v);
            max[k] = max[k].max(v);
        }
    }
    [(min[0] + max[0]) / 2., max[1], (min[2] + max[2]) / 2.]
}

/// What can be acted on (doors, switches, places for a bomb) and all an action can name.
pub fn actions(p: &Package) -> Res<Json> {
    let s = Scene::new(p.map_file()?.zed()?);
    let mut rows = Vec::new();
    if let Some(r) = parsed(p, ACTIONS)? {
        for row in r.children(action_rows(&r)?) {
            let fields: Map<String, Json> = r
                .fields(row)
                .into_iter()
                .map(|(k, v)| {
                    let values = r.values(v).into_iter().flatten().map(|v| v.json());
                    (k, values.collect())
                })
                .collect();
            rows.push(Json::Object(fields));
        }
    }
    let valves: Vec<String> = parsed(p, "valves.rdr")?
        .and_then(|r| {
            let list = r.field(0, "valves")?;
            Some(
                r.children(list)
                    .filter_map(|v| r.text_of(v, "name"))
                    .collect(),
            )
        })
        .unwrap_or_default();
    let mut animations: Vec<&str> = Vec::new();
    if let Some(z) = p.file("MZANIM.ZAR").ok().and_then(|f| f.zed().ok()) {
        for i in (0..z.nodes.len()).filter(|i| z.nodes[*i].name == "Animation_List") {
            for c in z.children(i) {
                if !animations.contains(&z.nodes[c].name.as_str()) {
                    animations.push(&z.nodes[c].name);
                }
            }
        }
    }
    let targets: Vec<Json> = targets(&s)
        .into_iter()
        .map(|(i, path)| {
            let model = s.reference(i);
            let turret = model.to_lowercase().contains("turret")
                && p.resolve(&model)
                    .is_some_and(|m| TURRETS.contains(&m.namespace.as_str()));
            let faces: Vec<usize> = super::collision::faces(&s, i)
                .into_iter()
                .filter(|(_, f)| f.points.len() == 4)
                .map(|(f, _)| f)
                .collect();
            json!({
                "geoIndex": i, "name": s.node(i).name, "path": path, "model": model,
                "anchor": anchor(&s, i), "turret": turret, "faces": faces,
            })
        })
        .collect();
    let names = |file: &str, keep: &dyn Fn(&str) -> bool| -> Vec<String> {
        let z = p.file(file).ok().and_then(|f| f.zed().ok());
        let mut out: Vec<String> = Vec::new();
        for n in z.into_iter().flat_map(|z| &z.nodes) {
            if keep(&n.name.to_lowercase()) && !out.contains(&n.name) {
                out.push(n.name.clone());
            }
        }
        out
    };
    Ok(json!({
        "hasReader": p.file(READER).is_ok(),
        "rows": rows,
        "valves": valves,
        "animations": animations,
        "targets": targets,
        "tables": names(READER, &|n| n.ends_with(".rdr")),
        "icons": names("HUD_TXR.ZED", &|n| n.starts_with("action_")),
    }))
}

fn plain(v: &Json) -> Res<String> {
    v.as_str()
        .filter(|t| !t.is_empty() && rdr::is_plain(t))
        .map(str::to_owned)
        .ok_or_else(|| "The names in an action are plain characters.".into())
}

/// Changes a row, adds one (-1), or takes one out (no `fields`). `rename` is a placed prop to give the action's
/// node name to, for a new action on a prop that has no name of its own.
pub fn set_action(p: &Package, row: i64, fields: &Json, rename: Option<usize>) -> Res<Changed> {
    let mut r = parsed(p, ACTIONS)?.map_or_else(
        || {
            let mut r = Rdr::default();
            let list = r.append_list(0)?;
            r.write_fields(list, &[("actions".into(), Vec::new())])?;
            Ok::<_, String>(r)
        },
        Ok,
    )?;
    let list = action_rows(&r)?;
    let rows: Vec<usize> = r.children(list).collect();
    let old = match row {
        -1 => None,
        _ => Some(
            *usize::try_from(row)
                .ok()
                .and_then(|i| rows.get(i))
                .ok_or_else(|| format!("There is no action {row}: the map has {}.", rows.len()))?,
        ),
    };
    let mut out = Vec::new();
    if fields.is_null() {
        if old.is_none() {
            return Err("Give the \"fields\" of the new action.".into());
        }
        r.remove_child(list, row as usize)?;
        return set_table(p, ACTIONS, &r);
    }
    let mut typed = Vec::new();
    for (name, values) in fields.as_object().ok_or("\"fields\" is an object.")? {
        let values = values
            .as_array()
            .ok_or("Each of the \"fields\" is a list of values.")?;
        let values = match (name.as_str(), values.as_slice()) {
            ("range" | "elevation" | "points" | "team", [v]) => {
                let v = v.as_i64().and_then(|v| i32::try_from(v).ok());
                vec![Value::Int(
                    v.ok_or_else(|| format!("{name} is a whole number."))?,
                )]
            }
            ("one_shot" | "tcm", []) => Vec::new(),
            ("node" | "valve" | "bitmap" | "descriptor" | "type", [v]) => {
                vec![Value::Text(plain(v)?)]
            }
            ("anim", [_, ..]) => values
                .iter()
                .map(|v| plain(v).map(Value::Text))
                .collect::<Res<_>>()?,
            _ => {
                return Err(format!(
                    "An action has no field {name} with {} values.",
                    values.len()
                ));
            }
        };
        typed.push((name.clone(), values));
    }
    let node = typed
        .iter()
        .find(|(k, _)| k == "node")
        .and_then(|(_, v)| v[0].clone().text())
        .ok_or("An action needs \"node\", the name of what it is on.")?;
    let f = p.map_file()?;
    let s = Scene::new(f.zed()?);
    let all = targets(&s);
    let named = |i: &usize| s.node(*i).name.eq_ignore_ascii_case(&node);
    // A row of the game's own may name something that is not there; it can be changed as it is.
    let same = old.and_then(|o| r.text_of(o, "node")).as_deref() == Some(&node);
    if let Some(i) = rename {
        if old.is_some() || !all.iter().any(|(n, _)| *n == i) || s.reference(i).is_empty() {
            return Err("Only a placed prop can be given a name, for a new action.".into());
        }
        if node.trim() != node || all.iter().any(|(n, _)| named(n)) {
            return Err(format!("The map already has a {node}."));
        }
        let mut z = s.z.clone();
        z.rename(i, &node);
        out.push((f.name.clone(), z.to_bytes()));
    } else if !same && all.iter().filter(|(n, _)| named(n)).count() != 1 {
        return Err(format!(
            "An action is on something with a name of its own, and {node} is not one thing on the map."
        ));
    }
    let at = match old {
        Some(at) => at,
        None => r.append_list(list)?,
    };
    r.write_fields(at, &typed)?;
    out.extend(set_table(p, ACTIONS, &r)?);
    Ok(out)
}

/// Takes the actions out, or only those on something that is gone; and what they were on.
pub fn clear_actions(p: &Package, dangling: bool) -> Res<(Changed, Vec<String>)> {
    let Some(mut r) = parsed(p, ACTIONS)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let s = Scene::new(p.map_file()?.zed()?);
    let there: HashSet<String> = targets(&s)
        .into_iter()
        .map(|(i, _)| s.node(i).name.to_lowercase())
        .collect();
    let list = action_rows(&r)?;
    let gone: Vec<(usize, Option<String>)> = r
        .children(list)
        .map(|row| r.text_of(row, "node"))
        .enumerate()
        .filter(|(_, n)| {
            !dangling
                || n.as_ref()
                    .is_some_and(|n| !there.contains(&n.to_lowercase()))
        })
        .collect();
    if gone.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    for (i, _) in gone.iter().rev() {
        r.remove_child(list, *i)?;
    }
    let names = gone.into_iter().filter_map(|(_, n)| n).collect();
    Ok((set_table(p, ACTIONS, &r)?, names))
}

// -- texts

fn text_files(p: &Package) -> impl Iterator<Item = &super::package::File> {
    p.files()
        .iter()
        .map(|f| &**f)
        .filter(|f| f.name.to_uppercase().ends_with("LOC.ZAR"))
}

/// Every text of the map by its key.
pub fn texts(p: &Package) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for z in text_files(p).filter_map(|f| f.zed().ok()) {
        for n in &z.nodes {
            let Ok(r) = Rdr::parse(&n.data) else { continue };
            if !n.name.to_lowercase().ends_with(".rdr") {
                continue;
            }
            for (key, list) in rdr::messages(&r) {
                if let Some(t) = rdr::message(&r, list) {
                    out.entry(key).or_insert(t);
                }
            }
        }
    }
    out
}

pub fn set_text(p: &Package, key: &str, text: &str) -> Res<Changed> {
    let mut out = Vec::new();
    for f in text_files(p) {
        let mut data: Option<Vec<u8>> = None;
        for (i, n) in f.zed()?.nodes.iter().enumerate() {
            let Ok(mut r) = Rdr::parse(&n.data) else {
                continue;
            };
            if n.name.to_lowercase().ends_with(".rdr") && rdr::set_message(&mut r, key, text)? {
                let now = data.as_deref().unwrap_or(&f.data);
                data = Some(splice(now, i, &r.to_bytes())?);
            }
        }
        out.extend(data.map(|d| (f.name.clone(), d)));
    }
    if out.is_empty() {
        return Err(format!("The map has no text {key}."));
    }
    Ok(out)
}

// -- tables

/// Sets the values of one field of a table.
pub fn set_values(p: &Package, name: &str, path: &Json, values: &Json) -> Res<Changed> {
    if name.eq_ignore_ascii_case(ACTIONS) {
        return Err("Actions are changed with mapAction.".into());
    }
    let mut r = parsed(p, name)?.ok_or_else(|| format!("The map's reader has no {name}."))?;
    let texts = values
        .as_array()
        .ok_or("\"values\" is a list.")?
        .iter()
        .map(|v| match v {
            Json::String(s) => Ok(s.clone()),
            Json::Number(n) => Ok(n.to_string()),
            _ => Err("\"values\" are numbers and text.".to_owned()),
        })
        .collect::<Res<Vec<_>>>()?;
    r.set_values(&Step::path(path)?, &texts)?;
    set_table(p, name, &r)
}

/// The whole of a table, for reading what the other answers leave out.
pub fn raw_table(p: &Package, name: &str) -> Res<Json> {
    parsed(p, name)?
        .map(|r| r.tree())
        .ok_or_else(|| format!("The map's reader has no {name}."))
}

fn first(r: &Rdr, list: usize, key: &str) -> Json {
    r.first_of(list, key).map_or(Json::Null, |v| v.json())
}

/// The fields of a list with one value each.
fn settings(r: &Rdr, list: Option<usize>) -> Vec<Json> {
    list.map(|l| r.fields(l))
        .unwrap_or_default()
        .into_iter()
        .map(|(name, v)| {
            let value = r.values(v).into_iter().next().flatten();
            json!({ "name": name, "value": value.map(|v| v.json()) })
        })
        .collect()
}

fn rows(r: &Rdr, field: &str) -> Vec<usize> {
    r.field(0, field)
        .map(|l| r.children(l).collect())
        .unwrap_or_default()
}

/// The mission as one answer. Each `path` is what [`set_values`] takes to reach its row.
pub fn tables(p: &Package) -> Res<Json> {
    if let Some(g) = &p.guest {
        return Ok(g.tables());
    }
    let shared = Shared::of(p);
    let all = texts(p);
    let mut used = Map::new();
    let mut say = |key: Option<String>| -> Json {
        if let Some(t) = key.as_ref().and_then(|k| Some((k, all.get(k)?))) {
            used.insert(t.0.clone(), json!(t.1));
        }
        json!(key)
    };

    let mut objectives = Vec::new();
    if let Some(r) = parsed(p, "hudobjectives.rdr")? {
        for (i, row) in rows(&r, "HUD_OBJECTIVES").into_iter().enumerate() {
            let about = [
                "DESCRIPTION",
                "DESCRIPTION2",
                "DESCRIPTION3",
                "DESCRIPTION4",
            ]
            .into_iter()
            .filter_map(|k| r.text_of(row, k))
            .map(|k| say(Some(k)))
            .collect::<Vec<_>>();
            objectives.push(json!({
                "row": i, "path": ["HUD_OBJECTIVES", i],
                "name": say(r.text_of(row, "NAME")), "descriptions": about,
                "valve": r.text_of(row, "VALVE"),
                "displayValve": r.text_of(row, "DISPLAY_VALVE"),
                "invalidValve": r.text_of(row, "INVALID_VALVE"),
                "location": vector(r.numbers_of(row, "LOCATION").filter(|l| l.len() == 2)),
                "animation": r.text_of(row, "ON_CALL_ANIMATION"),
                "navPoints": r.texts_of(row, "NAV_POINTS"),
                "secondary": r.field(row, "ISSECONDARY").is_some(),
                "subObjective": r.field(row, "ISSUB_OBJECTIVE").is_some(),
            }));
        }
    }

    let mut actors = Vec::new();
    if let Some(r) = parsed(p, "vehicles.rdr")? {
        const KNOWN: [&str; 6] = ["name", "display", "character", "setup", "team", "ai_params"];
        let top = r.children(0);
        let wrapped = top.len() == 1
            && r.is_list(top.start)
            && r.children(top.start).all(|c| r.is_list(c))
            && r.field(top.start, "name").is_none();
        let list = if wrapped { r.children(top.start) } else { top };
        for (i, row) in list.enumerate().filter(|(_, a)| r.is_list(*a)) {
            let kind = r.text_of(row, "character");
            let starts: Vec<Json> = r
                .field(row, "setup")
                .map(|s| r.fields(s))
                .unwrap_or_default()
                .into_iter()
                .map(|(point, v)| json!({ "point": point, "value": r.value(v).map(|v| v.json()) }))
                .collect();
            let flags: Vec<Json> = r
                .fields(row)
                .into_iter()
                .filter(|(k, _)| !KNOWN.contains(&k.as_str()))
                .map(|(k, v)| {
                    let values: Vec<_> = r.values(v).iter().flatten().map(Value::json).collect();
                    json!({ "name": k, "values": values })
                })
                .collect();
            actors.push(json!({
                "row": i, "path": if wrapped { json!([0, i]) } else { json!([i]) },
                "name": r.text_of(row, "name"), "display": r.text_of(row, "display"),
                "character": kind.as_ref().map(|k| character(p, &shared, k)),
                "starts": starts,
                "teams": vector(r.numbers_of(row, "team")),
                "flags": flags,
                "ai": settings(&r, r.field(row, "ai_params")),
            }));
        }
    }

    let mission = parsed(p, "mission.rdr")?.map(|r| {
        let height = r
            .field(0, "elevation")
            .map(|e| json!({ "min": first(&r, e, "min"), "max": first(&r, e, "max") }));
        let valves: Vec<Json> = rows(&r, "Valves")
            .into_iter()
            .map(|v| json!({ "name": first(&r, v, "NAME"), "value": first(&r, v, "VALUE") }))
            .collect();
        json!({
            "description": say(r.text_of(0, "description")),
            "satchelTimer": first(&r, 0, "SATCHEL_TIMER"),
            "elevation": height, "valves": valves,
            "ai": settings(&r, r.field(0, "ai_params")),
        })
    });

    let own = p.map_file().ok().map(|f| format!("{}.rdr", f.namespace));
    let mut world = Json::Null;
    if let Some(name) = own
        && let Some(r) = parsed(p, &name)?
    {
        let at = |list: Option<usize>, key: &str| r.field(list?, key);
        let one = |list: Option<usize>, key: &str| list.map_or(Json::Null, |l| first(&r, l, key));
        let many = |list: Option<usize>, key: &str| vector(list.and_then(|l| r.numbers_of(l, key)));
        let (params, camera) = (r.field(0, "world_params"), r.field(0, "camera"));
        let light = at(params, "GlobalLighting");
        let fog = at(camera, "fog_standard");
        let on = |list| one(Some(list), "active").as_f64() == Some(1.);
        let lights: Vec<Json> = light
            .map(|l| r.fields(l))
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| k.starts_with("light"))
            .map(|(k, v)| {
                json!({
                    "name": k, "rgb": many(Some(v), "RGB"), "dir": many(Some(v), "dir"),
                    "active": on(v),
                })
            })
            .collect();
        world = json!({
            "record": name,
            "metersPerUnit": one(params, "MetersPerUnit"),
            "defaultMaterial": one(params, "DefaultMaterial"),
            "nightMission": one(params, "NightMission"),
            "nightVision": many(params, "LensFX_NVG_RGB"),
            "shadow": many(params, "ShadowVector"),
            "ambient": many(at(light, "ambient"), "RGB"),
            "lights": lights,
            "clip": many(camera, "clip"),
            "fog": fog.map(|_| json!({
                "enabled": one(fog, "enabled").as_f64() == Some(1.),
                "range": many(fog, "range"), "rgb": many(fog, "RGB"),
            })),
        });
    }

    let extents = parsed(p, "map.rdr")?.and_then(|r| {
        let m = r.field(0, "Map")?;
        Some(json!({
            "min": vector(r.numbers_of(m, "MinExtent")), "max": vector(r.numbers_of(m, "MaxExtent")),
            "floors": first(&r, m, "NumFloors"),
        }))
    });
    let mut cameras = Vec::new();
    if let Some(r) = parsed(p, "missioncams.rdr")? {
        for row in rows(&r, "MISSIONCAMS") {
            cameras.push(json!({
                "id": first(&r, row, "IDENTIFIER"), "description": say(r.text_of(row, "DESCRIPTION")),
                "animation": first(&r, row, "ON_CALL_ANIMATION"),
            }));
        }
    }
    let valves: Vec<Json> = parsed(p, "valves.rdr")?
        .map(|r| {
            let row = |v| {
                json!({ "name": first(&r, v, "name"), "id": first(&r, v, "id"), "value": first(&r, v, "value") })
            };
            rows(&r, "valves").into_iter().map(row).collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "hasReader": p.file(READER).is_ok(),
        "charactersFrom": shared.source,
        "objectives": objectives, "actors": actors, "mission": mission, "world": world,
        "extents": extents, "cams": cameras, "valves": valves,
        "textureScroll": texture_scroll(p), "mapImages": map_images(p),
        "texts": used,
    }))
}

/// The map's textures that move: rows of 520 bytes in the map's own ZED, a model, one of its drawings and a speed.
fn texture_scroll(p: &Package) -> Vec<Json> {
    const ROW: usize = 0x208;
    let read = || {
        let name = format!("{}.ZED", p.map_file().ok()?.namespace);
        let z = p.file(&name).ok()?.zed().ok()?;
        let d = &z.nodes[z.find("TextureScroll_Object")?].data;
        Some(
            d.as_chunks::<ROW>()
                .0
                .iter()
                .map(|r| {
                    json!({
                        "model": latin1(&r[..0x100]), "visual": latin1(&r[0x100..0x200]),
                        "u": f32(r, 0x200).ok(), "v": f32(r, 0x204).ok(),
                    })
                })
                .collect(),
        )
    };
    read().unwrap_or_default()
}

/// The pictures of the pause menu's map and of the briefing.
fn map_images(p: &Package) -> Vec<Json> {
    let number: String = p
        .namespace
        .iter()
        .flat_map(|n| n.chars())
        .filter(char::is_ascii_digit)
        .collect();
    let mut out = Vec::new();
    for (prefix, kind) in [("mm", "map screen"), ("bf", "briefing")] {
        let Some(f) = p.find(&format!("{prefix}{number}"), Role::Textures) else {
            continue;
        };
        for (name, data, _) in p.textures().filter(|t| t.2.name == f.name) {
            if let Ok(h) = parse_header(data) {
                out.push(json!({
                    "archive": f.name, "kind": kind, "name": name,
                    "width": h.width, "height": h.height,
                }));
            }
        }
    }
    out
}

/// The map a single player's pause menu shows: its two halves, left and right, and where in the world it is
/// (`[x at the left, x at the right, z at the top, z at the bottom]`). No file says where: these were measured.
pub fn tactical_map(p: &Package) -> Option<([String; 2], String, Option<[f32; 4]>)> {
    const PLACES: [(&str, [f32; 4]); 1] = [("m51", [-78., 6926., 270., 4467.])];
    let map = p.namespace.as_deref()?;
    let from = format!("mm{}", map.trim_start_matches('m'));
    let halves = [1, 2].map(|i| format!("map_{map}_1_{i}.tif"));
    if !halves.iter().all(|h| p.has_texture(h)) {
        return None;
    }
    let place = PLACES.iter().find(|(m, _)| *m == map).map(|(_, w)| *w);
    Some((halves, from, place))
}

/// What the game's weapons and the characters carry, for the tools.
pub fn weapons(p: &Package) -> Json {
    let shared = Shared::of(p);
    shared
        .weapons
        .iter()
        .map(|w| {
            let fields: Map<String, Json> = w
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), v.json()))
                .collect();
            json!({
                "name": w.name, "model": w.model, "fire": w.fire,
                "record": model_record(p, &w.model), "fields": fields,
            })
        })
        .collect()
}

/// The clips' flags and effects by name.
pub fn motions(shared: &Shared) -> HashMap<String, &rdr::Motion> {
    shared
        .motions
        .iter()
        .map(|m| (m.name.to_lowercase(), m))
        .collect()
}
