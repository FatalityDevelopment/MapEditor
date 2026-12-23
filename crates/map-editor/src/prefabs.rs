//! Prefabs: a group of placed props and clutter kept to be placed again, in this map or any other that has the models.
//! Each is a file `<name>.prefab.json`, with the places relative to the group's middle on the ground.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{
    Res,
    matrix::{Matrix, Vec3, compose, inverse, multiply},
    zipper::{
        geo::{At, Instance, Kind},
        package::Package,
    },
};

const ENDING: &str = ".prefab.json";

fn path(dir: &Path, name: &str) -> Res<PathBuf> {
    let fits = (1..=63).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " _.-".contains(c));
    if !fits {
        return Err("A prefab's name is up to 63 letters, digits, spaces, _, . and -.".into());
    }
    Ok(dir.join(format!("{name}{ENDING}")))
}

struct Item {
    clutter: bool,
    model: String,
    matrix: Matrix,
}

fn read(dir: &Path, name: &str) -> Res<Vec<Item>> {
    let path = path(dir, name)?;
    let text = std::fs::read(&path).map_err(|_| format!("There is no prefab {name}."))?;
    let bad = || format!("{} is not a prefab.", path.display());
    let v: Value = serde_json::from_slice(&text).map_err(|_| bad())?;
    let items = v["items"].as_array().ok_or_else(bad)?;
    items
        .iter()
        .map(|i| {
            let m: Vec<f32> = i["matrix"]
                .as_array()?
                .iter()
                .filter_map(|v| v.as_f64().map(|v| v as f32))
                .filter(|v| v.is_finite())
                .collect();
            Some(Item {
                clutter: match i["kind"].as_str()? {
                    "clutter" => true,
                    "reference" => false,
                    _ => return None,
                },
                model: i["model"].as_str()?.to_owned(),
                matrix: m.try_into().ok()?,
            })
        })
        .collect::<Option<_>>()
        .ok_or_else(bad)
}

fn models(items: &[Item]) -> Vec<&str> {
    let mut out: Vec<&str> = items.iter().map(|i| i.model.as_str()).collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn list(dir: &Path) -> Value {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let name = f.ok()?.file_name().into_string().ok()?;
            Some(name.strip_suffix(ENDING)?.to_owned())
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
        .into_iter()
        .map(|n| match read(dir, &n) {
            Ok(items) => json!({ "name": n, "items": items.len(), "models": models(&items) }),
            Err(e) => json!({ "name": n, "problem": e }),
        })
        .collect()
}

/// Keeps placed things as a prefab. `origin` is what they are placed by later, the middle of them on the ground
/// unless given.
pub fn save(
    dir: &Path,
    p: &Package,
    name: &str,
    at: &[At],
    origin: Option<Vec3>,
    replace: bool,
) -> Res<Value> {
    let path = path(dir, name)?;
    if path.exists() && !replace {
        return Err(format!("There is a prefab {name} already."));
    }
    let all = p.instances()?;
    let picked = at
        .iter()
        .map(|a| {
            all.iter()
                .find(|i| i.at == *a && matches!(i.kind, Kind::Reference | Kind::Clutter))
                .ok_or_else(|| format!("{a:?} is not a placed prop or clutter."))
        })
        .collect::<Res<Vec<&Instance>>>()?;
    if picked.is_empty() {
        return Err("Pick what goes in the prefab.".into());
    }
    let all_of = |k: usize| picked.iter().map(move |i| i.matrix[k]);
    let mean = |k| all_of(k).sum::<f32>() / picked.len() as f32;
    let origin =
        origin.unwrap_or_else(|| [mean(12), all_of(13).fold(f32::MAX, f32::min), mean(14)]);
    let to = inverse(&compose(origin, 0., 1.)).expect("a move");
    let items: Vec<Value> = picked
        .iter()
        .map(|i| {
            let m = multiply(&to, &i.matrix).map(|v| (v as f64 * 1e5).round() / 1e5);
            let kind = if i.kind == Kind::Clutter {
                "clutter"
            } else {
                "reference"
            };
            json!({ "kind": kind, "model": i.model, "matrix": m })
        })
        .collect();
    let v = json!({ "name": name, "items": items });
    let fail = |e: std::io::Error| format!("{} cannot be written: {e}", path.display());
    std::fs::create_dir_all(dir).map_err(fail)?;
    let text = serde_json::to_vec_pretty(&v).expect("plain JSON");
    std::fs::write(&path, text).map_err(fail)?;
    Ok(json!({ "name": name, "path": path, "items": picked.len(), "origin": origin }))
}

pub fn delete(dir: &Path, name: &str) -> Res<()> {
    std::fs::remove_file(path(dir, name)?).map_err(|_| format!("There is no prefab {name}."))
}

/// The edits that place a prefab, turned by `yaw` degrees.
pub fn edits(dir: &Path, name: &str, at: Vec3, yaw: f32) -> Res<Vec<Value>> {
    let to = compose(at, yaw, 1.);
    Ok(read(dir, name)?
        .iter()
        .map(|i| {
            let op = if i.clutter {
                "addClutter"
            } else {
                "placeInstance"
            };
            json!({ "op": op, "model": i.model, "matrix": multiply(&to, &i.matrix) })
        })
        .collect())
}
