//! What edits do to models, textures and palettes, and what is read of them: their triangles, where they draw their
//! textures, and models as OBJ files.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::put_f32,
    matrix::{IDENTITY, Matrix, Vec3, about, multiply},
    mesh::{self, GREY, Mesh, decimate, obj, refine, shapes, tiling},
    ops::{index, list, model_of, number, numbers, text},
    picture::Picture,
    zipper::{
        edits::Changed,
        geo::Scene,
        import, mission,
        model::Chunk,
        package::{Model, Package, Role},
        paint::{self, Grit, Region},
        pictures::{self, New},
        texture::parse_palette,
        topology,
        vertices::{self, Change, Changes, Lighting, Shade, Tint, Which},
        zed::splice,
    },
};

pub type Made = Res<(String, Changed, Value)>;

/// The lines of a part of an OBJ, and its triangles.
type Part = (Vec<String>, Mesh);

/// `chunks`: the batches an edit is on; all when it names none.
fn batches(op: &Value) -> Res<Vec<usize>> {
    list(op, "chunks", |v| v.as_u64().map(|v| v as usize))
}

fn some<const N: usize>(v: &Value) -> Option<Option<[f32; N]>> {
    if v.is_null() {
        return Some(None);
    }
    let l: Option<Vec<f32>> = v
        .as_array()?
        .iter()
        .map(|v| v.as_f64().map(|v| v as f32).filter(|v| v.is_finite()))
        .collect();
    l?.try_into().ok().map(Some)
}

fn byte(v: f32) -> u8 {
    v.round().clamp(0., 255.) as u8
}

pub(crate) fn changes(op: &Value) -> Res<Changes> {
    let vertex = |v: &Value| {
        Some(Change {
            index: v["i"].as_u64()? as usize,
            position: some(&v["position"])?,
            uv: some(&v["uv"])?,
            color: some::<4>(&v["color"])?.map(|c| c.map(byte)),
            normal: some(&v["normal"])?,
        })
    };
    let of = |v: &Value| {
        let list = v["vertices"].as_array()?;
        let list: Option<Vec<Change>> = list.iter().map(vertex).collect();
        Some((v["geometryOffset"].as_u64()? as usize, list?))
    };
    let all = if op["chunks"].is_null() {
        of(op).map(|c| vec![c])
    } else {
        op["chunks"]
            .as_array()
            .and_then(|l| l.iter().map(of).collect())
    };
    let all = all.ok_or(
        "This edit needs \"chunks\", [{geometryOffset, vertices: [{i, position?, uv?, color?, normal?}]}].",
    )?;
    let mut out = Changes::new();
    for (offset, list) in all {
        out.entry(offset).or_default().extend(list);
    }
    Ok(out)
}

pub(crate) fn tint_of(op: &Value) -> Res<Tint<'_>> {
    Ok(Tint {
        times: numbers(op, "multiply")?.unwrap_or([1.; 3]),
        plus: numbers(op, "add")?.unwrap_or_default(),
        alpha: number(op, "alpha")?.unwrap_or(1.),
        visual: op["visual"].as_str(),
        texture: op["texture"].as_str(),
    })
}

pub(crate) fn which(op: &Value) -> Res<Which> {
    let mut out = Which {
        batches: batches(op)?,
        ..Which::default()
    };
    if let Some(all) = op["vertices"].as_object() {
        for (offset, list) in all {
            let list = list.as_array().and_then(|l| {
                l.iter()
                    .map(|v| v.as_u64().map(|v| v as usize))
                    .collect::<Option<Vec<_>>>()
            });
            let (Ok(offset), Some(list)) = (offset.parse(), list) else {
                return Err("\"vertices\" is {geometryOffset: [indices]}.".into());
            };
            out.vertices.insert(offset, list);
        }
    }
    Ok(out)
}

/// What a transform edit does: `matrix`, or `scale`, `rotate` (degrees about X, Y and Z) and `translate` about a
/// pivot, which is the middle of what is moved when none is given.
pub fn transform(op: &Value, pivot: impl Fn() -> Res<Vec3>) -> Res<Matrix> {
    if let Some(m) = numbers(op, "matrix")? {
        return Ok(m);
    }
    let scale = match op["scale"].as_f64() {
        Some(s) => [s as f32; 3],
        None => numbers(op, "scale")?.unwrap_or([1.; 3]),
    };
    let turns = numbers::<3>(op, "rotate")?.unwrap_or_default();
    let by = numbers::<3>(op, "translate")?.unwrap_or_default();
    let mut m = IDENTITY;
    for k in 0..3 {
        m[k * 5] = scale[k];
    }
    for (k, degrees) in turns.into_iter().enumerate() {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (a, b) = ((k + 1) % 3, (k + 2) % 3);
        let mut turn = IDENTITY;
        turn[a * 5] = cos;
        turn[a * 4 + b] = sin;
        turn[b * 4 + a] = -sin;
        turn[b * 5] = cos;
        m = multiply(&turn, &m);
    }
    let pivot = match numbers(op, "pivot")? {
        Some(p) => p,
        None => pivot()?,
    };
    m = about(pivot, &m);
    for k in 0..3 {
        m[12 + k] += by[k];
    }
    Ok(m)
}

/// The mesh an edit brings: `shapes`, `obj` or `objPath`, `mesh`, or `primitive`.
pub fn mesh_of(op: &Value) -> Res<Mesh> {
    let mut m = if !op["shapes"].is_null() {
        shapes::build(&op["shapes"], numbers(op, "light")?)?
    } else if op["obj"].is_string() || op["objPath"].is_string() {
        let read;
        let source = match op["objPath"].as_str() {
            Some(path) => {
                read = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
                &read
            }
            None => text(op, "obj")?,
        };
        let up = op["yUp"] != false;
        let scale = number(op, "scale")?.unwrap_or(1.);
        obj::parse(
            source,
            up,
            scale,
            numbers(op, "offset")?.unwrap_or_default(),
        )?
        .0
    } else if op["mesh"].is_object() {
        let v = &op["mesh"];
        let wrong = "\"mesh\" is {positions: [[x, y, z]], triangles: [[a, b, c]], normals?, uvs?, colors?}.";
        fn all<const N: usize>(v: &Value) -> Option<Vec<[f32; N]>> {
            let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
            list.iter().map(|v| some(v)?).collect()
        }
        let read = || {
            Some(Mesh {
                positions: all(&v["positions"])?,
                normals: all(&v["normals"])?,
                uvs: all(&v["uvs"])?,
                colors: all::<4>(&v["colors"])?
                    .into_iter()
                    .map(|c| c.map(byte))
                    .collect(),
                triangles: all::<3>(&v["triangles"])?
                    .into_iter()
                    .map(|t| t.map(|i| i as u32))
                    .collect(),
            })
        };
        let m = read().ok_or(wrong)?;
        let count = m.positions.len();
        let fits = |n: usize| n == 0 || n == count;
        let inside = m.triangles.iter().flatten().all(|i| (*i as usize) < count);
        if !inside || !fits(m.normals.len()) || !fits(m.uvs.len()) || !fits(m.colors.len()) {
            return Err(wrong.into());
        }
        m
    } else if op["primitive"].is_object() {
        let v = &op["primitive"];
        let kind = v["kind"].as_str().unwrap_or("cube");
        let center = numbers(v, "center")?.unwrap_or_default();
        obj::primitive(kind, number(v, "size")?.unwrap_or(2.), center)?
    } else {
        return Err(
            "This edit needs \"shapes\", \"obj\", \"objPath\", \"mesh\" or \"primitive\".".into(),
        );
    };
    m.fill();
    if let Some(units) = number(op, "uvTile")? {
        return tiling::project(&m, units, numbers(op, "uvOffset")?.unwrap_or_default());
    }
    match &op["uvScale"] {
        Value::Null => Ok(m),
        Value::Number(n) => tiling::scale(&m, [n.as_f64().unwrap_or_default() as f32; 2]),
        _ => tiling::scale(&m, numbers(op, "uvScale")?.unwrap_or([1.; 2])),
    }
}

/// The map's light, or the one an edit gives as `ambient` and `lights`.
fn lighting(p: &Package, op: &Value) -> Res<Lighting> {
    let read = |v: &Value| Lighting {
        ambient: some(&v["ambient"]).flatten().unwrap_or_default(),
        lights: v["lights"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["active"] != false)
            .filter_map(|l| {
                let way: Vec3 = some(&l["dir"]).flatten()?;
                Some((some(&l["rgb"]).flatten()?, mesh::unit(way)))
            })
            .collect(),
    };
    if !op["ambient"].is_null() || !op["lights"].is_null() {
        return Ok(read(op));
    }
    let light = read(&mission::tables(p)?["world"]);
    if light.ambient == [0.; 3] && light.lights.is_empty() {
        return Err(
            "The package's tables have no light: give \"ambient\" and \"lights\", [{rgb, dir}]."
                .into(),
        );
    }
    Ok(light)
}

/// A model's box in its definition and in every place it has, made what it draws.
pub fn fit_bounds(p: &Package, model: &Model) -> Res<(Changed, [Vec3; 2], usize)> {
    let (own, node) = p
        .definition(model)
        .ok_or_else(|| format!("{} has no definition in the scene.", model.name))?;
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for c in p.mesh(model)? {
        // A drawing that is hidden is a speck, and does not count.
        if c.positions.windows(2).all(|p| p[0] == p[1]) {
            continue;
        }
        for v in &c.positions {
            for k in 0..3 {
                low[k] = low[k].min(v[k]);
                high[k] = high[k].max(v[k]);
            }
        }
    }
    if low[0] > high[0] {
        return Err(format!("{} draws nothing.", model.name));
    }
    let (mut changed, mut placed) = (Changed::new(), 0);
    for f in p.files().iter().filter(|f| f.role == Role::Scene) {
        let z = f.zed()?;
        let s = Scene::new(z);
        let mut targets = BTreeSet::new();
        for i in 0..z.nodes.len() {
            let is_own = f.name == own.name && i == node;
            let is_placed = s.is_node(i)
                && Some(s.reference(i))
                    .filter(|r| !r.is_empty())
                    .and_then(|r| p.resolve(&r))
                    .is_some_and(|m| m.archive == model.archive && m.name == model.name);
            placed += usize::from(is_placed);
            if (is_own || is_placed)
                && let Some(at) = z.child(i, "nparams")
                && z.nodes[at].data.len() >= 88
            {
                targets.insert(at);
            }
        }
        let mut data = f.data.to_vec();
        for at in &targets {
            let mut d = z.nodes[*at].data.clone();
            for (k, v) in low.iter().chain(&high).enumerate() {
                put_f32(&mut d, 64 + k * 4, *v);
            }
            data = splice(&data, *at, &d)?;
        }
        if !targets.is_empty() {
            changed.push((f.name.clone(), data));
        }
    }
    Ok((changed, [low, high], placed))
}

fn regions(op: &Value, parts: &BTreeSet<String>) -> Res<Vec<Region>> {
    let list = op["regions"].as_array().filter(|l| !l.is_empty()).ok_or(
        "This edit needs \"regions\", [{parts | all, color?, fill?, strength?, uv?, grit?}].",
    )?;
    list.iter()
        .map(|r| {
            let own = if r["all"] == true {
                parts.clone()
            } else {
                let names = crate::ops::list(r, "parts", |v| v.as_str().map(str::to_lowercase))?;
                let own: BTreeSet<String> = parts
                    .iter()
                    .filter(|p| names.contains(&p.to_lowercase()))
                    .cloned()
                    .collect();
                if own.is_empty() {
                    let all: Vec<&str> = parts.iter().map(String::as_str).collect();
                    return Err(format!(
                        "A region names no part there is: {}.",
                        all.join(", ")
                    ));
                }
                own
            };
            let g = &r["grit"];
            let much = |key: &str| Ok::<_, String>(number(g, key)?.unwrap_or(0.).clamp(0., 1.));
            Ok(Region {
                parts: own,
                color: numbers(r, "color")?,
                fill: r["fill"] == true,
                strength: number(r, "strength")?.unwrap_or(1.).clamp(0., 1.),
                within: numbers(r, "uv")?,
                grit: g
                    .is_object()
                    .then(|| {
                        Ok::<_, String>(Grit {
                            weave: much("weave")?,
                            grime: much("grime")?,
                            wear: much("wear")?,
                            stitch: much("stitch")?,
                            scale: number(g, "scale")?.unwrap_or(24.),
                            seed: g["seed"].as_i64().unwrap_or(1) as i32,
                        })
                    })
                    .transpose()?,
            })
        })
        .collect()
}

fn brought(what: &str, i: import::Imported) -> Made {
    let answer = json!({
        "archive": i.archive, "name": i.name, "models": i.models, "textures": i.textures,
        "reused": i.reused, "renamed": i.renamed, "palettes": i.palettes, "warnings": i.warnings,
    });
    Ok((format!("Import {what} {}", i.name), i.changed, answer))
}

/// Makes an edit of a model, a texture or a palette; none when it is not one.
pub fn make(p: &Package, op: &Value) -> Option<Made> {
    let none = || json!({});
    let made = || -> Made {
        match op["op"].as_str().unwrap_or_default() {
            "setVertices" => {
                let (m, changes) = (model_of(p, op)?, changes(op)?);
                let count: usize = changes.values().map(Vec::len).sum();
                let label = format!("Change {count} vertices of {}", m.name);
                Ok((label, vertices::set(p, m, &changes)?, none()))
            }
            "transformVertices" => {
                let (m, which) = (model_of(p, op)?, which(op)?);
                let by = transform(op, || which.middle(&p.mesh(m)?))?;
                let label = format!("Move parts of {}", m.name);
                Ok((label, vertices::transform(p, m, &by, &which)?, none()))
            }
            "flipFaces" => {
                let m = model_of(p, op)?;
                let label = format!("Turn {} inside out", m.name);
                Ok((label, vertices::flip(p, m, &which(op)?)?, none()))
            }
            "tintVertexColors" => {
                let m = model_of(p, op)?;
                let tint = tint_of(op)?;
                let label = format!("Tint {}", m.name);
                Ok((label, vertices::tint(p, m, &tint)?, none()))
            }
            "bakeLighting" => {
                let m = model_of(p, op)?;
                let (scale, tint) = (number(op, "scale")?, numbers(op, "tint")?);
                let changes = vertices::bake_light(
                    &p.mesh(m)?,
                    &lighting(p, op)?,
                    scale.unwrap_or(0.5),
                    tint.unwrap_or([1.; 3]),
                    &batches(op)?,
                );
                if changes.is_empty() {
                    return Err(format!("{} has no colours of its own to light.", m.name));
                }
                let label = format!("Light {}", m.name);
                Ok((label, vertices::set(p, m, &changes)?, none()))
            }
            "bakeOcclusion" => {
                let m = model_of(p, op)?;
                let shade = Shade {
                    rays: op["rays"].as_u64().unwrap_or(32) as usize,
                    distance: number(op, "distance")?.unwrap_or(0.),
                    strength: number(op, "strength")?.unwrap_or(0.6),
                };
                let (changes, mean, far) =
                    vertices::bake_shade(&p.mesh(m)?, &shade, &batches(op)?)?;
                let answer = json!({ "meanOcclusion": mean, "distance": far });
                let label = format!("Shade {}", m.name);
                Ok((label, vertices::set(p, m, &changes)?, answer))
            }
            "addMesh" => {
                let m = model_of(p, op)?;
                let mut mesh = mesh_of(op)?;
                let before = mesh.triangles.len();
                if let Some(ratio) = number(op, "simplify")? {
                    mesh = decimate::simplify(&mesh, ratio);
                }
                let texture = text(op, "texture")?;
                if !p.has_texture(texture) {
                    return Err(format!("The package has no texture {texture}."));
                }
                let visual = match op["visual"].as_str() {
                    Some(v) => v.to_owned(),
                    None => {
                        let first = p.mesh(m)?.into_iter().next();
                        first.ok_or("The model draws nothing.")?.visual
                    }
                };
                let count = mesh.triangles.len();
                let label = format!("Add {count} triangles to {}", m.name);
                let changed = topology::add(p, m, &visual, texture, &mesh, op["replace"] == true)?;
                let answer = json!({
                    "visual": visual, "vertices": mesh.positions.len(), "triangles": count, "before": before,
                });
                Ok((label, changed, answer))
            }
            "fitBounds" => {
                let m = model_of(p, op)?;
                let (changed, [low, high], placed) = fit_bounds(p, m)?;
                let answer = json!({ "min": low, "max": high, "placed": placed });
                Ok((format!("Fit the box of {}", m.name), changed, answer))
            }
            kind @ ("newProp" | "newWeapon") => {
                let like = json!({ "model": op["template"], "archive": op["archive"] });
                let like = model_of(p, &like)?;
                let name = text(op, "name")?.trim();
                let (changed, scene) = import::copy(p, like, name)?;
                let what = if kind == "newProp" { "prop" } else { "weapon" };
                let answer = json!({ "archive": like.archive, "model": name, "scene": scene });
                Ok((format!("New {what} {name}"), changed, answer))
            }
            "importModel" => {
                let from = Package::open(Path::new(text(op, "source")?))?;
                let named = json!({ "model": op["name"], "archive": op["archive"] });
                let m = model_of(&from, &named)?;
                let (to, name) = (op["targetArchive"].as_str(), op["newName"].as_str());
                brought("model", import::model(p, &from, m, to, name)?)
            }
            "importTexture" => {
                let from = Package::open(Path::new(text(op, "source")?))?;
                let got = import::texture(
                    p,
                    &from,
                    text(op, "name")?,
                    op["sourceNamespace"].as_str(),
                    op["namespace"].as_str(),
                    op["newName"].as_str(),
                )?;
                brought("texture", got)
            }
            "addTexture" => {
                let size = |key: &str| op[key].as_u64().map(|v| v as usize);
                let picture = match &op["materials"] {
                    Value::Null => Picture::of(op)?,
                    list => Picture::new(shapes::SKIN, shapes::SKIN, shapes::skin(list)?),
                };
                let new = New {
                    name: text(op, "name")?,
                    namespace: op["namespace"].as_str(),
                    width: size("width"),
                    height: size("height"),
                    most: size("maxSize").unwrap_or(256).clamp(8, 512),
                    palette: op["paletteId"].as_u64().map(|v| v as u32),
                    like: None,
                };
                let a = pictures::add_texture(p, &picture, &new)?;
                let answer = json!({
                    "archive": a.archive, "name": a.name, "width": a.size[0], "height": a.size[1],
                    "paletteId": a.palette, "newPalette": a.new_palette, "bits": if a.wide { 32 } else { 16 },
                });
                Ok((format!("Add texture {}", a.name), a.changed, answer))
            }
            "addPalette" => {
                let picture = Picture::of(op)?;
                let wide = op["is16"].as_bool().map(|b| !b);
                let (changed, id, archive) =
                    pictures::add_palette(p, &picture, op["namespace"].as_str(), wide)?;
                let answer = json!({ "paletteId": id, "archive": archive });
                Ok((format!("Add palette {id}"), changed, answer))
            }
            "setPalette" => {
                let (archive, id) = (text(op, "archive")?, index(op, "id")? as u32);
                let colors = match op["colors"].as_array() {
                    Some(list) => {
                        let list: Option<Vec<[f32; 4]>> = list.iter().map(|c| some(c)?).collect();
                        let list = list.filter(|l| l.len() == 256);
                        let list = list.ok_or("\"colors\" is a list of 256 [r, g, b, a].")?;
                        std::array::from_fn(|i| list[i].map(byte))
                    }
                    None => crate::zipper::encode::colors_of(&Picture::of(op)?.rgba),
                };
                let changed = pictures::set_palette(p, archive, id, &colors)?;
                Ok((format!("Change palette {id}"), changed, none()))
            }
            "replaceTexture" => {
                let (name, picture) = (text(op, "texture")?, Picture::of(op)?);
                let changed = pictures::replace(p, name, op["namespace"].as_str(), &picture)?;
                Ok((format!("Replace texture {name}"), changed, none()))
            }
            "paintTexture" => {
                let (m, name) = (model_of(p, op)?, text(op, "texture")?);
                let own = p.texture_namespace(&m.namespace).map(str::to_owned);
                let ns = op["namespace"].as_str().or(own.as_deref());
                let (t, ns) = p.texture(name, ns)?;
                let pieces = paint::pieces(&p.mesh(m)?, name);
                if pieces.is_empty() {
                    return Err(format!("{} draws nothing with {name}.", m.name));
                }
                let parts: BTreeSet<String> = pieces.iter().map(|p| p.part.clone()).collect();
                let regions = regions(op, &parts)?;
                let mut picture = Picture::new(t.header.width, t.header.height, t.rgba);
                let pixels = paint::paint(&mut picture, &pieces, &regions);
                let changed = pictures::replace(p, name, Some(ns), &picture)?;
                Ok((
                    format!("Paint {name}"),
                    changed,
                    json!({ "pixels": pixels }),
                ))
            }
            _ => Err(String::new()),
        }
    };
    match made() {
        Err(e) if e.is_empty() => None,
        made => Some(made),
    }
}

/// A model's triangles by the batches they are in, with every number when `arrays`.
pub fn mesh_json(p: &Package, op: &Value) -> Res<Value> {
    let m = model_of(p, op)?;
    let mut chunks = Vec::new();
    for c in p.mesh(m)? {
        let mut v = json!({
            "geometryOffset": c.offset, "visual": c.visual, "node": c.node, "texture": c.texture,
            "vertices": c.positions.len(), "triangles": c.triangles.len(), "hasColors": c.colors.is_some(),
            "matrix": c.matrix,
        });
        if op["arrays"] == true {
            v["positions"] = json!(c.positions);
            v["normals"] = json!(c.normals);
            v["uvs"] = json!(c.uvs);
            v["colors"] = json!(c.colors);
            v["faces"] = json!(c.triangles);
        }
        chunks.push(v);
    }
    Ok(json!({ "archive": m.archive, "model": m.name, "chunks": chunks }))
}

/// A texture with where a model draws it, and each part's colour in the picture and place.
pub fn uv_layout(p: &Package, op: &Value) -> Res<(Picture, Value)> {
    let (m, name) = (model_of(p, op)?, text(op, "texture")?);
    let own = p.texture_namespace(&m.namespace).map(str::to_owned);
    let (t, _) = p.texture(name, own.as_deref())?;
    let pieces = paint::pieces(&p.mesh(m)?, name);
    if pieces.is_empty() {
        return Err(format!("{} draws nothing with {name}.", m.name));
    }
    let parts: BTreeSet<String> = pieces.iter().map(|p| p.part.clone()).collect();
    let colors = paint::colors(&parts);
    let list: Vec<Value> = parts
        .iter()
        .map(|part| {
            let own: Vec<_> = pieces.iter().filter(|p| p.part == *part).collect();
            let all = || own.iter().flat_map(|p| p.uv);
            let end = |k: usize, f: fn(f32, f32) -> f32, from| all().map(|v| v[k]).fold(from, f);
            json!({
                "part": part, "color": colors[part], "triangles": own.len(),
                "uv": [end(0, f32::min, f32::MAX), end(1, f32::min, f32::MAX),
                       end(0, f32::max, f32::MIN), end(1, f32::max, f32::MIN)],
            })
        })
        .collect();
    let picture = Picture::new(t.header.width, t.header.height, t.rgba);
    let size = [picture.width, picture.height];
    let drawn = paint::layout(&picture, &pieces, &colors, 512);
    Ok((
        drawn,
        json!({ "texture": name, "width": size[0], "height": size[1], "parts": list }),
    ))
}

fn as_mesh(c: &Chunk) -> Mesh {
    Mesh {
        positions: c.positions.clone(),
        normals: c.normals.clone(),
        uvs: c.uvs.clone(),
        colors: vec![GREY; c.positions.len()],
        triangles: c.triangles.iter().map(|t| t.map(u32::from)).collect(),
    }
}

/// The files of a model as OBJ: it, its materials and its textures as PNG.
pub fn to_obj(p: &Package, m: &Model) -> Res<Vec<(String, Vec<u8>)>> {
    let mesh = p.mesh(m)?;
    let mut parts: Vec<Part> = Vec::new();
    for c in &mesh {
        let texture = c.texture.as_deref().unwrap_or("none");
        let lines = vec![
            format!("g {}_{}", c.visual, c.offset),
            format!("usemtl {texture}"),
        ];
        parts.push((lines, as_mesh(c)));
    }
    let library = format!("{}.mtl", m.name);
    let mut out = vec![(
        format!("{}.obj", m.name),
        obj::write(Some(&library), &parts).into_bytes(),
    )];
    let ns = p.texture_namespace(&m.namespace).map(str::to_owned);
    let mut materials = String::new();
    let used: BTreeMap<String, ()> = mesh
        .iter()
        .map(|c| (c.texture.clone().unwrap_or("none".into()), ()))
        .collect();
    for name in used.into_keys() {
        materials += &format!("newmtl {name}\nKd 1 1 1\n");
        if let Ok((t, _)) = p.texture(&name, ns.as_deref()) {
            let file = format!("{}.png", name.trim_end_matches(".tif"));
            materials += &format!("map_Kd {file}\n");
            let picture = Picture::new(t.header.width, t.header.height, t.rgba);
            out.push((file, picture.to_png()?));
        }
    }
    out.push((library, materials.into_bytes()));
    Ok(out)
}

/// Writes a model as OBJ into a folder.
pub fn export_obj(p: &Package, m: &Model, folder: &Path) -> Res<Vec<PathBuf>> {
    let files = to_obj(p, m)?;
    let failed = |e: std::io::Error| format!("{} cannot be written: {e}", folder.display());
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut out = Vec::new();
    for (name, data) in files {
        let path = folder.join(name);
        std::fs::write(&path, data).map_err(failed)?;
        out.push(path);
    }
    Ok(out)
}

/// Softens an OBJ, keeping its groups and materials. `brushes` first scale what is near a place.
pub fn round_obj(source: &str, op: &Value) -> Res<(String, usize, usize)> {
    let levels = op["levels"].as_u64().unwrap_or(1);
    let crease = number(op, "crease")?.unwrap_or(105.);
    let strength = number(op, "strength")?.unwrap_or(0.75);
    if !(1..=2).contains(&levels)
        || !(0. ..=180.).contains(&crease)
        || !(0. ..=1.).contains(&strength)
    {
        return Err(
            "\"levels\" is 1 or 2, \"crease\" 0 to 180 degrees and \"strength\" 0 to 1.".into(),
        );
    }
    let (mut m, lines) = obj::parse(source, true, 1., [0.; 3])?;
    let before = m.triangles.len();
    let each = 1 << (2 * levels);
    if before * each > 250_000 {
        return Err("That would make more than 250,000 triangles.".into());
    }
    for b in op["brushes"].as_array().into_iter().flatten() {
        let read = |key: &str| {
            numbers::<3>(b, key)?
                .ok_or("A brush has \"center\", \"radius\" and \"scale\", [x, y, z].".to_owned())
        };
        let (center, radius, scale) = (read("center")?, read("radius")?, read("scale")?);
        if radius.iter().chain(&scale).any(|v| *v <= 0.) {
            return Err("A brush's \"radius\" and \"scale\" are more than 0.".into());
        }
        for p in &mut m.positions {
            let far = (0..3)
                .map(|k| ((p[k] - center[k]) / radius[k]).powi(2))
                .sum::<f32>();
            let t = 1. - far.sqrt().min(1.);
            // Nothing breaks at its edge.
            let much = t * t * (3. - 2. * t);
            for k in 0..3 {
                p[k] += (p[k] - center[k]) * (scale[k] - 1.) * much;
            }
        }
    }
    let m = refine::refine(m, levels as usize, crease, None, strength);
    // Every face became `each`, in their order, so what was before one still is.
    let library = lines.iter().find_map(|(_, l)| l.strip_prefix("mtllib "));
    let mut parts: Vec<Part> = Vec::new();
    let mut cuts: Vec<usize> = lines.iter().map(|(at, _)| at * each).collect();
    cuts.extend([0, m.triangles.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    for (from, to) in cuts.iter().zip(cuts.iter().skip(1)) {
        let own = lines
            .iter()
            .filter(|(at, l)| at * each == *from && !l.starts_with("mtllib"))
            .map(|(_, l)| l.clone())
            .collect();
        let mut part = Mesh {
            triangles: m.triangles[*from..*to].to_vec(),
            ..Mesh::default()
        };
        if *from == 0 {
            part = Mesh {
                triangles: part.triangles,
                ..m.clone()
            };
        }
        parts.push((own, part));
    }
    // The first part has all the vertices; the others' faces count from them.
    let mut all = String::new();
    if let Some(first) = parts.first() {
        all = obj::write(library, std::slice::from_ref(first));
    }
    for (lines, part) in parts.iter().skip(1) {
        all += &obj::write(None, &[(lines.clone(), part.clone())]);
    }
    Ok((all, before, m.triangles.len()))
}

/// A palette's colours, for a list of them.
pub fn palette(p: &Package, archive: &str, id: u32) -> Res<[[u8; 4]; 256]> {
    let z = p.file(archive)?.zed()?;
    let at = z
        .find(&format!("texpal_{id}"))
        .and_then(|i| z.child(i, "buf"))
        .ok_or_else(|| format!("{archive} has no palette texpal_{id}."))?;
    parse_palette(&z.nodes[at].data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, session::Session};

    fn open(dir: &Folder) -> Session {
        Session::open(&dir.zdb()).unwrap()
    }

    fn base64(data: &[u8]) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in data.chunks(3) {
            let v = (0..3).fold(0u32, |v, i| v << 8 | c.get(i).copied().unwrap_or(0) as u32);
            for i in 0..=c.len() {
                out.push(DIGITS[(v >> (18 - i * 6) & 63) as usize] as char);
            }
        }
        out
    }

    fn bounds(s: &Session, name: &str) -> [Vec3; 2] {
        let m = s.package.resolve(name).unwrap();
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in s.package.mesh(m).unwrap().iter().flat_map(|c| &c.positions) {
            for k in 0..3 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        [low, high]
    }

    #[test]
    fn a_model_is_moved_turned_and_mirrored() {
        let dir = Folder::new("models-move");
        let mut s = open(&dir);
        let [low, high] = bounds(&s, "crate");
        let old = s.package.file("TST_MDL.ZED").unwrap().data.clone();
        s.edit(&json!({"op": "transformVertices", "model": "crate", "scale": [2, 1, 1], "translate": [0, 3, 0]}))
            .unwrap();
        let [l, h] = bounds(&s, "crate");
        assert!((h[0] - l[0] - 2. * (high[0] - low[0])).abs() < 0.01);
        assert!((l[1] - low[1] - 3.).abs() < 0.01);
        s.undo().unwrap();
        assert_eq!(s.package.file("TST_MDL.ZED").unwrap().data, old);
        let outwards = |s: &Session| {
            let m = s.package.resolve("crate").unwrap();
            let mesh = s.package.mesh(m).unwrap();
            mesh.iter()
                .flat_map(|c| {
                    c.triangles.iter().map(|t| {
                        let [a, b, d] = t.map(|i| c.positions[i as usize]);
                        crate::scene::dot(a, crate::scene::cross(b, d))
                    })
                })
                .sum::<f32>()
        };
        let volume = outwards(&s);
        s.edit(&json!({"op": "transformVertices", "model": "crate", "scale": [-1, 1, 1]}))
            .unwrap();
        assert!((outwards(&s) - volume).abs() < volume.abs() * 0.01);
        s.edit(&json!({"op": "flipFaces", "model": "crate"}))
            .unwrap();
        assert!((outwards(&s) + volume).abs() < volume.abs() * 0.01);
        assert!(
            s.edit(&json!({"op": "transformVertices", "model": "crate", "scale": 0}))
                .is_err()
        );
        // Far away, the numbers a vertex is stored in have to grow.
        s.edit(&json!({"op": "transformVertices", "model": "crate", "translate": [9000, 0, 0]}))
            .unwrap();
        assert!((bounds(&s, "crate")[1][0] - 9000. - high[0]).abs() < 1.);
    }

    #[test]
    fn vertices_are_set_lit_shaded_and_tinted() {
        let dir = Folder::new("models-vertices");
        let mut s = open(&dir);
        let mesh = |s: &Session| {
            let m = s.package.resolve("crate").unwrap();
            s.package.mesh(m).unwrap().remove(0)
        };
        let at = mesh(&s).offset;
        s.edit(&json!({"op": "setVertices", "model": "crate", "geometryOffset": at, "vertices": [
            {"i": 2, "position": [1, 5, 1], "uv": [0.5, -0.25], "color": [10, 20, 30, 128], "normal": [0, 0, 1]},
        ]}))
        .unwrap();
        let c = mesh(&s);
        assert_eq!((c.positions[2], c.uvs[2]), ([1., 5., 1.], [0.5, -0.25]));
        assert_eq!(c.colors.as_ref().unwrap()[2], [10, 20, 30, 128]);
        assert!(c.normals[2][2] > 0.99);
        let light = json!({"op": "bakeLighting", "model": "crate", "ambient": [100, 100, 100],
                           "lights": [{"rgb": [100, 0, 0], "dir": [0, 0, -1]}]});
        s.edit(&light).unwrap();
        assert_eq!(mesh(&s).colors.unwrap()[2], [100, 50, 50, 128]);
        s.edit(&json!({"op": "tintVertexColors", "model": "crate", "multiply": [1, 2, 1], "add": [5, 0, 0]}))
            .unwrap();
        assert_eq!(mesh(&s).colors.unwrap()[2], [105, 100, 50, 128]);
        let shade = s
            .edit(&json!({"op": "bakeOcclusion", "model": "crate"}))
            .unwrap();
        assert!(shade["meanOcclusion"].as_f64().is_some());
        assert!(
            s.edit(&json!({"op": "setVertices", "model": "crate", "geometryOffset": 4, "vertices": [{"i": 0}]}))
                .is_err()
        );
    }

    #[test]
    fn meshes_are_added_and_the_box_follows() {
        let dir = Folder::new("models-add");
        let mut s = open(&dir);
        let a = s
            .edit(
                &json!({"op": "addMesh", "model": "crate", "texture": "wood.tif", "replace": true,
                "shapes": [{"kind": "sphere", "radius": 6, "center": [0, 6, 0]}]}),
            )
            .unwrap();
        assert!(a["triangles"].as_u64().unwrap() > 100);
        let [low, high] = bounds(&s, "crate");
        assert!(low[1].abs() < 0.1 && (high[1] - 12.).abs() < 0.1);
        let fit = s
            .edit(&json!({"op": "fitBounds", "model": "crate"}))
            .unwrap();
        assert_eq!(fit["placed"], 2);
        let z = s.package.map_file().unwrap().zed().unwrap();
        let at = z.nodes.iter().position(|n| n.name == "crate_1").unwrap();
        let at = z.child(at, "nparams").unwrap();
        let room = crate::zipper::geo::bounds(&z.nodes[at].data).unwrap();
        assert!((room[1][1] - 12.).abs() < 0.1);
        for bad in [
            json!({"op": "addMesh", "model": "crate", "texture": "wood.tif"}),
            json!({"op": "addMesh", "model": "crate", "texture": "none.tif", "primitive": {"kind": "cube"}}),
            json!({"op": "addMesh", "model": "crate", "texture": "wood.tif",
                   "mesh": {"positions": [[0,0,0]], "triangles": [[0,1,2]]}}),
        ] {
            assert!(s.edit(&bad).is_err());
        }
    }

    #[test]
    fn textures_and_palettes_are_added_replaced_and_painted() {
        let dir = Folder::new("models-textures");
        let mut s = open(&dir);
        let red = Picture::new(16, 16, [250, 0, 0, 255].repeat(256));
        let png = base64(&red.to_png().unwrap());
        let a = s
            .edit(&json!({"op": "addTexture", "name": "red", "pngBase64": png}))
            .unwrap();
        assert_eq!((&a["name"], &a["width"]), (&json!("red.tif"), &json!(16)));
        let (t, _) = s.package.texture("red.tif", None).unwrap();
        assert!(t.palette_found && t.rgba[..4] == [250, 0, 0, 255]);
        assert!(
            s.edit(&json!({"op": "addTexture", "name": "red", "pngBase64": png}))
                .is_err()
        );
        s.edit(&json!({"op": "retexture", "model": "crate", "from": "wood.tif", "to": "red.tif"}))
            .unwrap();
        s.edit(&json!({"op": "paintTexture", "model": "crate", "texture": "red.tif",
            "regions": [{"all": true, "color": [0, 0, 200], "fill": true, "grit": {"grime": 0.3, "wear": 0.5}}]}))
            .unwrap();
        let (t, _) = s.package.texture("red.tif", None).unwrap();
        assert!(t.rgba[2] > 90 && t.rgba[0] < 120);
        let (picture, about) =
            uv_layout(&s.package, &json!({"model": "crate", "texture": "red.tif"})).unwrap();
        assert_eq!(picture.width, 512);
        assert_eq!(about["parts"].as_array().unwrap().len(), 1);
        s.edit(&json!({"op": "replaceTexture", "texture": "red.tif", "pngBase64": png}))
            .unwrap();
        let (t, _) = s.package.texture("red.tif", None).unwrap();
        assert_eq!(t.rgba[..4], [250, 0, 0, 255]);
        let n = s
            .edit(&json!({"op": "addPalette", "pngBase64": png}))
            .unwrap();
        let id = n["paletteId"].as_u64().unwrap();
        let archive = n["archive"].as_str().unwrap();
        let colors = vec![[0, 255, 0, 255]; 256];
        s.edit(&json!({"op": "setPalette", "archive": archive, "id": id, "colors": colors}))
            .unwrap();
        let p = palette(&s.package, archive, id as u32).unwrap();
        assert!(p.iter().all(|c| *c == [0, 255, 0, 255]) || p[0][1] > 240);
    }

    #[test]
    fn models_come_from_another_package() {
        let (dir, other) = (Folder::new("models-to"), Folder::new("models-from"));
        let mut from = open(&other);
        let blue = Picture::new(4, 4, [0, 0, 250, 255].repeat(16));
        let png = base64(&blue.to_png().unwrap());
        from.edit(&json!({"op": "replaceTexture", "texture": "wood.tif", "pngBase64": png}))
            .unwrap();
        from.save(None).unwrap();
        let mut s = open(&dir);
        let source = from.path().to_str().unwrap();
        // The name is taken, and so is the texture's, by another picture.
        let mut op = json!({"op": "importModel", "source": source, "name": "crate"});
        assert!(s.edit(&op).is_err());
        op["newName"] = "bluebox".into();
        let a = s.edit(&op).unwrap();
        assert_eq!(a["renamed"][0][0], "wood.tif");
        let new = a["renamed"][0][1].as_str().unwrap();
        let m = s.package.resolve("bluebox").unwrap();
        assert_eq!(import::textures_of(&s.package, m).unwrap(), [new]);
        let (t, _) = s.package.texture(new, None).unwrap();
        assert!(t.palette_found && t.rgba[2] > 240);
        assert!(s.package.definition(m).is_some());
        s.edit(&json!({"op": "placeInstance", "model": "bluebox", "position": [0, 0, 0]}))
            .unwrap();
        s.edit(&json!({"op": "importTexture", "source": source, "name": "wood.tif", "newName": "sea.tif"}))
            .unwrap();
        assert!(s.package.has_texture("sea.tif"));
        s.edit(&json!({"op": "newProp", "template": "crate", "name": "chest"}))
            .unwrap();
        assert_eq!(bounds(&s, "chest"), bounds(&s, "crate"));
        s.save(None).unwrap();
        assert!(
            Session::open(s.path())
                .unwrap()
                .package
                .resolve("chest")
                .is_some()
        );
    }

    #[test]
    fn a_model_goes_out_as_obj_and_is_rounded() {
        let dir = Folder::new("models-obj");
        let s = open(&dir);
        let m = s.package.resolve("crate").unwrap();
        let files = to_obj(&s.package, m).unwrap();
        assert_eq!(files.len(), 3);
        let source = String::from_utf8(files[0].1.clone()).unwrap();
        let (out, before, after) = round_obj(&source, &json!({"levels": 1})).unwrap();
        assert_eq!(after, before * 4);
        let (m, lines) = obj::parse(&out, true, 1., [0.; 3]).unwrap();
        assert_eq!(m.triangles.len(), after);
        assert!(lines.iter().any(|(_, l)| l == "usemtl wood.tif"));
        assert!(round_obj(&source, &json!({"levels": 5})).is_err());
    }
}
