//! A mission's tables: who is in it, what they are and carry, the weapons it allows, and its valves.

use std::collections::{HashMap, HashSet};

use crate::{
    Res,
    bytes::{f32, u16, u32},
};

use super::package::Game;

/// A start of an actor: the point it is at, or for vehicles of online missions a place of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    Point(String),
    Place([f32; 3]),
}

#[derive(Clone, Debug)]
pub struct Actor {
    pub row: usize,
    pub name: String,
    pub display: Option<String>,
    /// The hash of its kind of character, or of its vehicle.
    pub kind: u32,
    /// 1 a character, 2 a vehicle, 3 a turret.
    pub group: u32,
    /// Each with its heading, in eighths of a turn, and where it is in the table.
    pub starts: Vec<(Start, u32, usize)>,
}

impl Actor {
    pub fn group_name(&self) -> &'static str {
        match self.group {
            1 => "character",
            2 => "vehicle",
            3 => "turret",
            _ => "other",
        }
    }
}

/// A kind of character.
#[derive(Clone, Debug)]
pub struct Person {
    pub hash: u32,
    pub model: u32,
    pub display: Option<String>,
    pub weapons: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct Weapon {
    /// Held in the hands, else worn or thrown.
    pub is_gun: bool,
    pub display: Option<String>,
    /// The name of its text in the game.
    pub key: Option<String>,
    pub model: Option<u32>,
}

/// What a mission is made with.
#[derive(Clone, Debug, Default)]
pub struct Header {
    pub texts: Vec<String>,
    pub weapons: Vec<u32>,
    pub weapons_at: usize,
    pub valves: Vec<u32>,
}

fn word(d: &[u8], at: usize) -> Res<usize> {
    Ok(u32(d, at)? as usize)
}

/// Plain text that ends with a zero or after `most` characters.
pub fn text(d: &[u8], at: usize, most: usize) -> Option<String> {
    let d = d.get(at..)?;
    let d = &d[..d.len().min(most)];
    let d = &d[..d.iter().position(|b| *b == 0).unwrap_or(d.len())];
    let plain = !d.is_empty() && d.iter().all(|b| (0x20..0x7F).contains(b));
    plain.then(|| d.iter().map(|b| *b as char).collect())
}

fn list(d: &[u8], at: usize, count: usize) -> Res<Vec<u32>> {
    if count > d.len() / 4 {
        return Err("A list of the table is longer than the table.".into());
    }
    (0..count).map(|i| u32(d, at + i * 4)).collect()
}

/// The numbers between a begin and an end.
fn between(d: &[u8], at: usize) -> Res<Vec<u32>> {
    let (begin, end) = (word(d, at)?, word(d, at + 4)?);
    if end < begin || (end - begin) % 4 != 0 {
        return Err("A list of the table is damaged.".into());
    }
    list(d, begin, (end - begin) / 4)
}

/// `vehicles.rdr`.
pub fn actors(d: &[u8], game: Game) -> Res<Vec<Actor>> {
    let (size, kind, group, count, first) = match game {
        Game::Ca => (0x1EC, 0x40, 0x54, 0x58, 0x5C),
        Game::Second => (0x1BC, 0x24, 0x30, 0x34, 0x38),
        Game::First => (0x1A0, 0x40, 0x48, 0x4C, 0x50),
    };
    let (begin, end) = (word(d, 0)?, word(d, 4)?);
    if begin < 8 || end > d.len() || end < begin || (end - begin) % size != 0 {
        return Err("The table of actors is damaged.".into());
    }
    (begin..end)
        .step_by(size)
        .enumerate()
        .map(|(row, at)| {
            let group = u32(d, at + group)?;
            let mut starts = Vec::new();
            for i in 0..word(d, at + count)?.min(8) {
                let slot = at + first + i * 32;
                let heading = u32(d, slot + 28)?;
                let start = match text(d, slot, 28) {
                    Some(name) => Some(Start::Point(name)),
                    None if game == Game::Ca && matches!(group, 2 | 3) => {
                        let p = [0x10, 0x14, 0x18].map(|k| f32(d, slot + k).unwrap_or(f32::NAN));
                        let there = p.iter().all(|v| v.abs() < 1e6) && p != [0.; 3];
                        there.then_some(Start::Place(p))
                    }
                    None => None,
                };
                starts.extend(start.map(|s| (s, heading, slot)));
            }
            Ok(Actor {
                row,
                name: text(d, at, 32).unwrap_or_else(|| format!("actor{row}")),
                display: (game != Game::Second)
                    .then(|| text(d, at + 0x20, 32))
                    .flatten(),
                kind: u32(d, at + kind)?,
                group,
                starts,
            })
        })
        .collect()
}

/// `character.rdr`.
pub fn people(d: &[u8], game: Game) -> Res<Vec<Person>> {
    let (records, weapons) = match game {
        Game::Ca => (0x08, 0x224),
        Game::Second => (0x24, 0x300),
        Game::First => (0x18, 0x294),
    };
    between(d, records)?
        .into_iter()
        .map(|at| {
            let at = at as usize;
            Ok(Person {
                hash: u32(d, at)?,
                model: u32(d, at + 4)?,
                display: match game {
                    Game::Ca => text(d, at + 0x404, 32),
                    _ => None,
                },
                weapons: between(d, at + weapons).unwrap_or_default(),
            })
        })
        .collect()
}

/// `MISN`, of Combined Assault.
pub fn header(d: &[u8]) -> Res<Header> {
    let of = |at: usize| list(d, word(d, at + 4)?, word(d, at)?);
    let (count, at) = (word(d, 0x20)?, word(d, 0x24)?);
    if count > d.len() / 8 {
        return Err("The mission's list of texts is damaged.".into());
    }
    Ok(Header {
        texts: (0..count)
            .filter_map(|i| text(d, word(d, at + i * 8 + 4).ok()?, 260))
            .collect(),
        weapons: of(0x30)?,
        weapons_at: word(d, 0x34)?,
        valves: of(0x4C)?,
    })
}

/// `VALV`: each valve's hash and what it starts at.
pub fn valves(d: &[u8]) -> Vec<(u32, u16)> {
    d.as_chunks::<8>()
        .0
        .iter()
        .filter_map(|r| Some((u32(r, 0).ok()?, u16(r, 4).ok()?)))
        .collect()
}

/// `_123_SOMETHING_MSG`: the name of a text.
fn is_key(s: &str) -> bool {
    let rest = s.strip_prefix('_').and_then(|s| s.split_once('_'));
    s.ends_with("_MSG")
        && rest.is_some_and(|(n, rest)| {
            !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
                && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

/// The words in the name of a text, in place of the text, which the disc does not have:
/// `_14867_JESTER_HUD_MSG` is JESTER.
pub fn said(key: &str) -> String {
    let words = key
        .strip_prefix('_')
        .and_then(|k| k.split_once('_'))
        .and_then(|(_, k)| k.strip_suffix("_MSG"))
        .and_then(|k| k.rsplit_once('_'))
        .map(|(k, _)| k.replace('_', " "));
    words
        .filter(|w| is_key(key) && !w.is_empty())
        .unwrap_or_else(|| key.to_owned())
}

/// The weapons with these hashes, from the table all missions share. `models` has the weapons' models.
pub fn weapons(
    d: &[u8],
    wanted: &HashSet<u32>,
    game: Game,
    models: &HashMap<u32, String>,
) -> HashMap<u32, Weapon> {
    match game {
        Game::Ca => of_ca(d, wanted),
        Game::Second => of_second(d, wanted, models),
        Game::First => of_first(d, wanted, models),
    }
}

/// Where the hashes are in the table.
fn places<'a>(d: &'a [u8], wanted: &'a HashSet<u32>) -> impl Iterator<Item = (usize, u32)> + 'a {
    let words = d.as_chunks::<4>().0.iter().enumerate();
    words
        .map(|(i, w)| (i * 4, u32::from_le_bytes(*w)))
        .filter(|(_, w)| *w != 0 && wanted.contains(w))
}

fn of_ca(d: &[u8], wanted: &HashSet<u32>) -> HashMap<u32, Weapon> {
    let mut out = HashMap::new();
    for (at, hash) in places(d, wanted) {
        let key = |k: usize| text(d, at + k, 48).filter(|t| is_key(t));
        // A weapon has its name at 0x44, a thing that is worn or fixed to one at 0x3C, or none.
        let found = [(0x64, 0x44), (0x5C, 0x3C), (0x3C, 0)]
            .into_iter()
            .find_map(|(k, name)| Some((k, name, key(k)?)));
        if let Some((k, name, key)) = found {
            out.entry(hash).or_insert_with(|| Weapon {
                is_gun: k == 0x64,
                display: (name > 0).then(|| text(d, at + name, 32)).flatten(),
                key: Some(key),
                model: (k == 0x64).then(|| u32(d, at + 0x0C).ok()).flatten(),
            });
        }
    }
    out
}

/// The first of an entry's words that is the hash of a weapon's model.
fn model_in(d: &[u8], at: usize, models: &HashMap<u32, String>) -> Option<u32> {
    (8..0x80)
        .step_by(4)
        .filter_map(|k| u32(d, at + k).ok())
        .find(|h| models.contains_key(h))
}

fn of_second(
    d: &[u8],
    wanted: &HashSet<u32>,
    models: &HashMap<u32, String>,
) -> HashMap<u32, Weapon> {
    const GUNS: [&str; 7] = [
        "ASSAULTRIFLE",
        "SNIPERRIFLE",
        "SMG",
        "SHOTGUN",
        "MACHINEGUN",
        "PISTOL",
        "LAUNCHER",
    ];
    // The table still has some of its source: _LOCT("SNIPER RIFLE: M40A1" _30659_SNIPERRIFLE_M40A1_MSG).
    let all = crate::bytes::latin1_all(d);
    let mut names: HashMap<&str, &str> = HashMap::new();
    for piece in all.split("_LOCT(\"").skip(1) {
        if let Some((name, rest)) = piece.split_once('"') {
            let key = rest.trim_start();
            let end = key.find("_MSG").map_or(0, |e| e + 4);
            if name.len() <= 60 && is_key(&key[..end]) {
                names.entry(&key[..end]).or_insert(name);
            }
        }
    }
    let mut out = HashMap::new();
    for (at, hash) in places(d, wanted) {
        let strings = u32(d, at + 4).unwrap_or(0) as usize;
        if strings == 0 || strings >= at || out.contains_key(&hash) {
            continue;
        }
        let Some(key) = text(d, strings + 0x0C, 64).filter(|k| is_key(k)) else {
            continue;
        };
        let model = model_in(d, at, models);
        let named = |m: u32| {
            let name = &models[&m];
            (!is_unnamed(name)).then(|| name.to_uppercase())
        };
        let kind = key[1..].split_once('_').map_or("", |k| k.1);
        out.insert(
            hash,
            Weapon {
                is_gun: GUNS.iter().any(|g| kind.starts_with(g)),
                display: names
                    .get(key.as_str())
                    .map(|n| (*n).to_owned())
                    .or_else(|| named(model?)),
                key: Some(key),
                model,
            },
        );
    }
    out
}

/// Whether a weapon's model has only its hash for a name: `w` and eight digits.
pub fn is_unnamed(name: &str) -> bool {
    let hash = name.strip_prefix('w').unwrap_or_default();
    hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn of_first(
    d: &[u8],
    wanted: &HashSet<u32>,
    models: &HashMap<u32, String>,
) -> HashMap<u32, Weapon> {
    const GUNS: [&str; 12] = [
        "ASSAULT RIFLE",
        "SNIPER RIFLE",
        "SUB MACHINE GUN",
        "SUBMACHINE GUN",
        "SUBMACHINEGUN",
        "SMG",
        "SHOTGUN",
        "MACHINE GUN",
        "PISTOL",
        "GRENADE LAUNCHER",
        "ROCKET LAUNCHER",
        "RIFLE",
    ];
    let mut out: HashMap<u32, Weapon> = HashMap::new();
    for (at, hash) in places(d, wanted) {
        // The word before is where it is itself, and the name comes right after.
        let itself = at >= 4 && u32(d, at - 4).is_ok_and(|w| w as usize == at - 4);
        let Some(name) = text(d, at + 4, 28).filter(|_| itself) else {
            continue;
        };
        if out.get(&hash).is_some_and(|w| w.model.is_some()) {
            continue;
        }
        // A gun also has its kind before its name: ASSAULT RIFLE: M8.
        let long = (8..0x100).filter_map(|k| {
            let t = text(d, at + k, 60)?;
            let kind = t.split_once(": ")?.0;
            GUNS.contains(&kind).then_some(t)
        });
        let long = long.into_iter().next();
        out.insert(
            hash,
            Weapon {
                is_gun: long.is_some(),
                display: Some(long.unwrap_or(name)),
                key: None,
                model: model_in(d, at, models),
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_known_by_their_names() {
        assert!(is_key("_30659_SNIPERRIFLE_M40A1_MSG"));
        assert!(!is_key("_x_MSG") && !is_key("30_MSG"));
        assert_eq!(said("_14867_JESTER_HUD_MSG"), "JESTER");
        assert_eq!(said("other"), "other");
        assert!(is_unnamed("w0012abff") && !is_unnamed("wep_ak47"));
    }

    #[test]
    fn weapons_of_the_psp_have_names_from_the_tables_source() {
        let mut d = vec![0; 0x100];
        d[0x10..0x10 + 0x0C + 24].fill(0);
        crate::bytes::put(&mut d, 0x1C, b"_7_PISTOL_M9_MSG\0");
        crate::bytes::put_u32(&mut d, 0x40, 77);
        crate::bytes::put_u32(&mut d, 0x44, 0x10);
        crate::bytes::put_u32(&mut d, 0x50, 99);
        let models = HashMap::from([(99, "m9".to_owned())]);
        let wanted = HashSet::from([77]);
        let w = &weapons(&d, &wanted, Game::Second, &models)[&77];
        assert!(w.is_gun && w.model == Some(99));
        assert_eq!(w.display.as_deref(), Some("M9"));
        d.extend(b"_LOCT(\"PISTOL: M9\" _7_PISTOL_M9_MSG)");
        let w = &weapons(&d, &wanted, Game::Second, &models)[&77];
        assert_eq!(w.display.as_deref(), Some("PISTOL: M9"));
    }
}
