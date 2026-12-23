//! What edits do to characters, their clips and the package's effects, and the presets of such edits.
//!
//! A character has a second mesh with less detail for when it is far away. Edits of one do the same to the other
//! when it is there.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::{
    Res,
    mesh::decimate,
    models::{Made, mesh_of, transform},
    ops::{list, model_of, number, numbers, text},
    zipper::{
        character::{self, Growth, Only, Report, Weights},
        edits::Changed,
        effects::{self, Effect},
        mission::Shared,
        motion::{self, Clip, Library},
        package::{Model, Package},
        rdr, vertices,
    },
};

/// The edits only for models without bones, each with the one a character has for the same.
const STATIC: [(&str, &str); 13] = [
    ("setVertices", "transformCharacter"),
    ("transformVertices", "transformCharacter"),
    ("addMesh", "addCharacterMesh"),
    ("deleteFaces", "removeCharacterSection"),
    ("hideVisual", "removeCharacterSection"),
    ("flipFaces", ""),
    ("duplicateFaces", ""),
    ("extrudeFaces", ""),
    ("tintVertexColors", ""),
    ("bakeLighting", ""),
    ("bakeOcclusion", ""),
    ("newProp", ""),
    ("fitBounds", ""),
];

/// Refuses an edit that would write a character as if it had no bones.
pub fn guard(p: &Package, op: &Value) -> Res<()> {
    let name = op["op"].as_str().unwrap_or_default();
    let Some((_, instead)) = STATIC.iter().find(|s| s.0 == name) else {
        return Ok(());
    };
    let of =
        json!({ "archive": op["archive"], "model": op.get("model").unwrap_or(&op["template"]) });
    let Ok(m) = model_of(p, &of) else {
        return Ok(());
    };
    if !character::is_character(p, m) {
        return Ok(());
    }
    let hint = match *instead {
        "" => String::new(),
        other => format!(" Use {other}."),
    };
    Err(format!(
        "{} is a character with bones, which {name} is not for.{hint}",
        m.name
    ))
}

fn person<'a>(p: &'a Package, op: &Value) -> Res<&'a Model> {
    let m = model_of(p, op)?;
    if character::is_character(p, m) {
        Ok(m)
    } else {
        Err(format!("{} is not a character with bones.", m.name))
    }
}

/// The same character with less detail, unless `lowDetail` is false.
fn low<'a>(p: &'a Package, m: &Model, op: &Value) -> Option<&'a Model> {
    if op["lowDetail"] == false {
        return None;
    }
    let low = p.model(&m.archive, &character::low_name(&m.name))?;
    character::is_character(p, low).then_some(low)
}

/// Makes the edit on the character, then on the one with less detail. What fails on that only is told.
fn both<T>(
    p: &Package,
    m: &Model,
    op: &Value,
    make: impl Fn(&Package, &Model, bool) -> Res<(Changed, T)>,
) -> Res<(Changed, T, Value)> {
    let (mut changed, answer) = make(p, m, false)?;
    let Some(other) = low(p, m, op) else {
        return Ok((changed, answer, Value::Null));
    };
    let mut q = p.clone();
    for (name, data) in &changed {
        q.replace(name, data.clone().into())?;
    }
    let told = match make(&q, other, true) {
        Ok((more, _)) => {
            for (name, data) in more {
                match changed.iter_mut().find(|c| c.0 == name) {
                    Some(c) => c.1 = data,
                    None => changed.push((name, data)),
                }
            }
            json!({ "model": other.name })
        }
        Err(e) => json!({ "model": other.name, "problem": e }),
    };
    Ok((changed, answer, told))
}

pub fn report_json(r: &Report) -> Value {
    json!({
        "moved": r.moved, "stretch": r.stretch, "fold": r.fold, "badWeights": r.bad_weights,
        "addedTextures": r.textures, "addedVertices": r.added, "gap": r.gap,
        "bodyTriangles": r.body_triangles, "addedTriangles": r.added_triangles, "warnings": r.warnings,
        "worst": r.spots.iter().map(|s| json!({
            "bone": s.bone, "ratio": s.ratio, "position": s.at,
        })).collect::<Vec<_>>(),
    })
}

/// A character against what it is in another state of the package, for an AI.
pub fn check(before: &Package, after: &Package, op: &Value) -> Res<Report> {
    let m = person(after, op)?;
    let new = after.mesh(m)?;
    let old = before.model(&m.archive, &m.name);
    let old = old.map(|m| before.mesh(m)).transpose()?;
    let mut r = character::check(old.as_ref().unwrap_or(&new), &new);
    let ns = after.texture_namespace(&m.namespace);
    let mut names: Vec<&str> = new.iter().filter_map(|c| c.texture.as_deref()).collect();
    names.sort_unstable();
    names.dedup();
    for n in names {
        if after.texture(n, ns).is_err() {
            r.warnings.push(format!("The package has no texture {n}."));
        }
    }
    Ok(r)
}

fn checked(p: &Package, m: &Model, changed: &Changed, mut answer: Value, low: Value) -> Res<Value> {
    let mut q = p.clone();
    for (name, data) in changed {
        q.replace(name, data.clone().into())?;
    }
    let of = json!({ "archive": m.archive, "model": m.name });
    answer["check"] = report_json(&check(p, &q, &of)?);
    if !low.is_null() {
        answer["lowDetail"] = low;
    }
    Ok(answer)
}

fn only(op: &Value) -> Res<Only> {
    let bones = list(op, "bones", |v| v.as_str().map(str::to_owned))?;
    Ok(Only {
        bones: (!bones.is_empty()).then_some(bones),
        texture: op["texture"].as_str().map(str::to_owned),
        section: op["section"].as_u64().map(|v| v as usize),
    })
}

fn add_mesh(p: &Package, op: &Value) -> Made {
    let m = person(p, op)?;
    let (bone, texture) = (op["bone"].as_str(), text(op, "texture")?);
    if !p.has_texture(texture) {
        return Err(format!("The package has no texture {texture}."));
    }
    let mut mesh = mesh_of(op)?;
    let mut answer = json!({});
    let c = &op["conform"];
    if *c == true || c.is_object() {
        let offset = number(c, "offset")?.unwrap_or(0.06);
        let reach = number(c, "reach")?.unwrap_or(0.5);
        let (fitted, moved, most) = character::conform(p, m, &mesh, offset, reach)?;
        mesh = fitted;
        answer["conformed"] = json!({ "moved": moved, "most": most });
    }
    let ratio = number(op, "lowDetail").unwrap_or(None).unwrap_or(0.5);
    let less = || decimate::simplify(&mesh, ratio.clamp(0.05, 1.));
    let (changed, added, low) = both(p, m, op, |p, m, is_low| {
        let own = is_low.then(less);
        let a = character::add_mesh(p, m, bone, texture, own.as_ref().unwrap_or(&mesh))?;
        Ok((a.changed, (a.bones, a.groups)))
    })?;
    let count = mesh.triangles.len();
    answer["vertices"] = mesh.positions.len().into();
    answer["triangles"] = count.into();
    answer["bones"] = added.0.into();
    answer["groups"] = added.1.into();
    let answer = checked(p, m, &changed, answer, low)?;
    let label = format!("Add {count} triangles to {}", m.name);
    Ok((label, changed, answer))
}

fn growth(v: &Value) -> Res<Growth> {
    if let Some(n) = v.as_f64() {
        let scale = n as f32;
        return Ok(Growth {
            scale,
            thickness: 1.,
            length: 1.,
        });
    }
    if !v.is_object() {
        return Err("\"bones\" is {name: number | {scale?, thickness?, length?}}.".into());
    }
    Ok(Growth {
        scale: number(v, "scale")?.unwrap_or(1.),
        thickness: number(v, "thickness")?.unwrap_or(1.),
        length: number(v, "length")?.unwrap_or(1.),
    })
}

fn clip_name(op: &Value) -> Res<&str> {
    text(op, "name").map(str::trim)
}

/// The package's own clip an edit is on.
fn own_clip<'a>(p: &Package, op: &'a Value) -> Res<(&'a str, Clip)> {
    let name = clip_name(op)?;
    let (clip, _) = motion::find(p, &Library::default(), name, Some(true))?;
    Ok((name, clip))
}

/// Sets a clip's length, by `frames` and `duration`.
fn timed(clip: &mut Clip, op: &Value) -> Res<()> {
    if !op["frames"].is_null() {
        let frames = op["frames"].as_u64();
        clip.resample(frames.ok_or("\"frames\" is a whole number.")? as usize)?;
    }
    if let Some(s) = number(op, "duration")? {
        if !(s > 0. && s <= 600.) {
            return Err("\"duration\" is more than 0 and at most 600 seconds.".into());
        }
        clip.seconds = s;
    }
    Ok(())
}

/// Sets all of a bone's places or turns: one, or as many as the clip has frames.
fn keys<const N: usize>(
    v: &Value,
    key: &str,
    count: usize,
    mut set: impl FnMut(Option<usize>, [f32; N]) -> Res<()>,
) -> Res<()> {
    let wrong = || format!("\"{key}\" has 1 or {count} keys of {N} numbers.");
    if v[key].is_null() {
        return Ok(());
    }
    let all = v[key].as_array().ok_or_else(wrong)?;
    if all.len() != 1 && all.len() != count {
        return Err(wrong());
    }
    for (i, k) in all.iter().enumerate() {
        let k = json!({ "key": k });
        let k = numbers(&k, "key").ok().flatten().ok_or_else(wrong)?;
        set((all.len() > 1).then_some(i), k)?;
    }
    Ok(())
}

fn track(clip: &Clip, bone: &str) -> Res<usize> {
    let is = |t: &motion::Track| t.name().eq_ignore_ascii_case(bone);
    let at = clip.tracks.iter().position(is);
    at.ok_or_else(|| format!("The clip has no bone {bone}."))
}

/// Makes an edit of a character, a clip or an effect; none when it is not one.
pub fn make(p: &Package, op: &Value) -> Option<Made> {
    let none = || json!({});
    let made = || -> Made {
        match op["op"].as_str().unwrap_or_default() {
            "addCharacterMesh" => add_mesh(p, op),
            "scaleBones" => {
                let m = person(p, op)?;
                let all = op["bones"].as_object().filter(|b| !b.is_empty());
                let all = all.ok_or("This edit needs \"bones\", {name: number}.")?;
                let bones: Vec<_> = all
                    .iter()
                    .map(|(n, v)| Ok((n.clone(), growth(v)?)))
                    .collect::<Res<_>>()?;
                let (changed, parts, low) =
                    both(p, m, op, |p, m, _| character::grow(p, m, &bones))?;
                let answer = checked(p, m, &changed, json!({ "parts": parts }), low)?;
                Ok((format!("Reshape {}", m.name), changed, answer))
            }
            "transformCharacter" => {
                let (m, only) = (person(p, op)?, only(op)?);
                let by = transform(op, || character::middle(p, m, &only))?;
                let (changed, count, low) =
                    both(p, m, op, |p, m, _| character::transform(p, m, &by, &only))?;
                let answer = checked(p, m, &changed, json!({ "vertices": count }), low)?;
                Ok((format!("Move parts of {}", m.name), changed, answer))
            }
            "removeCharacterSection" => {
                let (m, only) = (person(p, op)?, only(op)?);
                let (changed, gone) = character::remove_sections(p, m, &only)?;
                let label = format!("Take a part off {}", m.name);
                Ok((label, changed, json!({ "removedSections": gone })))
            }
            "setSkinWeights" => {
                let m = person(p, op)?;
                let all = list(op, "vertices", |v| {
                    let weights = v["weights"].as_object()?.iter();
                    let weights = weights.map(|(n, w)| Some((n.clone(), w.as_f64()? as f32)));
                    Some(Weights {
                        group: v["group"].as_u64()? as usize,
                        vertex: v["vertex"].as_u64()? as usize,
                        weights: weights.collect::<Option<_>>()?,
                    })
                })?;
                if all.is_empty() {
                    return Err(
                        "This edit needs \"vertices\", [{group, vertex, weights: {bone: number}}]."
                            .into(),
                    );
                }
                let w = character::set_weights(p, m, &all)?;
                let answer =
                    json!({ "vertices": w.vertices, "dropped": w.dropped, "bones": w.bones });
                let label = format!("Weigh {} vertices of {}", w.vertices, m.name);
                Ok((label, w.changed, answer))
            }
            "retexture" => {
                let m = model_of(p, op)?;
                let (from, to) = (text(op, "from")?, text(op, "to")?);
                let with = match character::is_character(p, m) {
                    true => character::retexture,
                    false => vertices::retexture,
                };
                let changed = with(p, m, from, to, op["visual"].as_str())?;
                let label = format!("Draw {} with {to} for {from}", m.name);
                Ok((label, changed, none()))
            }
            "addAnimation" => {
                let name = clip_name(op)?;
                let from = op["from"].as_str().unwrap_or("seal_stand");
                let own = match op["fromSource"].as_str() {
                    None => None,
                    Some("package") => Some(true),
                    Some("shared") => Some(false),
                    Some(_) => return Err("\"fromSource\" is package or shared.".into()),
                };
                let (mut clip, _) = motion::find(p, &Library::of(p), from, own)?;
                timed(&mut clip, op)?;
                let changed = motion::add(p, name, &clip, op["after"].as_str())?;
                let answer = json!({
                    "name": name, "from": from, "frames": clip.intervals, "duration": clip.seconds,
                });
                Ok((format!("Add clip {name}"), changed, answer))
            }
            "deleteAnimation" => {
                let name = clip_name(op)?;
                Ok((
                    format!("Delete clip {name}"),
                    motion::delete(p, name)?,
                    none(),
                ))
            }
            "renameAnimation" => {
                let (name, new) = (clip_name(op)?, text(op, "newName")?.trim());
                let label = format!("Rename clip {name} to {new}");
                Ok((label, motion::rename(p, name, new)?, none()))
            }
            "setAnimation" => {
                let (name, mut clip) = own_clip(p, op)?;
                timed(&mut clip, op)?;
                let count = clip.samples();
                for b in op["bones"].as_array().into_iter().flatten() {
                    let at = track(&clip, text(b, "name")?)?;
                    let t = &mut clip.tracks[at];
                    keys(b, "positions", count, |f, v| t.set_place(f, count, v))?;
                    keys(b, "rotations", count, |f, v| {
                        t.set_turn(f, count, v);
                        Ok(())
                    })?;
                }
                let answer = json!({ "frames": clip.intervals, "duration": clip.seconds });
                let changed = motion::replace(p, name, &clip)?;
                Ok((format!("Change clip {name}"), changed, answer))
            }
            "setAnimationKey" => {
                let (name, mut clip) = own_clip(p, op)?;
                let (bone, count) = (text(op, "bone")?, clip.samples());
                let at = track(&clip, bone)?;
                let frame = match op["allFrames"] == true {
                    true => None,
                    false => {
                        let f = op["frame"].as_u64().map(|f| f as usize);
                        let f = f.filter(|f| *f < count);
                        Some(f.ok_or_else(|| {
                            format!("\"frame\" is a number from 0 to {}.", count - 1)
                        })?)
                    }
                };
                let (place, turn) = (numbers(op, "position")?, numbers(op, "rotation")?);
                if place.is_none() && turn.is_none() {
                    return Err("This edit needs \"position\" or \"rotation\".".into());
                }
                let t = &mut clip.tracks[at];
                if let Some(v) = place {
                    t.set_place(frame, count, v)?;
                }
                if let Some(q) = turn {
                    t.set_turn(frame, count, q);
                }
                let label = match frame {
                    Some(f) => format!("Pose {bone} at frame {f} of {name}"),
                    None => format!("Pose {bone} in all of {name}"),
                };
                Ok((label, motion::replace(p, name, &clip)?, none()))
            }
            "setEffectField" => {
                let (effect, field) = (text(op, "effect")?, text(op, "field")?);
                let at = crate::ops::index(op, "offset")?;
                let changed = effects::set(p, effect, at, field, &op["value"])?;
                Ok((format!("Set {field} of {effect}"), changed, none()))
            }
            _ => Err(String::new()),
        }
    };
    match made() {
        Err(e) if e.is_empty() => None,
        made => Some(made),
    }
}

/// What an effect a clip starts does to what is worn: the objects it shows and those it hides.
#[derive(Clone, Default, Debug)]
pub struct Cue {
    pub effect: String,
    pub time: f32,
    pub shows: Vec<String>,
    pub hides: Vec<String>,
}

/// The effects the game starts while a clip plays, by when.
pub fn cues(shared: &Shared, effects: &[Effect], clip: &str) -> Vec<Cue> {
    let is = |m: &&rdr::Motion| m.name.eq_ignore_ascii_case(clip);
    let all = shared.motions.iter().find(is).map(|m| &m.callbacks);
    let mut out: Vec<Cue> = all
        .into_iter()
        .flatten()
        .map(|(effect, time)| {
            let mut cue = Cue {
                effect: effect.clone(),
                time: *time,
                ..Cue::default()
            };
            let found = effects::find(effects, effect);
            for (object, on) in found.iter().flat_map(|e| e.switches()) {
                let list = if on { &mut cue.shows } else { &mut cue.hides };
                list.push(object.to_owned());
            }
            cue
        })
        .collect();
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

/// A clip with its keys and how the game plays it, for an AI.
pub fn clip_json(p: &Package, name: &str, source: Option<&str>) -> Res<Value> {
    let (clip, own) = motion::find(p, &Library::of(p), name, source.map(|s| s == "package"))?;
    let mut out = motion::json(name, own, &clip);
    let shared = Shared::of(p);
    let row = shared
        .motions
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name));
    if let Some(m) = row {
        let effects = effects::of(p).unwrap_or_default();
        let values: Map<String, Value> = m
            .values
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        let cues = cues(&shared, &effects, name);
        let cues = cues.iter().map(
            |c| json!({ "effect": c.effect, "time": c.time, "shows": c.shows, "hides": c.hides }),
        );
        out["motion"] = json!({
            "flags": m.flags, "values": values, "callbacks": cues.collect::<Vec<_>>(),
        });
    }
    Ok(out)
}

/// What a weapon plays when it is fired, for an AI.
pub fn weapon_effects(p: &Package, name: &str) -> Res<Value> {
    let shared = Shared::of(p);
    if shared.weapons.is_empty() {
        return Err(
            "There is no ZWEAPON.ZAR in the map's folder or the two above it, which has the weapons."
                .into(),
        );
    }
    let is =
        |w: &&rdr::Weapon| w.model.eq_ignore_ascii_case(name) || w.name.eq_ignore_ascii_case(name);
    let w = shared.weapons.iter().find(is);
    let w = w.ok_or_else(|| format!("The game has no weapon {name}."))?;
    let effects = effects::of(p).unwrap_or_default();
    let fields = w.fields.iter().map(|(k, v)| (k.clone(), v.json()));
    Ok(json!({
        "weapon": { "name": w.name, "model": w.model, "fields": fields.collect::<Map<_, _>>() },
        "effect": (!w.fire.is_empty()).then(|| effects::tree(p, &effects, &w.fire, 0)),
    }))
}

/// A character's bones, as edits name them, for an AI.
pub fn skeleton_json(p: &Package, m: &Model) -> Value {
    if !character::is_character(p, m) {
        return Value::Null;
    }
    let Ok(s) = character::skeleton(p, m) else {
        return Value::Null;
    };
    let bones = s.bones.iter().filter(|b| b.id.is_some());
    bones
        .map(|b| {
            json!({
                "name": b.name, "parent": b.parent.map(|p| &s.bones[p].name),
                "position": crate::matrix::position_of(&b.world),
            })
        })
        .collect()
}

// -- presets

const ENDING: &str = ".json";

/// The presets that come with the editor.
const SHIPPED: [&str; 4] = [
    include_str!("../data/characters/Heavy build.json"),
    include_str!("../data/characters/Lean build.json"),
    include_str!("../data/characters/Plate carrier.json"),
    include_str!("../data/characters/Rucksack.json"),
];

/// What a preset may hold: edits of one character and of textures.
const PRESET_OPS: [&str; 9] = [
    "addTexture",
    "replaceTexture",
    "paintTexture",
    "retexture",
    "scaleBones",
    "transformCharacter",
    "addCharacterMesh",
    "removeCharacterSection",
    "setSkinWeights",
];

fn preset_path(dir: &Path, name: &str) -> Res<PathBuf> {
    let plain = |c: char| c.is_ascii_alphanumeric() || " _.-".contains(c);
    let fits = (1..=63).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(plain);
    if fits {
        Ok(dir.join(format!("{name}{ENDING}")))
    } else {
        Err("A preset's name is up to 63 letters, digits, spaces, _, . and -.".into())
    }
}

fn check_ops(v: &Value) -> Res<&Vec<Value>> {
    let ops = v.as_array().filter(|o| !o.is_empty());
    let ops = ops.ok_or("A preset needs \"ops\", a list of edits.")?;
    for op in ops {
        let name = op["op"].as_str().unwrap_or_default();
        if !PRESET_OPS.contains(&name) {
            return Err(format!(
                "A preset cannot hold \"{name}\", only {}.",
                PRESET_OPS.join(", ")
            ));
        }
    }
    Ok(ops)
}

/// The saved presets, then the shipped ones there is no saved one of the same name for.
fn presets(dir: Option<&Path>) -> Vec<(Value, bool)> {
    let files = dir.and_then(|d| std::fs::read_dir(d).ok());
    let mut out: Vec<(Value, bool)> = files
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let path = f.ok()?.path();
            let name = path.file_name()?.to_str()?.strip_suffix(ENDING)?.to_owned();
            let mut v: Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            check_ops(&v["ops"]).ok()?;
            v["name"] = name.into();
            Some((v, false))
        })
        .collect();
    for text in SHIPPED {
        let v: Value = serde_json::from_str(text).expect("a shipped preset is JSON");
        let same = |o: &(Value, bool)| o.0["name"] == v["name"];
        if !out.iter().any(same) {
            out.push((v, true));
        }
    }
    out.sort_by_key(|(v, _)| v["name"].as_str().unwrap_or_default().to_lowercase());
    out
}

pub fn preset(dir: Option<&Path>, name: &str) -> Res<Value> {
    let is = |v: &Value| {
        v["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    let all = presets(dir).into_iter();
    all.map(|(v, _)| v)
        .find(is)
        .ok_or_else(|| format!("There is no preset {name}."))
}

pub fn list_presets(dir: Option<&Path>) -> Value {
    let all = presets(dir).into_iter();
    all.map(|(v, shipped)| {
        let ops = v["ops"].as_array().into_iter().flatten();
        json!({
            "name": v["name"], "description": v["description"], "shipped": shipped,
            "ops": ops.map(|o| o["op"].clone()).collect::<Vec<_>>(),
        })
    })
    .collect()
}

/// Keeps edits of a character to be made on others.
pub fn save_preset(
    dir: &Path,
    name: &str,
    description: Option<&str>,
    ops: &Value,
    replace: bool,
) -> Res<PathBuf> {
    let path = preset_path(dir, name)?;
    if path.exists() && !replace {
        return Err(format!("There is a preset {name} already."));
    }
    let own = |op: &Value| {
        let mut op = op.clone();
        if let Some(o) = op.as_object_mut().filter(|o| o.contains_key("model")) {
            o.remove("model");
            o.remove("archive");
        }
        op
    };
    let ops: Vec<Value> = check_ops(ops)?.iter().map(own).collect();
    let v = json!({ "name": name, "description": description, "ops": ops });
    let fail = |e: std::io::Error| format!("{} cannot be written: {e}", path.display());
    std::fs::create_dir_all(dir).map_err(fail)?;
    let text = serde_json::to_vec_pretty(&v).expect("plain JSON");
    std::fs::write(&path, text).map_err(fail)?;
    Ok(path)
}

pub fn delete_preset(dir: &Path, name: &str) -> Res<()> {
    std::fs::remove_file(preset_path(dir, name)?)
        .map_err(|_| format!("There is no saved preset {name}."))
}

/// The edits a preset makes on a character. A texture that is there already is not added again.
pub fn preset_edits(p: &Package, dir: Option<&Path>, op: &Value) -> Res<Vec<Value>> {
    let m = person(p, op)?;
    let preset = preset(dir, text(op, "preset")?)?;
    let there = |o: &&Value| {
        o["op"] == "addTexture" && o["name"].as_str().is_some_and(|n| p.has_texture(n))
    };
    let ops = check_ops(&preset["ops"])?.iter().filter(|o| !there(o));
    Ok(ops
        .map(|o| {
            let mut o = o.clone();
            let on_model = !matches!(o["op"].as_str(), Some("addTexture" | "replaceTexture"));
            if let Some(o) = o.as_object_mut().filter(|_| on_model) {
                let of = [("archive", &m.archive), ("model", &m.name)];
                let of = of.map(|(k, v)| (k.to_owned(), json!(v)));
                o.extend(Map::from_iter(of));
            }
            o
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, session::Session};

    const MAN: &str = "MESH_man";

    #[test]
    fn characters_are_edited_by_their_own_edits() {
        let dir = Folder::new("people-ops");
        let mut s = Session::open(&dir.people()).unwrap();
        for op in [
            json!({ "op": "tintVertexColors", "model": MAN, "add": [1, 1, 1] }),
            json!({ "op": "addMesh", "model": MAN, "texture": "wood.tif", "primitive": {} }),
            json!({ "op": "transformCharacter", "model": MAN, "bones": ["tail"], "scale": 2 }),
            json!({ "op": "setSkinWeights", "model": MAN }),
        ] {
            assert!(s.edit(&op).is_err(), "{op}");
        }
        let grown = json!({ "op": "scaleBones", "model": MAN, "bones": { "head": 1.2 } });
        let a = s.edit(&grown).unwrap();
        assert!(a["parts"].as_u64().unwrap() > 0);
        assert!(a["check"]["moved"].as_u64().unwrap() > 0, "{a}");
        let a = s
            .edit(&json!({
                "op": "addCharacterMesh", "model": MAN, "texture": "wood.tif", "bone": "head",
                "primitive": { "kind": "cube", "size": 0.5, "center": [0, 9, 0] },
            }))
            .unwrap();
        assert_eq!(a["triangles"], 12);
        assert_eq!(a["bones"], json!(["head"]));
        let m = &s.describe_model(MAN, None).unwrap();
        assert_eq!(m["skeleton"][1]["name"], "head");
        assert_eq!(m["skeleton"][1]["parent"], "hips");
        let r = check(&s.saved(), &s.package, &json!({ "model": MAN })).unwrap();
        assert!(r.moved > 0 && r.added > 0);
    }

    #[test]
    fn clips_and_effects_are_edited() {
        let dir = Folder::new("people-clips");
        let mut s = Session::open(&dir.people()).unwrap();
        let mut edit = |op: Value| s.edit(&op);
        edit(json!({ "op": "addAnimation", "name": "run", "from": "walk", "frames": 8, "duration": 0.5 })).unwrap();
        edit(json!({ "op": "setAnimationKey", "name": "run", "bone": "head", "frame": 2, "rotation": [0, 0, 0, 1] })).unwrap();
        edit(json!({ "op": "setAnimation", "name": "run", "bones": [{ "name": "hips", "positions": [[0, 3, 0]] }] })).unwrap();
        edit(json!({ "op": "renameAnimation", "name": "walk", "newName": "stroll" })).unwrap();
        edit(json!({ "op": "setEffectField", "effect": "show_cig", "offset": 68, "field": "seconds", "value": 2 })).unwrap();
        for op in [
            json!({ "op": "addAnimation", "name": "run", "from": "stroll" }),
            json!({ "op": "addAnimation", "name": "a b", "from": "stroll" }),
            json!({ "op": "setAnimationKey", "name": "run", "bone": "head", "frame": 9, "rotation": [0, 0, 0, 1] }),
            json!({ "op": "setAnimationKey", "name": "run", "bone": "head", "frame": 1 }),
            json!({ "op": "setAnimation", "name": "run", "bones": [{ "name": "hips", "positions": [[0, 3, 0], [0, 1, 0]] }] }),
            json!({ "op": "setAnimation", "name": "run", "duration": 0 }),
            json!({ "op": "deleteAnimation", "name": "walk" }),
        ] {
            assert!(edit(op.clone()).is_err(), "{op}");
        }
        let (clip, own) = motion::find(&s.package, &Library::default(), "RUN", None).unwrap();
        assert!(own && clip.samples() == 9 && clip.seconds == 0.5);
        assert_eq!(clip.track("hips").unwrap().sample(4.).0, [0., 3., 0.]);
        assert_eq!(clip.track("head").unwrap().sample(2.).1, [0., 0., 0., 1.]);
        s.edit(&json!({ "op": "deleteAnimation", "name": "stroll" }))
            .unwrap();
        let list = motion::list_json(&s.package, &Library::default(), None, None);
        assert_eq!(list["clips"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn presets_are_kept_and_made_on_a_character() {
        let dir = Folder::new("people-presets");
        let mut s = Session::open(&dir.people()).unwrap();
        let folder = dir.0.join("presets");
        assert_eq!(list_presets(Some(&folder)).as_array().unwrap().len(), 4);
        let ops = json!([{ "op": "scaleBones", "archive": "A.ZED", "model": "MESH_b", "bones": { "head": 2 } }]);
        save_preset(&folder, "Big head", None, &ops, false).unwrap();
        assert!(save_preset(&folder, "Big head", None, &ops, false).is_err());
        assert!(save_preset(&folder, "../a", None, &ops, false).is_err());
        let other = json!([{ "op": "clearMap" }]);
        assert!(save_preset(&folder, "Other", None, &other, false).is_err());
        s.presets = Some(folder.clone());
        let a = s
            .edit(&json!({ "op": "applyCharacterPreset", "preset": "big head", "model": MAN }))
            .unwrap();
        assert!(a["results"][0]["check"]["moved"].as_u64().unwrap() > 0);
        assert_eq!(s.history()["undo"].as_array().unwrap().len(), 1);
        delete_preset(&folder, "Big head").unwrap();
        assert!(delete_preset(&folder, "Heavy build").is_err());
    }
}
