//! Unsaved edits kept beside the packages, for when the editor ends before they are saved: the files that were edited, in
//! one file a package, to be put back when the package is opened again.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{Res, safe_file, session::Session};

const MAGIC: &[u8; 8] = b"CDSKEPT1";

/// A number that is another for other bytes (FNV-1a).
fn digest(bytes: &[u8]) -> u64 {
    let step = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, step)
}

/// Where the edits of the package at `source` are kept in `dir`. Packages of one name in several folders have a file each.
pub fn file_of(dir: &Path, source: &Path) -> PathBuf {
    let full = std::path::absolute(source).unwrap_or_else(|_| source.to_owned());
    let full = full.to_string_lossy().to_uppercase();
    let name = source.file_stem().unwrap_or_default().to_string_lossy();
    dir.join(format!("{name}-{:016x}.edits", digest(full.as_bytes())))
}

/// Writes the files of a session with unsaved edits to their place in `dir`.
pub fn write(s: &Session, dir: &Path) -> Res<PathBuf> {
    let (mut files, mut data) = (Vec::new(), Vec::new());
    for name in s.dirty() {
        let now = s.package.bytes(&name);
        let (Some(now), Some(was)) = (now, s.on_disk(&name)) else {
            return Err(format!("{name} is not in the package any more."));
        };
        // Told as text: a number in JSON does not hold as many digits everywhere.
        files.push(json!({ "name": name, "size": now.len(), "of": digest(was).to_string() }));
        data.extend_from_slice(&now);
    }
    let head = json!({ "package": s.path(), "files": files }).to_string();
    let mut out = MAGIC.to_vec();
    out.extend((head.len() as u32).to_le_bytes());
    out.extend(head.as_bytes());
    out.extend(data);
    let path = file_of(dir, s.path());
    safe_file::write(&path, &out, false)?;
    Ok(path)
}

/// The files that are kept: their names, what they were edited from, and their bytes.
fn parse(d: &[u8]) -> Option<Vec<(String, u64, &[u8])>> {
    let rest = d.strip_prefix(MAGIC)?;
    let (len, rest) = rest.split_first_chunk::<4>()?;
    let (head, mut rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
    let head: Value = serde_json::from_slice(head).ok()?;
    let mut out = Vec::new();
    for f in head["files"].as_array()? {
        let (own, after) = rest.split_at_checked(f["size"].as_u64()? as usize)?;
        out.push((
            f["name"].as_str()?.to_owned(),
            f["of"].as_str()?.parse().ok()?,
            own,
        ));
        rest = after;
    }
    Some(out)
}

/// Puts the edits kept at `path` back in the package they are of, as one step that can be undone. The package has to
/// be as it was when they were made.
pub fn restore(s: &mut Session, path: &Path) -> Res<()> {
    let d = std::fs::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    let kept = parse(&d).ok_or_else(|| format!("{} is damaged.", path.display()))?;
    let mut changed = Vec::new();
    for (name, of, data) in kept {
        let now: Option<Arc<[u8]>> = s.package.bytes(&name);
        if now.is_none_or(|now| digest(&now) != of) {
            return Err(format!(
                "{name} is not as it was when these edits were made, so they cannot be put back. They stay in {}.",
                path.display()
            ));
        }
        changed.push((name, data.to_vec()));
    }
    if changed.is_empty() {
        return Err(format!("There are no edits in {}.", path.display()));
    }
    s.change("Restore Unsaved Edits".into(), changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    fn is_same(a: &Session, b: &Session) -> bool {
        let names = a.dirty();
        let same = |n: &String| a.package.bytes(n) == b.package.bytes(n);
        names == b.dirty() && !names.is_empty() && names.iter().all(same)
    }

    #[test]
    fn edits_are_kept_and_put_back() {
        let dir = Folder::new("recovery");
        for path in [dir.zdb(), dir.loose()] {
            let mut s = Session::open(&path).unwrap();
            let op = json!({ "op": "movePoint", "name": "Alpha1", "position": [500, 0, 500] });
            s.edit(&op).unwrap();
            let kept = write(&s, &dir.0.join("kept")).unwrap();
            assert_eq!(kept, file_of(&dir.0.join("kept"), &path));

            let mut again = Session::open(&path).unwrap();
            restore(&mut again, &kept).unwrap();
            assert!(is_same(&s, &again));
            // They are edits already.
            assert!(
                restore(&mut again, &kept)
                    .unwrap_err()
                    .contains("not as it was")
            );
            again.undo().unwrap();
            assert!(again.dirty().is_empty());

            let d = std::fs::read(&kept).unwrap();
            std::fs::write(&kept, &d[..d.len() - 1]).unwrap();
            assert!(restore(&mut again, &kept).unwrap_err().contains("damaged"));
        }
        let kept = dir.0.join("kept");
        assert_ne!(
            file_of(&kept, &dir.zdb()),
            file_of(&kept, &dir.0.join("other/M51.ZDB"))
        );
    }

    #[test]
    fn edits_of_another_game_are_kept_too() {
        let dir = Folder::new("recovery-gta");
        let iso = dir.0.join("game.iso");
        std::fs::write(
            &iso,
            crate::disc::sample::disc(&crate::gta::sample::files()),
        )
        .unwrap();
        let mut s = Session::open(&iso).unwrap();
        let all = s.package.instances().unwrap();
        let one = all.iter().find(|i| i.path.ends_with("LAE:0")).unwrap();
        let (key, index) = one.at.key();
        let op = json!({ "op": "moveInstance", key: index, "position": [2490, 10, 1700] });
        s.edit(&op).unwrap();
        let kept = write(&s, &dir.0).unwrap();
        let mut again = Session::open(&iso).unwrap();
        restore(&mut again, &kept).unwrap();
        assert!(is_same(&s, &again));
    }
}
