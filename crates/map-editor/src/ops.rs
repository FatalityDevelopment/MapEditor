//! What each edit does. An edit is an object with an `op` and its arguments; nothing here keeps anything, so what goes
//! wrong leaves the package as it was.

use serde_json::{Value, json};

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, compose, inverse, multiply, position_of, yaw_of},
    models, people, records,
    zipper::{
        collision::{self, Face, Profile},
        edits::{self, Changed},
        geo::{At, Instance, Kind, Scene, is_sky},
        mission,
        package::{File, Model, ModelKind, Package},
        points, prune,
        topology::{self, Faces},
    },
};

pub fn text<'a>(op: &'a Value, key: &str) -> Res<&'a str> {
    op[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("This edit needs \"{key}\"."))
}

pub fn index(op: &Value, key: &str) -> Res<usize> {
    op[key]
        .as_u64()
        .map(|v| v as usize)
        .ok_or_else(|| format!("This edit needs \"{key}\", a number from the map's scene."))
}

pub fn numbers<const N: usize>(op: &Value, key: &str) -> Res<Option<[f32; N]>> {
    if op[key].is_null() {
        return Ok(None);
    }
    let read = || {
        let list = op[key].as_array().filter(|l| l.len() == N)?;
        let mut out = [0.; N];
        for (o, v) in out.iter_mut().zip(list) {
            *o = v.as_f64()? as f32;
        }
        out.iter().all(|v| v.is_finite()).then_some(out)
    };
    read()
        .map(Some)
        .ok_or_else(|| format!("\"{key}\" is a list of {N} numbers."))
}

pub fn position(op: &Value) -> Res<[f32; 3]> {
    numbers(op, "position")?.ok_or_else(|| "This edit needs \"position\", [x, y, z].".to_owned())
}

fn team(op: &Value) -> Res<Option<u8>> {
    match &op["team"] {
        Value::Null => Ok(None),
        v => v
            .as_u64()
            .and_then(|t| u8::try_from(t).ok())
            .map(Some)
            .ok_or_else(|| "A team is a number from 0 to 255.".to_owned()),
    }
}

fn node_name(op: &Value) -> Res<Option<&str>> {
    match &op["name"] {
        Value::Null => Ok(None),
        Value::String(s) if !s.trim().is_empty() && s.bytes().all(|b| b.is_ascii_graphic()) => {
            Ok(Some(s))
        }
        _ => Err("\"name\" is plain characters without spaces.".into()),
    }
}

/// `matrix`, or `position`, `yaw` and `scale`, of which what is left out stays as in `now`.
pub fn placement(op: &Value, now: &Matrix, uniform: bool) -> Res<Matrix> {
    if let Some(m) = numbers::<16>(op, "matrix")? {
        inverse(&m).ok_or("\"matrix\" flattens what it places.")?;
        return Ok(m);
    }
    let at = numbers(op, "position")?.unwrap_or(position_of(now));
    if op["yaw"].is_null() && op["scale"].is_null() {
        let mut m = *now;
        m[12..15].copy_from_slice(&at);
        return Ok(m);
    }
    let yaw = match &op["yaw"] {
        Value::Null => yaw_of(now),
        v => v.as_f64().ok_or("\"yaw\" is a number of degrees.")? as f32,
    };
    let scale: [f32; 3] = match &op["scale"] {
        Value::Null => {
            [0, 4, 8].map(|k| (now[k].powi(2) + now[k + 1].powi(2) + now[k + 2].powi(2)).sqrt())
        }
        Value::Number(n) => [n.as_f64().unwrap_or(0.) as f32; 3],
        _ => numbers(op, "scale")?.unwrap_or([1.; 3]),
    };
    if scale.iter().any(|s| s.is_nan() || *s <= 0.) {
        return Err("\"scale\" is more than 0.".into());
    }
    if uniform && scale.iter().any(|s| (s - scale[0]).abs() > scale[0] * 1e-3) {
        return Err("Clutter has one scale for all directions: give one number.".into());
    }
    let mut m = compose(at, yaw, 1.);
    for axis in 0..3 {
        for k in 0..3 {
            m[axis * 4 + k] *= scale[axis];
        }
    }
    Ok(m)
}

fn new_placement(op: &Value, uniform: bool) -> Res<Matrix> {
    if op["matrix"].is_null() {
        position(op)?;
    }
    placement(op, &IDENTITY, uniform)
}

fn clutter_matrix(p: &Package, index: usize) -> Res<(String, Matrix)> {
    p.clutter()?
        .into_iter()
        .nth(index)
        .map(|c| (c.model, c.matrix))
        .ok_or_else(|| format!("There is no clutter {index}."))
}

/// The matrix that puts a node at `world` under its parent.
fn local(s: &Scene, node: usize, world: &Matrix) -> Res<Matrix> {
    let parent = inverse(&s.parent_matrix(node))
        .ok_or("What it is under has no size, so it cannot be placed.")?;
    Ok(multiply(&parent, world))
}

/// The placed prop nearest to a place, which a new one is made from.
fn nearest(p: &Package, s: &Scene, at: [f32; 3]) -> Res<usize> {
    let distance = |i: &Instance| -> f32 {
        position_of(&i.matrix)
            .iter()
            .zip(at)
            .map(|(a, b)| (a - b).powi(2))
            .sum()
    };
    p.instances()?
        .iter()
        .filter(|i| i.kind == Kind::Reference && !is_sky(&i.model))
        .filter_map(|i| match i.at {
            At::Geo(n) if s.z.child(n, "model_name").is_some() => Some((n, distance(i))),
            _ => None,
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(n, _)| n)
        .ok_or_else(|| "The map places no props yet, so there is none to copy.".to_owned())
}

pub fn number(op: &Value, key: &str) -> Res<Option<f32>> {
    match &op[key] {
        Value::Null => Ok(None),
        v => v
            .as_f64()
            .map(|v| Some(v as f32))
            .ok_or_else(|| format!("\"{key}\" is a number.")),
    }
}

pub fn list<T>(op: &Value, key: &str, one: impl Fn(&Value) -> Option<T>) -> Res<Vec<T>> {
    match &op[key] {
        Value::Null => Ok(Vec::new()),
        v => v
            .as_array()
            .and_then(|l| l.iter().map(one).collect())
            .ok_or_else(|| format!("\"{key}\" is not the list it has to be.")),
    }
}

/// The model an edit is on: by its file too when the edit gives it, and by its whole name.
pub fn model_of<'a>(p: &'a Package, op: &Value) -> Res<&'a Model> {
    let name = text(op, "model")?;
    match op["archive"].as_str() {
        Some(a) => p.model(a, name),
        None => p.models().iter().find(|m| m.name == name).or_else(|| {
            p.resolve(name)
                .filter(|m| m.name.eq_ignore_ascii_case(name))
        }),
    }
    .ok_or_else(|| format!("The package has no model {name}."))
}

/// `faces`: `[{offset, triangles: [..]}]`, the batches of a mesh with the triangles picked in each.
fn faces(op: &Value) -> Res<Faces> {
    let all = list(op, "faces", |f| {
        let triangles = f["triangles"].as_array()?;
        let triangles = triangles.iter().map(|t| t.as_u64().map(|t| t as usize));
        Some((
            f["offset"].as_u64()? as usize,
            triangles.collect::<Option<Vec<_>>>()?,
        ))
    })?;
    if all.is_empty() {
        return Err("This edit needs \"faces\", [{offset, triangles}].".into());
    }
    Ok(all.into_iter().collect())
}

fn total(faces: &Faces) -> usize {
    faces.values().map(Vec::len).sum()
}

/// The faces an edit asks for: boxes, the model's own room or triangles, or none.
fn solid(p: &Package, model: &Model, op: &Value) -> Res<Vec<Face>> {
    let profile = match op["like"].as_str() {
        Some(like) => {
            let m = p
                .resolve(like)
                .ok_or_else(|| format!("The package has no model {like}."))?;
            let own = collision::of_model(p, m)?;
            own.first()
                .ok_or_else(|| format!("{like} is not solid."))?
                .profile
        }
        None => Profile::new(op["material"].as_u64().unwrap_or(3) as u32),
    };
    let bottom = op["bottom"] == true;
    if let Some(boxes) = op["boxes"].as_array() {
        let need = || "Each of the \"boxes\" has min and max, [x, y, z].".to_owned();
        let mut out = Vec::new();
        for b in boxes {
            let min = numbers(b, "min")?.ok_or_else(need)?;
            let max = numbers(b, "max")?.ok_or_else(need)?;
            out.extend(collision::cuboid(min, max, profile, bottom)?);
        }
        return Ok(out);
    }
    match op["shape"].as_str().unwrap_or("box") {
        "none" => Ok(Vec::new()),
        "mesh" => Ok(collision::of_mesh(&p.mesh(model)?, profile)),
        "box" => {
            let [min, max] = collision::bounds_of(&p.mesh(model)?)
                .ok_or_else(|| format!("{} draws nothing.", model.name))?;
            collision::cuboid(min, max, profile, bottom)
        }
        "definition" => {
            let own = collision::of_model(p, model)?;
            let none = || format!("{} is not solid where it is defined.", model.name);
            (!own.is_empty()).then_some(own).ok_or_else(none)
        }
        _ => Err("\"shape\" is box, mesh, definition or none.".into()),
    }
}

/// What a blank map keeps of the world: the sky, the clouds and the water.
fn is_backdrop(name: &str) -> bool {
    let name = name.to_lowercase();
    let sky = name.match_indices("sky").any(|(i, _)| {
        !["line", "light", "scraper"]
            .iter()
            .any(|w| name[i + 3..].starts_with(w))
    });
    let sea = name
        .match_indices("sea")
        .any(|(i, _)| !name[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
    sky || sea
        || ["cloud", "whispy", "water", "ocean"]
            .iter()
            .any(|w| name.contains(w))
}

/// Empties the map: its props, clutter, the world's drawings, what is solid and its actions, each unless `false`.
fn clear_map(p: &Package, op: &Value) -> Res<(String, Changed, Value)> {
    let on = |key: &str| op[key] != false;
    let (keep_models, keep_visuals) = (
        list(op, "keepModels", |v| v.as_str().map(str::to_lowercase))?,
        list(op, "keepVisuals", |v| v.as_str().map(str::to_lowercase))?,
    );
    let gone = |i: &&Instance| !keep_models.contains(&i.model.to_lowercase());
    let all = p.instances()?;
    let mut package = p.clone();
    let mut names: Vec<String> = Vec::new();
    let mut put = |package: &mut Package, changed: Changed| -> Res<()> {
        for (name, data) in changed {
            package.replace(&name, data.into())?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(())
    };
    let (mut props, mut clutter) = (Vec::new(), Vec::new());
    for i in all.iter().filter(gone) {
        match (i.kind, i.at) {
            (Kind::Reference, At::Geo(n)) if on("props") => props.push(n),
            (Kind::Clutter, At::Clutter(n)) if on("clutter") => clutter.push(n),
            _ => {}
        }
    }
    put(
        &mut package,
        edits::delete_nodes(p, &p.map_file()?.name, &props)?,
    )?;
    if !clutter.is_empty() {
        put(&mut package, edits::delete_clutters(p, &clutter)?)?;
    }
    let (mut hidden, mut kept) = (Vec::new(), Vec::new());
    if on("world") {
        for m in p.models().iter().filter(|m| m.kind == ModelKind::World) {
            let Ok(mesh) = p.mesh(m) else { continue };
            let mut keys: Vec<String> = mesh.iter().map(|c| c.visual.clone()).collect();
            keys.dedup();
            keys.retain(|key| {
                let of = || mesh.iter().filter(|c| c.visual == *key);
                let named = |n: &Option<String>| n.as_deref().is_some_and(is_backdrop);
                if keep_visuals.contains(&key.to_lowercase())
                    || of().any(|c| named(&c.node) || named(&c.texture))
                {
                    kept.push(key.clone());
                    return false;
                }
                of().any(|c| c.positions.iter().any(|v| *v != c.positions[0]))
            });
            if !keys.is_empty() {
                put(&mut package, topology::hide(p, m, &keys)?)?;
                hidden.extend(keys);
            }
        }
    }
    if on("collision") {
        let which = collision::Which {
            all: true,
            ..Default::default()
        };
        let cleared = collision::clear(&package, &which)?.0;
        put(&mut package, cleared)?;
    }
    if on("actions") {
        let cleared = mission::clear_actions(&package, false)?.0;
        put(&mut package, cleared)?;
    }
    let changed = names
        .into_iter()
        .map(|n| Ok((n.clone(), package.file(&n)?.data.to_vec())))
        .collect::<Res<_>>()?;
    let answer = json!({
        "props": props.len(), "clutter": clutter.len(),
        "hiddenVisuals": hidden, "keptVisuals": kept,
    });
    Ok(("Clear the map".into(), changed, answer))
}

/// Puts another model where props and clutter are, all of them at once: each replaced alone would move the others' places
/// in the lists along.
fn replace_model(p: &Package, op: &Value) -> Res<(String, Changed, Value)> {
    let model = text(op, "model")?;
    let model = p
        .resolve(model)
        .ok_or_else(|| format!("The package has no model {model}."))?;
    let things = list(op, "things", At::of)?;
    let all = p.instances()?;
    let (mut props, mut clutter) = (Vec::new(), Vec::new());
    for at in &things {
        let i = all
            .iter()
            .find(|i| i.at == *at && matches!(i.kind, Kind::Reference | Kind::Clutter))
            .ok_or_else(|| format!("{} {} is not a prop or clutter.", at.key().0, at.key().1))?;
        // What has the model already stays as it is.
        if i.model.eq_ignore_ascii_case(&model.name) {
            continue;
        }
        match i.at {
            At::Clutter(n) => clutter.push((n, i.matrix)),
            At::Geo(n) => props.push((n, i)),
            At::Placed(_) => {}
        }
    }
    if things.is_empty() {
        return Err("This edit needs \"things\", [{geoIndex} or {clutterIndex}].".into());
    }
    let mut package = p.clone();
    let mut names: Vec<String> = Vec::new();
    let mut put = |package: &mut Package, changed: Changed| -> Res<()> {
        for (name, data) in changed {
            package.replace(&name, data.into())?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(())
    };
    // From the last: a new one goes to the end of what it is under, after those still to come.
    props.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    props.dedup_by_key(|(n, _)| *n);
    for (n, was) in &props {
        let file = p.map_file()?.name.clone();
        let s = Scene::new(package.file(&file)?.zed()?);
        let to = local(&s, *n, &was.matrix)?;
        // One that was named for its model is named for the new one; the map's actions know the others by theirs.
        let name = (!was.name.eq_ignore_ascii_case(&was.model)).then_some(was.name.as_str());
        let (changed, _) = edits::place_model(&package, &file, *n, &model.name, &to, name)?;
        put(&mut package, changed)?;
        let changed = edits::delete_node(&package, &file, *n)?;
        put(&mut package, changed)?;
    }
    // Clutter is in groups by its model, so a new one can come before those it is for.
    clutter.sort_by_key(|(n, _)| *n);
    clutter.dedup_by_key(|(n, _)| *n);
    let mut old: Vec<usize> = clutter.iter().map(|(n, _)| *n).collect();
    for (_, matrix) in &clutter {
        let (changed, at) = edits::add_clutter(&package, &model.name, matrix)?;
        put(&mut package, changed)?;
        for n in old.iter_mut().filter(|n| **n >= at) {
            *n += 1;
        }
    }
    if !old.is_empty() {
        let changed = edits::delete_clutters(&package, &old)?;
        put(&mut package, changed)?;
    }
    let changed = names
        .into_iter()
        .map(|n| Ok((n.clone(), package.file(&n)?.data.to_vec())))
        .collect::<Res<_>>()?;
    let count = props.len() + clutter.len();
    let label = match count {
        1 => format!("Replace a thing with {}", model.name),
        n => format!("Replace {n} things with {}", model.name),
    };
    Ok((label, changed, json!({ "replaced": count })))
}

/// What one edit does: its label, the files it changes, and what it answers.
pub fn make(p: &Package, op: &Value) -> Res<(String, Changed, Value)> {
    let none = || json!({});
    let scene = || -> Res<(&File, Scene)> {
        let f = p.map_file()?;
        Ok((f, Scene::new(f.zed()?)))
    };
    let node = |s: &Scene, i: usize| -> Res<usize> {
        s.is_node(i)
            .then_some(i)
            .ok_or_else(|| format!("{i} is not a node of the map's scene."))
    };
    let aimaps = |f: &dyn Fn(&[u8]) -> Res<Vec<u8>>| -> Res<Changed> {
        let file = p.aimaps()?;
        Ok(vec![(file.name.clone(), f(&file.data)?)])
    };
    if let Some(g) = &p.guest {
        return g.edit(op);
    }
    people::guard(p, op)?;
    if let Some(made) = records::make(p, op) {
        return made;
    }
    match text(op, "op")? {
        "moveClutter" => {
            let i = index(op, "clutterIndex")?;
            let (model, now) = clutter_matrix(p, i)?;
            let m = placement(op, &now, true)?;
            Ok((
                format!("Move {model}"),
                edits::move_clutter(p, i, &m)?,
                none(),
            ))
        }
        "addClutter" => {
            let model = text(op, "model")?;
            let (changed, i) = edits::add_clutter(p, model, &new_placement(op, true)?)?;
            Ok((
                format!("Add {model}"),
                changed,
                json!({ "newClutterIndex": i }),
            ))
        }
        "deleteClutter" => {
            let i = index(op, "clutterIndex")?;
            let (model, _) = clutter_matrix(p, i)?;
            Ok((
                format!("Delete {model}"),
                edits::delete_clutter(p, i)?,
                none(),
            ))
        }
        kind @ ("moveInstance" | "duplicateInstance") => {
            let (f, s) = scene()?;
            let i = node(&s, index(op, "geoIndex")?)?;
            let world = placement(op, &s.matrix(i), false)?;
            let to = local(&s, i, &world)?;
            let name = &s.node(i).name;
            if kind == "moveInstance" {
                let changed = edits::move_node(p, &f.name, i, &to)?;
                return Ok((format!("Move {name}"), changed, none()));
            }
            let (changed, at) = edits::duplicate_node(p, &f.name, i, &to, node_name(op)?)?;
            Ok((
                format!("Duplicate {name}"),
                changed,
                json!({ "newGeoIndex": at }),
            ))
        }
        "placeInstance" => {
            let model = text(op, "model")?;
            let world = new_placement(op, false)?;
            let (f, s) = scene()?;
            let template = match op["templateGeoIndex"].is_null() {
                true => nearest(p, &s, position_of(&world))?,
                false => node(&s, index(op, "templateGeoIndex")?)?,
            };
            let to = local(&s, template, &world)?;
            let (changed, at) =
                edits::place_model(p, &f.name, template, model, &to, node_name(op)?)?;
            let from = json!({ "geoIndex": template, "name": s.node(template).name });
            Ok((
                format!("Place {model}"),
                changed,
                json!({ "newGeoIndex": at, "template": from }),
            ))
        }
        "replaceModel" => replace_model(p, op),
        "deleteInstance" => {
            let (f, s) = scene()?;
            let i = node(&s, index(op, "geoIndex")?)?;
            let label = format!("Delete {}", s.node(i).name);
            Ok((label, edits::delete_node(p, &f.name, i)?, none()))
        }
        "movePoint" => {
            let name = text(op, "name")?;
            let [x, _, z] = position(op)?;
            let changed = aimaps(&|d| points::move_to(d, name, x, z))?;
            Ok((format!("Move {name}"), changed, none()))
        }
        "setPoint" => {
            let name = text(op, "name")?;
            let new_name = op["newName"].as_str();
            let (team, to) = (team(op)?, numbers::<3>(op, "position")?);
            let kind = op["kind"].as_str().map(points::Kind::parse).transpose()?;
            if new_name.is_none() && team.is_none() && kind.is_none() && to.is_none() {
                return Err("Give what to change: newName, team, kind or position.".into());
            }
            let changed = aimaps(&|d| {
                let d = points::update(d, name, new_name, team, kind)?;
                match to {
                    Some([x, _, z]) => points::move_to(&d, new_name.unwrap_or(name), x, z),
                    None => Ok(d),
                }
            })?;
            Ok((format!("Change {name}"), changed, none()))
        }
        "addPoint" => {
            let name = text(op, "name")?;
            let (kind, team) = (points::Kind::parse(text(op, "kind")?)?, team(op)?);
            let [x, _, z] = position(op)?;
            let changed = aimaps(&|d| points::add(d, name, kind, team, x, z))?;
            Ok((format!("Add {name}"), changed, none()))
        }
        "removePoint" => {
            let name = text(op, "name")?;
            let changed = aimaps(&|d| points::remove(d, name))?;
            Ok((format!("Delete {name}"), changed, none()))
        }
        "setCollision" => {
            let model = model_of(p, op)?;
            let faces = solid(p, model, op)?;
            let (changed, placed) = collision::set(p, model, &faces)?;
            Ok((
                format!("Change what is solid of {}", model.name),
                changed,
                json!({ "faces": faces.len(), "references": placed }),
            ))
        }
        "clearCollision" => {
            let on = |key: &str| op[key] == true;
            let which = collision::Which {
                nodes: list(op, "geoIndices", |v| v.as_u64().map(|v| v as usize))?,
                visuals: list(op, "visuals", |v| v.as_str().map(str::to_owned))?,
                area: numbers(op, "area")?,
                all: on("all"),
                props: on("references"),
            };
            if which.nodes.is_empty()
                && which.visuals.is_empty()
                && which.area.is_none()
                && !which.all
            {
                return Err("Give what to clear: geoIndices, visuals, area or all.".into());
            }
            let (changed, names, faces) = collision::clear(p, &which)?;
            Ok((
                "Clear what is solid".into(),
                changed,
                json!({ "nodes": names.len(), "faces": faces, "names": names }),
            ))
        }
        "traversalFace" => {
            let (_, s) = scene()?;
            let i = node(&s, index(op, "geoIndex")?)?;
            let kind = text(op, "profile")?;
            let face = op["face"].as_u64().map(|v| v as usize);
            let side = op["side"].as_str().unwrap_or_default();
            let changed = collision::traversal(p, i, face, side, kind)?;
            let name = &s.node(i).name;
            Ok((format!("Make {name} a {kind}"), changed, none()))
        }
        "addLadder" => {
            let top =
                number(op, "top")?.ok_or("This edit needs \"top\", the height it goes to.")?;
            let (changed, at, name) = collision::add_ladder(
                p,
                position(op)?,
                top,
                number(op, "yaw")?.unwrap_or(0.),
                number(op, "width")?.unwrap_or(8.),
                node_name(op)?,
            )?;
            Ok((
                format!("Add {name}"),
                changed,
                json!({ "newGeoIndex": at, "name": name }),
            ))
        }
        "fitGrid" => {
            let map = op["map"].as_u64().unwrap_or(0) as usize;
            let lowest = match op["floor"].as_str() {
                None | Some("lowest") => true,
                Some("highest") => false,
                _ => return Err("\"floor\" is lowest or highest.".into()),
            };
            let (changed, fit) = collision::fit_grid(p, map, lowest)?;
            Ok((
                "Fit the AI map to the ground".into(),
                changed,
                json!({
                    "cells": fit.cells, "walkable": fit.walkable,
                    "changed": fit.changed, "clamped": fit.clamped,
                }),
            ))
        }
        "mapAction" => {
            let row = op["row"]
                .as_i64()
                .ok_or("This edit needs \"row\", -1 for a new action.")?;
            let rename = op["renamePlacement"].as_u64().map(|v| v as usize);
            let changed = mission::set_action(p, row, &op["fields"], rename)?;
            let what = match (row, op["fields"].is_null()) {
                (-1, _) => "Add an action",
                (_, true) => "Delete an action",
                _ => "Change an action",
            };
            Ok((what.into(), changed, none()))
        }
        "clearActions" => {
            let (changed, names) = mission::clear_actions(p, op["dangling"] == true)?;
            let answer = json!({ "removed": names.len(), "nodes": names });
            Ok(("Delete the map's actions".into(), changed, answer))
        }
        "mapTable" => {
            let table = text(op, "table")?;
            let changed = mission::set_values(p, table, &op["path"], &op["values"])?;
            Ok((format!("Change {table}"), changed, none()))
        }
        "mapText" => {
            let key = text(op, "key")?;
            let changed = mission::set_text(p, key, text(op, "text")?)?;
            Ok((format!("Change the text {key}"), changed, none()))
        }
        "pruneAssets" => {
            let on = |key: &str| op[key] != false;
            let keep = list(op, "keep", |v| v.as_str().map(str::to_owned))?;
            let plan = prune::find(p, on("models"), on("textures"), &keep)?;
            let (changed, rows) = prune::apply(p, &plan)?;
            let gone = |g: &[prune::Gone]| -> Value {
                g.iter()
                    .map(|g| json!({ "archive": g.file, "name": g.name, "bytes": g.bytes }))
                    .collect()
            };
            Ok((
                "Take out what is not used".into(),
                changed,
                json!({
                    "bytes": plan.bytes(), "models": gone(&plan.models),
                    "textures": gone(&plan.textures), "palettes": gone(&plan.palettes),
                    "rowsDelisted": rows,
                }),
            ))
        }
        "clearMap" => clear_map(p, op),
        "hideVisual" => {
            let m = model_of(p, op)?;
            let mut keys = list(op, "visuals", |v| v.as_str().map(str::to_owned))?;
            keys.extend(op["visual"].as_str().map(str::to_owned));
            if keys.is_empty() {
                return Err("This edit needs \"visual\", a drawing of the model.".into());
            }
            Ok((
                format!("Hide {} of {}", keys.join(", "), m.name),
                topology::hide(p, m, &keys)?,
                none(),
            ))
        }
        "deleteFaces" => {
            let m = model_of(p, op)?;
            let faces = faces(op)?;
            let label = format!("Delete {} faces of {}", total(&faces), m.name);
            Ok((label, topology::delete(p, m, &faces)?, none()))
        }
        "duplicateFaces" => {
            let m = model_of(p, op)?;
            let (faces, by) = (faces(op)?, numbers(op, "matrix")?.unwrap_or(IDENTITY));
            let label = format!("Copy {} faces of {}", total(&faces), m.name);
            Ok((label, topology::duplicate(p, m, &faces, &by)?, none()))
        }
        "extrudeFaces" => {
            let m = model_of(p, op)?;
            let (faces, by) = (faces(op)?, numbers(op, "matrix")?);
            let far = number(op, "distance")?.unwrap_or(0.);
            let label = format!("Extrude {} faces of {}", total(&faces), m.name);
            Ok((label, topology::extrude(p, m, &faces, far, by)?, none()))
        }
        other => people::make(p, op)
            .or_else(|| models::make(p, op))
            .unwrap_or_else(|| Err(format!("There is no edit \"{other}\"."))),
    }
}
