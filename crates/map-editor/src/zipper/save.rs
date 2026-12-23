//! Writing an edited package: into its archive or a copy of it, into its loose files, or as a memory card pack, which
//! the game loads instead of its own files.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    Res,
    bytes::{align, put, put_u32, to_latin1},
    disc::{self, Disc, Patched},
    guest::Written,
    safe_file,
    store::{self, Content},
};

use super::{package::Package, zdb::Archive};

/// The package's archive with the files called `names` as they are now.
fn archive(p: &Package, names: &[String]) -> Res<Vec<u8>> {
    // From the file as it is now, so that what is not edited stays as it is.
    let read = store::read(&p.source)
        .map_err(|e| format!("{} cannot be read: {e}", p.source.display()))?;
    let mut archive = Archive::parse(&read)?;
    for name in names {
        let f = p.file(name)?;
        let at = archive
            .position(&f.path)
            .ok_or_else(|| format!("{} is no longer in the archive.", f.path))?;
        archive.replace(at, f.data.clone())?;
    }
    Ok(archive.to_bytes())
}

/// Writes the files called `names`; `to` is another archive, or folder, than the package's own. Returns the paths.
pub fn write(p: &Package, names: &[String], to: Option<&Path>) -> Res<Vec<PathBuf>> {
    let to = to.unwrap_or(&p.source);
    if store::split(to).is_some() {
        return Err(
            "A disc image is not written to. Save to a new disc image, which gets everything else from this one."
                .into(),
        );
    }
    if let Some(g) = &p.guest {
        let all = g.save(names)?;
        let alone = all.len() == 1 && !store::is_folder(to);
        let write = |w: &Written| {
            let path = match () {
                _ if to == p.source => w.source.clone(),
                _ if alone => to.to_owned(),
                _ => to.join(&w.place),
            };
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            safe_file::write_content(&path, &w.data, true)?;
            Ok(path)
        };
        return all.iter().map(write).collect();
    }
    if p.is_zdb {
        safe_file::write(to, &archive(p, names)?, true)?;
        return Ok(vec![to.to_owned()]);
    }
    names
        .iter()
        .map(|name| {
            let f = p.file(name)?;
            // A file of a map's folder can be in another folder, and have another name there.
            let own = Path::new(&f.path);
            let path = match &p.root {
                _ if to == p.source => own.to_owned(),
                Some(root) => to.join(own.strip_prefix(root).unwrap_or(own)),
                None => to.join(&f.name),
            };
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            safe_file::write(&path, &f.data, true)?;
            Ok(path)
        })
        .collect()
}

/// Writes `to`, a copy of the disc image `disc` with the files called `names` as they are in the package. `disc` can be
/// left out for a package that was opened from a disc image.
pub fn write_disc(p: &Package, names: &[String], disc: Option<&Path>, to: &Path) -> Res<Patched> {
    let own = store::split(&p.source);
    let from = disc.or(own.as_ref().map(|o| o.0.as_path()));
    let from =
        from.ok_or("Choose the disc image the package is from, which the copy is made of.")?;
    let on = store::disc(from).map_err(|e| e.to_string())?;
    let mut files: Vec<(String, Content)> = Vec::new();
    if let Some(g) = &p.guest {
        for w in g.save(names)? {
            files.push((place_on(&on, &w.source)?, w.data));
        }
    } else if p.is_zdb {
        let place = place_on(&on, &p.source)?;
        files.push((place, archive(p, names)?.into()));
    } else {
        for name in names {
            let f = p.file(name)?;
            let data = Content::Whole(f.data.clone());
            files.push((place_on(&on, Path::new(&f.path))?, data));
        }
    }
    disc::patch(from, to, &files)
}

/// Where a file is on a disc: where its name is once, or where its folder ends in the disc's.
fn place_on(disc: &Disc, path: &Path) -> Res<String> {
    let folder = path.parent().unwrap_or(path);
    let name = path.file_name().unwrap_or_default();
    let name = name.to_string_lossy().to_uppercase();
    let in_disc = |f: &&str| f.rsplit('/').next() == Some(&name);
    let all: Vec<&str> = disc.files.iter().map(|f| f.path.as_str()).collect();
    let all: Vec<&str> = all.into_iter().filter(in_disc).collect();
    let folder = format!("/{}", disc::plain(&folder.to_string_lossy()));
    let near = |f: &&&str| match f.rsplit_once('/') {
        Some((dir, _)) => folder.ends_with(&format!("/{dir}")),
        None => true,
    };
    match all[..] {
        [] => Err(format!("{name} is not on {}.", disc.path.display())),
        [one] => Ok(one.to_owned()),
        // The deepest: a file at the top is near to everything.
        _ => all.iter().filter(near).max_by_key(|f| f.len()).map(|f| (*f).to_owned()).ok_or_else(|| {
            format!(
                "{name} is on the disc in {} places ({}). Open it from the disc image to say which one it is.",
                all.len(),
                all[..all.len().min(6)].join(", ")
            )
        }),
    }
}

/// The path a file has in the game: its own in an archive; for a loose one, from the disc's `RUN` folder when it is in
/// one, else in the folder of the map it is named for.
fn game_path(p: &Package, path: &str, name: &str) -> String {
    if p.is_zdb {
        return path.to_owned();
    }
    let path = path.replace('/', "\\");
    if let Some(at) = path.to_uppercase().rfind("\\RUN\\") {
        return path[at + 1..].to_owned();
    }
    let folder = p.source.file_name().unwrap_or_default();
    format!(
        "RUN\\MP\\{}\\{name}",
        folder.to_string_lossy().to_uppercase()
    )
}

/// Writes a memory card pack `<NAME>.CDB` with the files called `names` into `dir`, and into `card`, a folder that is
/// a memory card, when given. Returns the paths.
pub fn write_pack(
    p: &Package,
    names: &[String],
    name: &str,
    dir: &Path,
    card: Option<&Path>,
) -> Res<Vec<PathBuf>> {
    if p.root.is_some() {
        return Err("Memory card packs are SOCOM II's; the first SOCOM does not load them.".into());
    }
    check_pack_name(name)?;
    let files = names
        .iter()
        .map(|n| {
            let f = p.file(n)?;
            Ok((game_path(p, &f.path, &f.name), f.data.clone()))
        })
        .collect::<Res<Vec<_>>>()?;
    write_files(files, name, dir, card)
}

/// What the game's loader wants of a pack's name.
pub fn check_pack_name(name: &str) -> Res<()> {
    let fits = (2..=7).contains(&name.len())
        && name.starts_with(['m', 'M'])
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !fits {
        return Err(
            "A pack's name starts with m and has at most 7 letters and digits, as the game's loader wants it."
                .into(),
        );
    }
    Ok(())
}

/// Writes files, each with its path in the game, as a pack; see [`write_pack`].
pub fn write_files(
    files: Vec<(String, Arc<[u8]>)>,
    name: &str,
    dir: &Path,
    card: Option<&Path>,
) -> Res<Vec<PathBuf>> {
    check_pack_name(name)?;
    let pack = memory_card_pack(files.iter().map(|(n, d)| (n.as_str(), &**d)))?;
    let name = name.to_uppercase();
    let mut to = vec![dir.join(format!("{name}.CDB"))];
    if let Some(card) = card {
        if !card.is_dir() {
            return Err(format!("{} is not a folder memory card.", card.display()));
        }
        to.push(
            card.join(format!("BASCUS-97275{name}"))
                .join(format!("{name}.CDB")),
        );
    }
    for path in &to {
        safe_file::write(path, &pack, false)?;
    }
    Ok(to)
}

/// A `.CDB` with these files, each its path in the game.
pub fn memory_card_pack<'a>(
    files: impl ExactSizeIterator<Item = (&'a str, &'a [u8])>,
) -> Res<Vec<u8>> {
    const FIRST: usize = 0xA0;
    const ENTRY: usize = 0x70;
    const SECTOR: usize = 0x800;
    let mut out = vec![0; align(FIRST + ENTRY * files.len(), SECTOR)];
    for (at, v) in [
        (0, 0x110),
        (4, 1),
        (0xC, 2),
        (0x98, files.len()),
        (0x9C, ENTRY),
    ] {
        put_u32(&mut out, at, v as u32);
    }
    for (i, (name, data)) in files.enumerate() {
        let name = to_latin1(name);
        if name.len() >= 0x40 {
            return Err(format!(
                "{} is too long a path for a pack.",
                String::from_utf8_lossy(&name)
            ));
        }
        let (at, offset) = (FIRST + ENTRY * i, out.len());
        put_u32(&mut out, at, ENTRY as u32);
        put(&mut out, at + 4, &name);
        put_u32(&mut out, at + 0x44, offset as u32);
        put_u32(&mut out, at + 0x48, data.len() as u32);
        out.extend_from_slice(data);
        out.resize(align(out.len(), SECTOR), 0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, session::Session};
    use serde_json::json;

    #[test]
    fn a_disc_gets_the_edits() {
        let dir = Folder::new("save-disc");
        let zdb = std::fs::read(dir.zdb()).unwrap();
        let iso = dir.0.join("game.iso");
        let name = dir
            .zdb()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_uppercase();
        let (a, b) = (format!("RUN/MP/A/{name}"), format!("RUN/MP/B/{name}"));
        let image = disc::sample::disc(&[(&a, zdb.clone()), (&b, zdb), ("X.TXT", vec![1])]);
        std::fs::write(&iso, image).unwrap();
        let mut s = Session::open(&iso.join(&b)).unwrap();
        let to = dir.0.join("new.iso");
        assert!(s.save_disc(None, &to).is_err());
        let edit = json!({ "op": "deleteClutter", "clutterIndex": 0 });
        s.edit(&edit).unwrap();
        assert!(s.save(None).unwrap_err().contains("disc image"));
        let done = s.save_disc(None, &to).unwrap();
        assert_eq!(done.files[0].0, b);
        let count = |path: &Path| {
            Session::open(path)
                .unwrap()
                .package
                .clutter()
                .unwrap()
                .len()
        };
        let before = count(&dir.zdb());
        assert_eq!(count(&to.join(&b)), before - 1);
        assert_eq!(count(&to.join(&a)), before);

        // From a folder the disc is said for, and which of two it is only when the folder tells.
        let mut s = Session::open(&dir.zdb()).unwrap();
        s.edit(&edit).unwrap();
        assert!(s.save_disc(None, &to).is_err());
        assert!(
            s.save_disc(Some(&iso), &to)
                .unwrap_err()
                .contains("2 places")
        );
        let own = dir.0.join("RUN/MP/A");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::copy(dir.zdb(), own.join(&name)).unwrap();
        let mut s = Session::open(&own.join(&name)).unwrap();
        s.edit(&edit).unwrap();
        assert_eq!(s.save_disc(Some(&iso), &to).unwrap().files[0].0, a);
    }
}
