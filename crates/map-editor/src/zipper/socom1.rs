//! A map of the first SOCOM as its disc has it: no archive, but the map's folder, and in it a `.ZED` that lists the
//! folders of the libraries it loads. The files are SOCOM II's under other names; here they get SOCOM II's.

use std::path::{Path, PathBuf};

use crate::{Res, store};

use super::zed::Zed;

pub struct Map {
    /// The folder `RUN` is in, which paths on a disc start from.
    pub root: PathBuf,
    /// Where each file is, and the name SOCOM II has for it.
    pub files: Vec<(PathBuf, String)>,
    /// The libraries it lists that are not there.
    pub missing: Vec<String>,
}

/// Whether nothing was read of an archive but zeros, as from a bad sector.
pub fn is_blank(d: &[u8]) -> bool {
    !d.is_empty() && d.iter().take(100).all(|b| *b == 0)
}

/// The libraries a map's own file lists, as it writes them: `//mp/mp1/clib`.
fn libraries(z: &Zed) -> Vec<String> {
    let at = z
        .nodes
        .iter()
        .position(|n| n.name.eq_ignore_ascii_case("assetlibs"));
    let Some(at) = at else { return Vec::new() };
    let named = z.nodes[at + 1..].iter().map(|n| n.name.clone());
    named
        .filter(|n| n.starts_with("//"))
        .take(z.nodes[at].children as usize)
        .collect()
}

/// The map in a folder, when it is one of the first SOCOM's: it holds `<FOLDER>.ZED`, and a folder `ASSETLIB`.
pub fn find(dir: &Path) -> Res<Option<Map>> {
    let fail = |e: std::io::Error| format!("{} cannot be read: {e}", dir.display());
    let Some(name) = dir.file_name() else {
        return Ok(None);
    };
    let own = format!("{}.ZED", name.to_string_lossy());
    let items = store::list(dir).map_err(fail)?;
    let has = |name: &str, folder| {
        items
            .iter()
            .find(|i| i.is_folder == folder && i.name.eq_ignore_ascii_case(name))
    };
    let (Some(own), Some(_)) = (has(&own, false), has("ASSETLIB", true)) else {
        return Ok(None);
    };
    let path = dir.join(&own.name);
    let data = store::read(&path).map_err(fail)?;
    let damaged = |why: &str| {
        format!(
            "{} {why}: this copy of the disc may be damaged.",
            path.display()
        )
    };
    if is_blank(&data) {
        return Err(damaged("is blank"));
    }
    let list =
        libraries(&Zed::parse(&data).map_err(|e| damaged(&format!("cannot be read ({e})")))?);
    if list.is_empty() {
        return Ok(None);
    }
    let run = dir
        .ancestors()
        .find(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("RUN")))
        .or(dir.ancestors().nth(2))
        .unwrap_or(dir);
    let mut out = Map {
        root: run.parent().unwrap_or(run).to_owned(),
        files: Vec::new(),
        missing: Vec::new(),
    };
    let mut add = |path: PathBuf, name: String| {
        // The first of two with a name is the one that counts.
        if !out.files.iter().any(|f| f.1.eq_ignore_ascii_case(&name)) {
            out.files.push((path, name));
        }
    };
    for i in items.iter().filter(|i| !i.is_folder) {
        add(dir.join(&i.name), i.name.clone());
    }
    for lib in list {
        let folder = folder_of(run, &lib);
        let Some(files) = folder.and_then(|f| Some((store::list(&f).ok()?, f))) else {
            out.missing.push(lib);
            continue;
        };
        for (path, name) in named(&files.0, &files.1) {
            add(path, name);
        }
    }
    Ok(Some(out))
}

/// A library's folder, as the disc spells it.
fn folder_of(run: &Path, lib: &str) -> Option<PathBuf> {
    let mut at = run.to_owned();
    for part in lib.split('/').filter(|p| !p.is_empty()) {
        let all = store::list(&at).ok()?;
        let real = all
            .iter()
            .find(|i| i.is_folder && i.name.eq_ignore_ascii_case(part))?;
        at.push(&real.name);
    }
    Some(at)
}

/// A library's files with SOCOM II's names: `MODELS.ZAR` has the shapes, and `<NS>_MDL.ZED` what defines them.
fn named(files: &[store::Item], dir: &Path) -> Vec<(PathBuf, String)> {
    let files = files.iter().filter(|i| !i.is_folder);
    let names: Vec<String> = files.map(|i| i.name.clone()).collect();
    let namespace = names.iter().find_map(|n| {
        let n = n.to_uppercase();
        let ends = ["_MDL.ZED", "_TXR.ZED", "_PAL.ZED"];
        let found = ends.iter().find_map(|e| n.strip_suffix(e))?;
        (!found.is_empty()).then(|| found.to_owned())
    });
    names
        .into_iter()
        .map(|n| {
            let path = dir.join(&n);
            let name = match &namespace {
                Some(ns) if n.eq_ignore_ascii_case("MODELS.ZAR") => format!("{ns}_MDL.ZED"),
                Some(ns) if n.eq_ignore_ascii_case(&format!("{ns}_MDL.ZED")) => {
                    format!("{ns}_GEO.ZED")
                }
                _ => n,
            };
            (path, name)
        })
        .collect()
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use super::*;
    use crate::fixture;

    /// Writes the sample map the way the first SOCOM has it, and answers its folder.
    pub fn write(root: &Path) -> PathBuf {
        let dir = root.join("RUN").join("MP").join("TST");
        let own = dir.join("ASSETLIB").join("TST");
        std::fs::create_dir_all(&own).unwrap();
        let mut z = Zed::default();
        z.push("assetlibs", vec![], 2);
        z.push("//mp/tst/assetlib/tst", vec![], 0);
        z.push("//common/assetlib/font", vec![], 0);
        z.root_value = 1;
        std::fs::write(dir.join("TST.ZED"), z.to_bytes()).unwrap();
        for (name, data) in fixture::files() {
            let to = match name {
                "TST_GEO.ZED" => own.join("TST_MDL.ZED"),
                "TST_MDL.ZED" => own.join("MODELS.ZAR"),
                "TST_TXR.ZED" | "TST_PAL.ZED" => own.join(name),
                "CLUTTER.ZAR" => dir.join(name),
                _ => continue,
            };
            std::fs::write(to, data).unwrap();
        }
        dir
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{fixture::Folder, session::Session};

    #[test]
    fn the_first_games_folders_are_a_map() {
        let dir = Folder::new("socom1");
        let map = sample::write(&dir.0);
        let mut s = Session::open(&map).unwrap();
        assert_eq!(s.package.missing, ["//common/assetlib/font"]);
        assert_eq!(s.package.instances().unwrap().len(), 5);
        assert!(s.package.texture("wood.tif", None).is_ok());
        let crate::zipper::geo::At::Geo(node) = s.package.instances().unwrap()[1].at else {
            panic!("the scene places it")
        };
        let to = json!({ "op": "moveInstance", "geoIndex": node, "position": [1, 2, 3] });
        s.edit(&to).unwrap();
        let pack = s.save_pack("mtest", &dir.0, None);
        assert!(pack.unwrap_err().contains("SOCOM II"));
        // A copy has the changed files where the disc has them.
        let copy = dir.0.join("copy");
        let there = "RUN/MP/TST/ASSETLIB/TST/TST_MDL.ZED";
        assert_eq!(s.save(Some(&copy)).unwrap(), [copy.join(there)]);
        assert_eq!(s.save(None).unwrap(), [dir.0.join(there)]);
        assert_eq!(
            std::fs::read(copy.join(there)).unwrap(),
            std::fs::read(dir.0.join(there)).unwrap()
        );
        std::fs::write(map.join("TST.ZED"), [0; 200]).unwrap();
        assert!(Session::open(&map).err().unwrap().contains("damaged"));
    }
}
