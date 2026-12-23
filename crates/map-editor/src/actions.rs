//! What a map's actions are to somebody who edits them: which kind a row is, what a new one starts with, and what is
//! wrong with one. The rows themselves are [`crate::zipper::mission`]'s.

use serde_json::{Map, Value, json};

pub type Fields = Map<String, Value>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Door,
    Switch,
    Item,
    Satchel,
    Bomb,
    Defuse,
    Breach,
    /// A switch that calls an air strike.
    Strike,
    /// It has no type: it plays animations or sets a valve.
    Quiet,
    /// A type this does not know.
    Other,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Door,
        Kind::Switch,
        Kind::Item,
        Kind::Satchel,
        Kind::Bomb,
        Kind::Defuse,
        Kind::Breach,
        Kind::Strike,
        Kind::Quiet,
        Kind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Door => "Door",
            Kind::Switch => "Switch",
            Kind::Item => "Pick up",
            Kind::Satchel => "Plant charge",
            Kind::Bomb => "Bomb (multiplayer)",
            Kind::Defuse => "Defuse",
            Kind::Breach => "Breach",
            Kind::Strike => "Air strike",
            Kind::Quiet => "Animation",
            Kind::Other => "Other",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Kind::Door => 0x3e8bff,
            Kind::Switch => 0xe5a50a,
            Kind::Item => 0x46a758,
            Kind::Satchel => 0xe5484d,
            Kind::Bomb => 0xd6409f,
            Kind::Defuse => 0x12a594,
            Kind::Breach => 0xf76b15,
            Kind::Strike => 0x6e56cf,
            _ => 0x8e8c99,
        }
    }

    /// The `type` it is written with.
    fn written(self) -> Option<&'static str> {
        Some(match self {
            Kind::Door => "DOOR",
            Kind::Switch | Kind::Strike => "SWITCH",
            Kind::Item => "ITEM",
            Kind::Satchel => "SATCHEL",
            Kind::Bomb => "MPBOMB",
            Kind::Defuse => "DEFUSE",
            Kind::Breach => "ACT_BREACH",
            _ => return None,
        })
    }

    /// The picture the game's own rows of the kind show.
    fn prompt(self) -> Option<&'static str> {
        Some(match self {
            Kind::Door => "action_door_open.tif",
            Kind::Switch => "action_pull_lever.tif",
            Kind::Item => "action_pickup_item.tif",
            Kind::Satchel => "action_MP_Bomb.tif",
            Kind::Bomb => "action_MP_bomb.tif",
            Kind::Defuse => "action_defuse.tif",
            Kind::Strike => STRIKE,
            _ => return None,
        })
    }

    pub fn of(fields: &Fields) -> Self {
        let kind = first(fields, "type").trim().to_uppercase();
        if kind.is_empty() {
            return Kind::Quiet;
        }
        if kind == "SWITCH" && first(fields, "bitmap").eq_ignore_ascii_case(STRIKE) {
            return Kind::Strike;
        }
        let known = Kind::ALL.into_iter().filter(|k| *k != Kind::Strike);
        known
            .into_iter()
            .find(|k| k.written() == Some(&kind))
            .unwrap_or(Kind::Other)
    }
}

const STRIKE: &str = "action_helo.tif";
/// Fields with one whole number.
pub const NUMBERS: [&str; 4] = ["range", "elevation", "team", "points"];

/// A field's first value as text.
pub fn first(fields: &Fields, key: &str) -> String {
    match fields.get(key).map(|v| &v[0]) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// The names in one of the lists `mission::actions` gives.
pub fn names<'a>(data: &'a Value, list: &str) -> Vec<&'a str> {
    let all = data[list].as_array();
    all.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The map's own spelling of a prompt's picture, when it has it.
fn icon(data: &Value, name: &str) -> Option<String> {
    names(data, "icons")
        .into_iter()
        .find(|i| i.eq_ignore_ascii_case(name))
        .map(str::to_owned)
}

/// What a new action on `node` starts with, from what the map's others of the kind have.
pub fn new(kind: Kind, data: &Value, node: &str) -> Fields {
    let mut f = Fields::new();
    f.insert("node".into(), json!([node]));
    if let Some(t) = kind.written() {
        f.insert("type".into(), json!([t]));
    }
    if kind == Kind::Quiet {
        return f;
    }
    f.insert("range".into(), json!([30]));
    f.insert("valve".into(), json!([node]));
    let like = data["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find(|r| Kind::of(r) == kind);
    let picture = like.and_then(|l| icon(data, &first(l, "bitmap")));
    if let Some(i) = picture.or_else(|| icon(data, kind.prompt()?)) {
        f.insert("bitmap".into(), json!([i]));
    }
    let known = names(data, "animations");
    let own = like.and_then(|l| l.get("anim")?.as_array());
    let mut plays: Vec<&str> = own
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    plays.retain(|a| known.contains(a));
    if plays.is_empty() {
        let usual = |a: &&&str| match kind {
            Kind::Door => **a == "singleDoor_left",
            Kind::Strike => a.to_lowercase().contains("airstrike"),
            _ => false,
        };
        plays.extend(known.iter().find(usual));
    }
    if !plays.is_empty() {
        f.insert("anim".into(), json!(plays));
    }
    if kind == Kind::Strike {
        let words = like
            .map(|l| first(l, "descriptor"))
            .filter(|w| !w.is_empty());
        f.insert(
            "descriptor".into(),
            json!([words.unwrap_or("AIRSTRIKE".into())]),
        );
        f.insert("tcm".into(), json!([]));
    }
    f
}

/// An action made another kind. The prompt's picture goes along when it was the old kind's own.
pub fn turned(fields: &Fields, to: Kind, data: &Value) -> Fields {
    let from = Kind::of(fields);
    let mut f = fields.clone();
    match to.written() {
        Some(t) => f.insert("type".into(), json!([t])),
        None if to == Kind::Quiet => f.remove("type"),
        None => None,
    };
    let old = first(&f, "bitmap");
    if old.is_empty() || from.prompt().is_some_and(|p| p.eq_ignore_ascii_case(&old)) {
        match to.prompt().and_then(|p| icon(data, p)) {
            Some(i) => f.insert("bitmap".into(), json!([i])),
            None => f.remove("bitmap"),
        };
    }
    if to == Kind::Strike {
        f.insert("tcm".into(), json!([]));
        if first(&f, "descriptor").is_empty() {
            f.insert("descriptor".into(), json!(["AIRSTRIKE"]));
        }
    } else if from == Kind::Strike {
        f.remove("tcm");
    }
    f
}

/// What may not work in the game, a sentence each.
pub fn check(fields: &Fields, data: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let rows = data["rows"].as_array().into_iter().flatten();
    let valve = first(fields, "valve");
    let set = rows
        .filter_map(Value::as_object)
        .filter(|r| first(r, "valve") == valve);
    if !valve.is_empty() && !names(data, "valves").contains(&valve.as_str()) && set.count() < 2 {
        out.push(format!(
            "{valve} is not in the map's valves.rdr, so the game does not keep it."
        ));
    }
    let known = names(data, "animations");
    let plays = fields.get("anim").and_then(Value::as_array);
    for a in plays.into_iter().flatten().filter_map(Value::as_str) {
        if !known.is_empty() && !known.contains(&a) {
            out.push(format!("The map has no animation {a}."));
        }
    }
    let picture = first(fields, "bitmap");
    if !picture.is_empty() && !names(data, "icons").is_empty() && icon(data, &picture).is_none() {
        out.push(format!("The map has no picture {picture}."));
    }
    if Kind::of(fields) == Kind::Other {
        out.push(format!(
            "{} is not a type the game's own maps use.",
            first(fields, "type")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_starts_as_the_maps_others_are_and_turns() {
        let data = json!({
            "icons": ["action_Door_open.tif", "action_helo.tif"],
            "animations": ["singleDoor_left", "kick", "AirStrike1"],
            "valves": ["door01"],
            "rows": [{ "node": ["door01"], "type": ["DOOR"], "anim": ["kick", "gone"] }],
        });
        let f = new(Kind::Door, &data, "door02");
        assert_eq!((Kind::of(&f), &f["anim"]), (Kind::Door, &json!(["kick"])));
        assert_eq!(f["bitmap"], json!(["action_Door_open.tif"]));
        assert_eq!(check(&f, &data).len(), 1);
        let s = turned(&f, Kind::Strike, &data);
        assert_eq!(
            (Kind::of(&s), &s["type"]),
            (Kind::Strike, &json!(["SWITCH"]))
        );
        let q = turned(&s, Kind::Quiet, &data);
        assert_eq!(Kind::of(&q), Kind::Quiet);
        assert!(!q.contains_key("tcm") && !q.contains_key("bitmap"));
        assert_eq!(new(Kind::Strike, &data, "x")["anim"], json!(["AirStrike1"]));
    }
}
