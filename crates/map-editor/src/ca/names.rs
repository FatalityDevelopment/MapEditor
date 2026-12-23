//! The names behind the hashes: found by hashing the words the games are known to use.

use std::{collections::HashMap, sync::OnceLock};

use crate::zipper::zdb::checksum;

/// The CRC-32 a name is stored as; its case matters.
pub fn hash(name: &str) -> u32 {
    checksum(name.as_bytes())
}

type Table = HashMap<u32, String>;

fn listed(words: &str) -> Table {
    let all = words.split_whitespace();
    all.map(|w| (hash(w), w.to_owned())).collect()
}

/// A weapon's name, made of a word and the usual beginnings and endings.
pub fn weapon(of: u32) -> Option<&'static str> {
    static KNOWN: OnceLock<Table> = OnceLock::new();
    const BEFORE: [&str; 5] = ["", "wep_", "w_", "weap_", "weapon_"];
    const AFTER: [&str; 11] = [
        "", "_3p", "_tp", "_world", "_hi", "_high", "_lo", "_low", "_sd", "_mag", "_clip",
    ];
    let known = KNOWN.get_or_init(|| {
        let mut out = Table::new();
        for word in include_str!("../../data/ca/weapon-words.txt").split_whitespace() {
            let upper = word.to_uppercase();
            let first = format!("{}{}", &upper[..1], &word[1..]);
            for before in BEFORE {
                for after in AFTER {
                    for word in [word, &upper, &first] {
                        let name = format!("{before}{word}{after}");
                        out.entry(hash(&name)).or_insert(name);
                    }
                }
            }
        }
        out
    });
    known.get(&of).map(String::as_str)
}

pub fn clip(of: u32) -> Option<&'static str> {
    static KNOWN: OnceLock<Table> = OnceLock::new();
    let known = KNOWN.get_or_init(|| listed(include_str!("../../data/ca/clips.txt")));
    known.get(&of).map(String::as_str)
}

/// A valve's name, or its hash with a `v` before it.
pub fn valve(of: u32) -> String {
    static KNOWN: OnceLock<Table> = OnceLock::new();
    let known = KNOWN.get_or_init(|| listed(include_str!("../../data/ca/valves.txt")));
    known
        .get(&of)
        .cloned()
        .unwrap_or_else(|| format!("v{of:08x}"))
}

/// The bones of characters and clips: the hash, the name, and SOCOM II's bone it stands for.
pub const BONES: [(u32, &str, &str); 29] = [
    (0x89ED_856D, "skel_root", "body"),
    (0x7EE3_A92F, "hips", "hips"),
    (0x5E4C_DCAC, "spinelo", "spinelo"),
    (0xD343_BC9D, "spinehi", "spinehi"),
    (0x2011_D653, "neck", "neck"),
    (0xA7F3_F69C, "head", "head"),
    (0xFC45_C9E2, "headTop", "head"),
    (0x0886_299D, "headPiece", "head"),
    (0x14DD_7537, "headPiece2", "head"),
    (0xDBA8_0BB2, "body", "body"),
    (0xA36E_7E68, "rightCollar", "rscap"),
    (0x4578_0C10, "rightShoulder", "rbicep"),
    (0x9586_FDE0, "rightElbow", "rforearm"),
    (0x4C4B_FAA8, "rightWrist", "rforearm"),
    (0xF708_CF93, "rightHand", "rhand"),
    (0x5078_BD30, "leftCollar", "lscap"),
    (0x3577_BB50, "leftShoulder", "lbicep"),
    (0x3A34_EDF2, "leftElbow", "lforearm"),
    (0xE3F9_EABA, "leftWrist", "lforearm"),
    (0x4F03_913A, "leftHand", "lhand"),
    (0x0EE0_BC99, "rightThigh", "rthigh"),
    (0x7A12_CE1D, "rightKnee", "rcalf"),
    (0x19E5_B48F, "rightFoot", "rfoot"),
    (0xA152_AC8B, "leftThigh", "lthigh"),
    (0xC219_90B4, "leftKnee", "lcalf"),
    (0xA1EE_EA26, "leftFoot", "lfoot"),
    (0xBBD4_FAD5, "rifle", "rifle"),
    (0x799F_10C4, "rightToe", "rtoe"),
    (0xCF64_B6F3, "leftToe", "ltoe"),
];

pub fn bone(of: u32) -> String {
    match BONES.iter().find(|b| b.0 == of) {
        Some(b) => b.1.to_owned(),
        None => format!("bone_{of:08x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_have_names() {
        assert_eq!(hash("hips"), 0x7EE3_A92F);
        assert_eq!(bone(hash("hips")), "hips");
        assert_eq!(bone(1), "bone_00000001");
        assert_eq!(weapon(hash("wep_AK47_lo")), Some("wep_AK47_lo"));
        assert_eq!(clip(hash("seal_stand")), Some("seal_stand"));
        assert_eq!(valve(hash("POBJ1")), "POBJ1");
        assert_eq!(valve(0xAB), "v000000ab");
        // How the ends of the head are spelled is not known, only what they are.
        for (h, name, _) in BONES
            .into_iter()
            .filter(|b| !b.1.starts_with("head") || b.1 == "head")
        {
            assert_eq!(hash(name), h, "{name}");
        }
    }
}
