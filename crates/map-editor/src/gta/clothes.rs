//! What the player wears. The models of the clothes do not name their textures: the shops' lists do, and the game puts
//! what is worn over the skin.

use std::collections::HashMap;

use super::files::words;

/// The player as the game starts: shaved, in a vest, jeans and sneakers. Each part, and the textures of its materials
/// with what is over them.
pub const OUTFIT: [(&str, &[&str]); 5] = [
    // The head has a texture for each cut of hair, of all of it.
    ("head", &["bald/bald", "bald/bald"]),
    ("hands", &["hands/torso8bit"]),
    ("vest", &["player_torso/torso+vest/vest"]),
    ("jeans", &["player_legs/legs+jeansdenim/legs"]),
    (
        "sneaker",
        &["player_feet/foot+sneakerbincblk/sneakerbincblk"],
    ),
];
/// What the player is called; no file has that name.
pub const PLAYER: &str = "cj";

#[derive(Default)]
pub struct Clothes {
    /// The dictionaries and places on the body of each model.
    sold: HashMap<String, Vec<(String, Option<i32>)>>,
    /// The model a cutscene's own one stands for.
    scenes: HashMap<String, String>,
}

impl Clothes {
    pub fn read(shopping: &[u8], clothes: &[u8]) -> Self {
        let mut out = Self::default();
        let mut sells = false;
        for w in words(shopping) {
            match w[0].as_str() {
                "section" => {
                    sells = w.get(1).is_some_and(|s| s == "clothes" || s == "haircuts");
                }
                "end" => sells = false,
                _ if sells && w.len() >= 4 => {
                    if let Ok(slot) = w[3].parse() {
                        let all = out.sold.entry(w[2].clone()).or_default();
                        all.push((w[0].clone(), Some(slot)));
                    }
                }
                _ => {}
            }
        }
        for w in words(clothes) {
            if w[0] == "cuts" && w.len() == 3 {
                out.scenes.insert(w[2].clone(), w[1].clone());
            }
            if w[0] != "setc" || w.len() != 5 {
                continue;
            }
            if w[4] != "-" {
                let all = out.sold.entry(w[3].clone()).or_default();
                all.push((w[4].clone(), None));
                continue;
            }
            // The texture of what was worn there before stays: one of the same place is shown.
            let slot = match w[2].as_str() {
                "head" => 1,
                "legs" => 2,
                "necklace" => 13,
                "watch" => 14,
                _ => continue,
            };
            let mut all: Vec<_> = out.sold.iter().collect();
            all.sort();
            let mut same = all.iter().flat_map(|a| a.1).filter(|v| v.1 == Some(slot));
            if !out.sold.contains_key(&w[3])
                && let Some(v) = same.next().cloned()
            {
                out.sold.insert(w[3].clone(), vec![v]);
            }
        }
        out
    }

    /// The texture of a model of the clothes: `first` gives the first name in a dictionary.
    pub fn texture(&self, model: &str, first: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        let model = model.to_lowercase();
        let part = self.scenes.get(&model).unwrap_or(&model);
        let sold = self.sold.get(part).map(Vec::as_slice).unwrap_or_default();
        let own = sold.iter().filter(|v| v.0 == *part);
        let others = sold.iter().filter(|v| v.0 != *part);
        let last = (part.clone(), None);
        for (dictionary, slot) in own.chain(others).chain([&last]) {
            let Some(name) = first(dictionary) else {
                continue;
            };
            let skin = match slot {
                Some(0) => "player_torso/torso",
                Some(2) => "player_legs/legs",
                Some(3) => "player_feet/foot",
                _ => "",
            };
            let of = skin.split('/').next().unwrap_or_default();
            return Some(
                if !of.is_empty() && of != dictionary && first(of).is_some() {
                    format!("{skin}+{dictionary}/{name}")
                } else {
                    format!("{dictionary}/{name}")
                },
            );
        }
        None
    }
}
