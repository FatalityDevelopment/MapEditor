//! Edits on a package. Each reads the files it changes and returns their new bytes; putting them in is the session's,
//! so an edit that fails leaves nothing half done.

use crate::{
    Res,
    bytes::{put_f32, to_latin1},
    matrix::Matrix,
};

use super::{
    clutter,
    geo::{self, Scene, ascii, clean},
    package::{CLUTTER, Package},
    zed::{Tree, Zed},
};

/// The files an edit changed.
pub type Changed = Vec<(String, Vec<u8>)>;

fn clutter_at(p: &Package, index: usize) -> Res<(Zed, clutter::Placement)> {
    let z = p.file(CLUTTER)?.zed()?;
    let mut placed = clutter::parse(z);
    if index >= placed.len() {
        return Err(format!(
            "There is no clutter {index}: the map has {}.",
            placed.len()
        ));
    }
    Ok((z.clone(), placed.swap_remove(index)))
}

fn one(name: &str, z: &Zed) -> Changed {
    vec![(name.to_owned(), z.to_bytes())]
}

pub fn move_clutter(p: &Package, index: usize, matrix: &Matrix) -> Res<Changed> {
    let (mut z, at) = clutter_at(p, index)?;
    clutter::write(&mut z, &at, matrix);
    Ok(one(CLUTTER, &z))
}

/// Also returns the new placement's index.
pub fn add_clutter(p: &Package, model: &str, matrix: &Matrix) -> Res<(Changed, usize)> {
    known_model(p, model)?;
    let mut z = p.file(CLUTTER)?.zed()?.clone();
    let index = clutter::add(&mut z, model, matrix)?;
    Ok((one(CLUTTER, &z), index))
}

pub fn delete_clutter(p: &Package, index: usize) -> Res<Changed> {
    let (mut z, at) = clutter_at(p, index)?;
    clutter::delete(&mut z, &at);
    Ok(one(CLUTTER, &z))
}

fn known_model<'a>(p: &'a Package, name: &str) -> Res<&'a super::package::Model> {
    p.resolve(name)
        .ok_or_else(|| format!("The package has no model {name}."))
}

/// A copy of the scene to change, when `index` is one of its nodes.
fn scene_with(p: &Package, file: &str, index: usize) -> Res<Zed> {
    let z = p.file(file)?.zed()?;
    if !Scene::new(z).is_node(index) {
        return Err(format!("{index} is not a node of {file}'s scene."));
    }
    Ok(z.clone())
}

fn write_matrix(nparams: &mut Vec<u8>, m: &Matrix) {
    if nparams.len() < 64 {
        nparams.resize(64, 0);
    }
    for (k, v) in m.iter().enumerate() {
        put_f32(nparams, k * 4, *v);
    }
}

/// Places a node by `local`, relative to what it is under.
pub fn move_node(p: &Package, file: &str, index: usize, local: &Matrix) -> Res<Changed> {
    let mut z = scene_with(p, file, index)?;
    let at = z.child(index, "nparams").expect("a node has one");
    write_matrix(&mut z.nodes[at].data, local);
    Ok(one(file, &z))
}

fn parent_of(z: &Zed, index: usize) -> Res<usize> {
    z.parents()[index].ok_or_else(|| "The scene's outermost records cannot be copied.".to_owned())
}

/// Copies a node with all under it; also returns the copy's record.
pub fn duplicate_node(
    p: &Package,
    file: &str,
    index: usize,
    local: &Matrix,
    name: Option<&str>,
) -> Res<(Changed, usize)> {
    let mut z = scene_with(p, file, index)?;
    let parent = parent_of(&z, index)?;
    let mut copy = z.copy(index);
    if let Some(n) = name {
        n.clone_into(&mut copy.name);
    }
    for c in copy.children.iter_mut().filter(|c| c.name == "nparams") {
        write_matrix(&mut c.data, local);
    }
    let at = z.append(parent, &copy);
    Ok((one(file, &z), at))
}

pub fn delete_node(p: &Package, file: &str, index: usize) -> Res<Changed> {
    let mut z = scene_with(p, file, index)?;
    if z.nodes[index].name == "worldmodel" {
        return Err("The world itself cannot be deleted.".into());
    }
    z.remove(index);
    Ok(one(file, &z))
}

/// Deletes several nodes at once.
pub fn delete_nodes(p: &Package, file: &str, nodes: &[usize]) -> Res<Changed> {
    let mut nodes = nodes.to_vec();
    nodes.sort_unstable();
    nodes.dedup();
    let Some(first) = nodes.first() else {
        return Ok(Vec::new());
    };
    let mut z = scene_with(p, file, *first)?;
    let mut end = 0;
    // What is under one that goes is gone with it.
    nodes.retain(|n| {
        let own = *n >= end;
        end = end.max(z.end(*n));
        own
    });
    for n in nodes.into_iter().rev() {
        if z.nodes[n].name == "worldmodel" {
            return Err("The world itself cannot be deleted.".into());
        }
        z.remove(n);
    }
    Ok(one(file, &z))
}

pub fn delete_clutters(p: &Package, indices: &[usize]) -> Res<Changed> {
    let mut z = p.file(CLUTTER)?.zed()?.clone();
    let placed = clutter::parse(&z);
    let mut indices = indices.to_vec();
    indices.sort_unstable();
    indices.dedup();
    for i in indices.into_iter().rev() {
        let at = placed
            .get(i)
            .ok_or_else(|| format!("There is no clutter {i}."))?;
        clutter::delete(&mut z, at);
    }
    Ok(one(CLUTTER, &z))
}

/// Places a model as a new prop, made from the placed prop `template`: named for the model, with the model's own
/// bounds and what is solid of it. Also returns the prop's record.
pub fn place_model(
    p: &Package,
    file: &str,
    template: usize,
    model: &str,
    local: &Matrix,
    name: Option<&str>,
) -> Res<(Changed, usize)> {
    let model = known_model(p, model)?;
    let mut z = scene_with(p, file, template)?;
    if z.child(template, "model_name").is_none() {
        return Err(format!(
            "{} does not place a model, so it cannot be a template.",
            z.nodes[template].name
        ));
    }
    let parent = parent_of(&z, template)?;
    let (mut bounds, mut solid) = (None, None);
    if let Some((f, node)) = p.definition(model) {
        let own = f.zed()?;
        bounds = Scene::new(own)
            .part(node, "nparams")
            .filter(|d| geo::bounds(d).is_some())
            .map(|d| d[64..88].to_vec());
        solid = own.child(node, "di").map(|di| own.copy(di));
    }
    let mut copy: Tree = z.copy(template);
    copy.name = name.unwrap_or(&model.name).to_owned();
    copy.children.retain(|c| c.name != "di");
    for c in &mut copy.children {
        match c.name.as_str() {
            "model_name" => c.data = model_name(&c.data, &model.name),
            "nparams" => {
                write_matrix(&mut c.data, local);
                if let (Some(b), Some(room)) = (&bounds, c.data.get_mut(64..88)) {
                    room.copy_from_slice(b);
                }
            }
            _ => {}
        }
    }
    copy.children.extend(solid);
    let at = z.append(parent, &copy);
    Ok((one(file, &z), at))
}

/// The record that names a model, with another's name in it, never shorter than it was.
fn model_name(record: &[u8], name: &str) -> Vec<u8> {
    let text = ascii(record);
    let old = clean(&text);
    let text = if old.is_empty() {
        name.to_owned()
    } else {
        text.replace(&old, name)
    };
    let mut out = to_latin1(&text);
    out.resize((out.len() + 1).next_multiple_of(4).max(record.len()), 0);
    out
}
