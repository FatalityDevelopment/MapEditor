//! An open package with its unsaved edits, and what can be undone. An edit is JSON with an `op`, the same from the
//! page as from an AI, and changes nothing on disk until [`Session::save`].

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use serde_json::{Value, json};

use crate::{
    Res,
    disc::Patched,
    guest::Outline,
    matrix::{position_of, scale_of, yaw_of},
    ops, people, prefabs, store,
    zipper::{
        edits::Changed,
        geo::{At, Instance, Kind, Scene, is_sky},
        package::{ModelKind, Package, Role, is_movable},
        points, save,
        texture::parse_header,
    },
};

/// More steps than this are forgotten, the oldest first: each keeps the files it changed.
const STEPS: usize = 200;

#[derive(Clone)]
struct Step {
    label: String,
    /// The files it changed, as they were on the other side of it.
    files: Vec<(String, Arc<[u8]>)>,
}

#[derive(Clone)]
pub struct Session {
    pub package: Package,
    /// The files as they are on disk.
    saved: HashMap<String, Arc<[u8]>>,
    modified: Option<SystemTime>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The folder prefabs are kept in.
    pub prefabs: Option<PathBuf>,
    /// The folder the user's presets for characters are kept in.
    pub presets: Option<PathBuf>,
    /// Goes up with every change, so that what is made from the package knows when it is old.
    pub revision: u64,
}

fn modified(path: &Path) -> Option<SystemTime> {
    store::modified(path)
}

/// The paths and regions of a map without their lines.
fn outlines(all: Vec<Outline>) -> Vec<Value> {
    let of = |o: Outline| {
        let points = || o.lines.iter().flatten();
        let middle = std::array::from_fn::<f32, 3, _>(|k| {
            points().map(|p| p[k]).sum::<f32>() / points().count().max(1) as f32
        });
        json!({
            "name": o.name, "about": o.about, "middle": middle,
            "kind": if o.is_region { "region" } else { "path" },
        })
    };
    all.into_iter().map(of).collect()
}

impl Session {
    pub fn open(path: &Path) -> Res<Self> {
        let package = Package::open(path)?;
        Ok(Self {
            saved: files_of(&package),
            modified: modified(&package.source),
            package,
            undo: Vec::new(),
            redo: Vec::new(),
            prefabs: None,
            presets: None,
            revision: 0,
        })
    }

    /// The package as it is on disk.
    pub fn saved(&self) -> Package {
        let mut out = self.package.clone();
        for (name, data) in &self.saved {
            let _ = out.replace(name, data.clone());
        }
        out
    }

    pub fn path(&self) -> &Path {
        &self.package.source
    }

    /// Whether the file was written by something else since it was read.
    pub fn is_stale(&self) -> bool {
        self.package.is_zdb && modified(self.path()) != self.modified
    }

    /// The files with unsaved edits.
    pub fn dirty(&self) -> Vec<String> {
        if self.package.guest.is_some() {
            // Only the files that were edited are kept.
            let edited = |(name, data): &(&String, &Arc<[u8]>)| {
                self.package.bytes(name).is_none_or(|now| now != **data)
            };
            let mut out: Vec<String> = self
                .saved
                .iter()
                .filter(edited)
                .map(|(name, _)| name.clone())
                .collect();
            out.sort();
            return out;
        }
        self.package
            .files()
            .iter()
            .filter(|f| {
                self.saved
                    .get(&f.name)
                    .is_none_or(|s| !Arc::ptr_eq(s, &f.data) && *s != f.data)
            })
            .map(|f| f.name.clone())
            .collect()
    }

    /// A file with edits as it is on disk.
    pub(crate) fn on_disk(&self, name: &str) -> Option<&Arc<[u8]>> {
        self.saved.get(name)
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    /// Every edit in order, those taken back after the others, and how many are made.
    pub fn steps(&self) -> (Vec<&str>, usize) {
        let all = self.undo.iter().chain(self.redo.iter().rev());
        (all.map(|s| s.label.as_str()).collect(), self.undo.len())
    }

    fn swap(package: &mut Package, step: &Step) -> Res<Step> {
        let files = step
            .files
            .iter()
            .map(|(name, data)| Ok((name.clone(), package.replace(name, data.clone())?)))
            .collect::<Res<_>>()?;
        Ok(Step {
            label: step.label.clone(),
            files,
        })
    }

    /// Takes the last edit back; its label.
    pub fn undo(&mut self) -> Res<String> {
        let step = self.undo.pop().ok_or("There is nothing to undo.")?;
        self.redo.push(Self::swap(&mut self.package, &step)?);
        self.revision += 1;
        Ok(step.label)
    }

    /// Goes to another of the maps the package holds; edits stay, and can be taken back from any of them.
    pub fn go(&mut self, id: &str) -> Res<()> {
        let g = self.package.guest.as_ref();
        self.package.guest = Some(g.ok_or("This package is of one map only.")?.go(id)?);
        self.revision += 1;
        Ok(())
    }

    /// Looks at the map at another hour.
    pub fn set_hour(&mut self, hour: u32) -> Res<()> {
        if hour > 23 {
            return Err("An hour is a number from 0 to 23.".into());
        }
        let g = self.package.guest.as_ref();
        let g = g.ok_or("The maps of this game are the same at every hour.")?;
        self.package.guest = Some(g.at_hour(hour)?);
        self.revision += 1;
        Ok(())
    }

    pub fn redo(&mut self) -> Res<String> {
        let step = self.redo.pop().ok_or("There is nothing to redo.")?;
        self.undo.push(Self::swap(&mut self.package, &step)?);
        self.revision += 1;
        Ok(step.label)
    }

    // -- edits

    /// Makes one edit. `{"op": "batch", "ops": [...]}` makes several as one step: all of them, or none.
    pub fn edit(&mut self, op: &Value) -> Res<Value> {
        if op["dryRun"] == true {
            let mut trial = self.clone();
            let mut op = op.clone();
            op["dryRun"] = false.into();
            return Ok(json!({ "dryRun": true, "wouldDo": trial.edit(&op)? }));
        }
        let mut package = self.package.clone();
        let mut before: Vec<(String, Arc<[u8]>)> = Vec::new();
        let (mut labels, mut results) = (Vec::new(), Vec::new());
        let batch = ["batch", "placePrefab", "applyCharacterPreset"]
            .contains(&op["op"].as_str().unwrap_or_default());
        let mut ops = Vec::new();
        self.flatten(op, 0, &mut ops)?;
        for (i, op) in ops.iter().enumerate() {
            let (label, changed, answer) = ops::make(&package, op).map_err(|e| {
                if batch {
                    format!("Edit {} of the batch failed, so none was made. {e}", i + 1)
                } else {
                    e
                }
            })?;
            for (name, data) in changed {
                if package.bytes(&name).is_some_and(|now| *now == *data) {
                    continue;
                }
                let old = package.replace(&name, data.into())?;
                if !before.iter().any(|(n, _)| *n == name) {
                    before.push((name, old));
                }
            }
            labels.push(label);
            results.push(answer);
        }
        let label = op["label"]
            .as_str()
            .map_or_else(|| labels.join("; "), str::to_owned);
        let changed: Vec<String> = before.iter().map(|(n, _)| n.clone()).collect();
        // An edit that found nothing to change is not a step.
        if !changed.is_empty() {
            self.package = package;
            self.keep(Step {
                label: label.clone(),
                files: before,
            });
        }
        let mut out = json!({
            "result": { "revision": self.revision, "description": label, "changed": changed },
        });
        if batch {
            out["results"] = results.into();
        } else if let Some(Value::Object(answer)) = results.pop() {
            out.as_object_mut().expect("an object").extend(answer);
        }
        Ok(out)
    }

    /// Makes a change that was worked out already, as one step.
    pub fn change(&mut self, label: String, changed: Changed) -> Res<()> {
        let mut package = self.package.clone();
        let mut files = Vec::new();
        for (name, data) in changed {
            files.push((name.clone(), package.replace(&name, data.into())?));
        }
        self.package = package;
        self.keep(Step { label, files });
        Ok(())
    }

    fn keep(&mut self, step: Step) {
        for (name, data) in &step.files {
            self.saved
                .entry(name.clone())
                .or_insert_with(|| data.clone());
        }
        self.undo.push(step);
        if self.undo.len() > STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.revision += 1;
    }

    /// The edits of a batch, those of the batches and prefabs in it too.
    fn flatten(&self, op: &Value, depth: usize, out: &mut Vec<Value>) -> Res<()> {
        let list = match op["op"].as_str() {
            Some("batch") => op["ops"]
                .as_array()
                .filter(|o| !o.is_empty())
                .ok_or("A batch needs \"ops\", a list of edits.")?
                .clone(),
            Some("placePrefab") => {
                let dir = self.prefabs.as_ref().ok_or("There are no prefabs here.")?;
                let name = ops::text(op, "prefab")?;
                let yaw = op["yaw"].as_f64().unwrap_or(0.) as f32;
                prefabs::edits(dir, name, ops::position(op)?, yaw)?
            }
            Some("applyCharacterPreset") => {
                people::preset_edits(&self.package, self.presets.as_deref(), op)?
            }
            _ => {
                out.push(op.clone());
                return Ok(());
            }
        };
        if depth > 8 {
            return Err("The batches are too deep in one another.".into());
        }
        list.iter()
            .try_for_each(|op| self.flatten(op, depth + 1, out))
    }

    // -- saving

    /// Writes the changed files: over the package, or to `to`, which leaves the package's own unsaved.
    pub fn save(&mut self, to: Option<&Path>) -> Res<Vec<PathBuf>> {
        let over = to.is_none_or(|t| t == self.path());
        let dirty = self.dirty();
        if over && dirty.is_empty() {
            return Ok(Vec::new());
        }
        if over && self.is_stale() {
            return Err(format!(
                "{} was changed by something else since it was opened. Save to another file, or close it and open it again.",
                self.path().display()
            ));
        }
        let written = save::write(&self.package, &dirty, to)?;
        if over {
            self.saved = match self.package.guest {
                None => files_of(&self.package),
                // The next edits start from these.
                Some(_) => HashMap::new(),
            };
            for (name, data) in self.undo.iter().chain(&self.redo).flat_map(|s| &s.files) {
                let now = self.package.bytes(name).unwrap_or_else(|| data.clone());
                self.saved.entry(name.clone()).or_insert(now);
            }
            self.modified = modified(self.path());
        }
        Ok(written)
    }

    /// Writes a copy of the disc image `disc`, or of the one the package is in, with the changed files.
    pub fn save_disc(&self, disc: Option<&Path>, to: &Path) -> Res<Patched> {
        let dirty = self.dirty();
        if dirty.is_empty() {
            return Err("There are no edits to put on a disc.".into());
        }
        save::write_disc(&self.package, &dirty, disc, to)
    }

    /// Writes the changed files as a memory card pack.
    pub fn save_pack(&self, name: &str, dir: &Path, card: Option<&Path>) -> Res<Vec<PathBuf>> {
        let dirty = self.dirty();
        if dirty.is_empty() {
            return Err("There are no edits to put in a pack.".into());
        }
        save::write_pack(&self.package, &dirty, name, dir, card)
    }

    // -- what an AI reads

    pub fn status(&self, id: &str) -> Value {
        let mut kinds: HashMap<&str, usize> = HashMap::new();
        for m in self.package.models() {
            *kinds.entry(m.kind.name()).or_default() += 1;
        }
        let guest = self.package.guest.as_ref();
        let maps: Vec<Value> = guest
            .map(|g| g.places())
            .unwrap_or_default()
            .iter()
            .map(|m| json!({ "map": m.id, "about": m.about }))
            .collect();
        json!({
            "session": id,
            "map": guest.and_then(|g| g.place()),
            "maps": maps,
            "hour": guest.and_then(|g| g.hour()),
            "path": self.path(),
            "isZdb": self.package.is_zdb,
            "mapNamespace": self.package.namespace,
            "revision": self.revision,
            "dirty": self.dirty(),
            "canUndo": self.undo_label(),
            "canRedo": self.redo_label(),
            "entries": self.package.count(),
            "game": self.package.game(),
            "missingLibraries": self.package.missing,
            "models": kinds,
        })
    }

    pub fn history(&self) -> Value {
        let list = |steps: &[Step]| -> Vec<Value> {
            steps
                .iter()
                .rev()
                .map(|s| {
                    let files: Vec<_> = s.files.iter().map(|(n, _)| n).collect();
                    json!({ "description": s.label, "changed": files })
                })
                .collect()
        };
        json!({
            "revision": self.revision,
            "dirty": self.dirty(),
            "undo": list(&self.undo),
            "redo": list(&self.redo),
        })
    }

    /// What the map places. `args`: kind, query, limit, offset.
    pub fn map_scene(&self, args: &Value) -> Res<Value> {
        let all = self.package.instances()?;
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for i in &all {
            *counts.entry(i.kind.name()).or_default() += 1;
        }
        let kind = args["kind"].as_str();
        let query = args["query"].as_str().unwrap_or_default().to_lowercase();
        let found: Vec<&Instance> = all
            .iter()
            .filter(|i| kind.is_none_or(|k| k == i.kind.name()))
            .filter(|i| {
                i.model.to_lowercase().contains(&query) || i.path.to_lowercase().contains(&query)
            })
            .collect();
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = args["limit"].as_u64().unwrap_or(500).clamp(1, 5000) as usize;
        let page: Vec<Value> = found
            .iter()
            .skip(offset)
            .take(limit)
            .map(|i| {
                let (key, at) = i.at.key();
                json!({
                    key: at,
                    "movable": is_movable(i),
                    "kind": i.kind.name(),
                    "model": i.model,
                    "instance": i.name,
                    "path": i.path,
                    "position": position_of(&i.matrix),
                    "yaw": yaw_of(&i.matrix),
                    "scale": scale_of(&i.matrix),
                    "matrix": i.matrix,
                    "resolved": i.resolved,
                })
            })
            .collect();
        let next = offset + page.len();
        Ok(json!({
            "sceneNamespace": self.package.map_file().ok().map(|f| &f.namespace),
            "counts": counts,
            "matched": found.len(),
            "offset": offset,
            "returned": page.len(),
            "nextOffset": (next < found.len()).then_some(next),
            "outlines": self.package.guest.as_ref().map(|g| outlines(g.outlines())),
            "instances": page,
        }))
    }

    pub fn map_points(&self) -> Res<Value> {
        let grid = match self.package.guest {
            Some(_) => None,
            None => {
                let grid = points::grid(&self.package.aimaps()?.data);
                Some(grid.ok_or("AIMAPS.MPS has no AI map.")?)
            }
        };
        let points: Vec<Value> = self
            .package
            .points()
            .into_iter()
            .map(|p| {
                json!({
                    "name": p.name, "team": p.team, "kind": p.kind.name(),
                    "x": p.x, "y": p.y, "z": p.z, "cell": p.cell,
                })
            })
            .collect();
        Ok(json!({
            "grid": grid.map(|grid| json!({
                "name": grid.name, "width": grid.width, "height": grid.height,
                "min": grid.min, "max": grid.max, "cellSize": [grid.scale_x, grid.scale_z],
            })),
            "points": points,
        }))
    }

    pub fn list_models(&self, args: &Value) -> Value {
        let is = |key: &str, v: &str| args[key].as_str().is_none_or(|a| a.eq_ignore_ascii_case(v));
        let query = args["query"].as_str().unwrap_or_default().to_lowercase();
        self.package
            .models()
            .iter()
            .filter(|m| is("kind", m.kind.name()) && is("archive", &m.archive))
            .filter(|m| m.name.to_lowercase().contains(&query))
            .map(|m| {
                json!({
                    "archive": m.archive, "name": m.name, "kind": m.kind.name(),
                    "namespace": m.namespace, "size": m.size, "visuals": m.visuals,
                })
            })
            .collect()
    }

    pub fn describe_model(&self, name: &str, archive: Option<&str>) -> Res<Value> {
        let p = &self.package;
        let model = match archive {
            Some(a) => p.model(a, name),
            None => p
                .models()
                .iter()
                .find(|m| m.name == name)
                .or_else(|| p.resolve(name)),
        }
        .ok_or_else(|| format!("The package has no model {name}."))?;
        // Where textures are looked for by the model, one of the name elsewhere is not the model's.
        let guest = p.guest.as_ref();
        let has = |t: &str| match guest.filter(|g| g.by_namespace()) {
            Some(g) => g.texture(t, Some(&model.namespace)).is_ok(),
            None => p.has_texture(t),
        };
        let chunks: Vec<Value> = p
            .mesh(model)?
            .into_iter()
            .map(|c| {
                json!({
                    "visual": c.visual, "node": c.node, "texture": c.texture,
                    "hasTexture": c.texture.as_deref().map(has),
                    "vertices": c.positions.len(), "triangles": c.triangles.len(),
                    "hasColors": c.colors.is_some(), "blend": c.blend,
                })
            })
            .collect();
        let definition = p
            .definition(model)
            .map(|(f, node)| json!({ "file": f.name, "geoIndex": node }));
        Ok(json!({
            "archive": model.archive, "name": model.name, "kind": model.kind.name(),
            "size": model.size, "definition": definition, "chunks": chunks,
            "skeleton": people::skeleton_json(p, model),
            "parts": guest.and_then(|g| g.parts(model)),
        }))
    }

    /// Every texture. `args`: model, those it can have where every model has its own; query, a part of the name.
    pub fn list_textures(&self, args: &Value) -> Res<Value> {
        const MOST: usize = 5000;
        let query = args["query"].as_str().unwrap_or_default().to_lowercase();
        let mut all = match args["model"].as_str() {
            Some(name) => {
                let own = |a: &str| self.package.model(a, name);
                let m = args["archive"]
                    .as_str()
                    .map_or_else(|| self.package.resolve(name), own);
                let m = m.ok_or_else(|| format!("The package has no model {name}."))?;
                self.package.textures_for(Some(m))
            }
            None => self.package.texture_list(),
        };
        all.retain(|t| t.name.to_lowercase().contains(&query));
        if all.len() > MOST {
            return Err(format!(
                "There are {} textures. Ask with \"model\", or with \"query\", a part of their names.",
                all.len()
            ));
        }
        Ok(all
            .into_iter()
            .map(|t| match t.header {
                Ok(h) => json!({
                    "name": t.name, "namespace": t.namespace, "archive": t.archive,
                    "width": h.width, "height": h.height, "bpp": h.bits(), "palette": h.palette,
                }),
                Err(e) => json!({ "name": t.name, "archive": t.archive, "problem": e }),
            })
            .collect())
    }

    /// Checks the map before it is saved or tried in the game.
    pub fn validate(&self, vram_budget: Option<u64>) -> Value {
        let p = &self.package;
        let mut v = Problems::default();
        let instances = p.instances().unwrap_or_else(|e| {
            v.add("error", "no-map-scene", e, json!({}));
            Vec::new()
        });
        let scene = p.map_file().ok().and_then(|f| f.zed().ok()).map(Scene::new);
        for i in &instances {
            let (key, index) = i.at.key();
            let at = json!({ key: index });
            let placed = matches!(i.kind, Kind::Reference | Kind::Clutter);
            if placed && !i.resolved {
                let text = format!(
                    "{} places {}, which the package does not have.",
                    i.name, i.model
                );
                v.add("error", "missing-model", text, at.clone());
            }
            if i.matrix.iter().any(|m| !m.is_finite()) {
                let text = format!("{} has a broken placement.", i.name);
                v.add("error", "bad-transform", text, at.clone());
            } else if scale_of(&i.matrix) < 1e-4 {
                let text = format!("{} has no size.", i.name);
                v.add("warning", "zero-scale", text, at.clone());
            }
            let At::Geo(node) = i.at else { continue };
            let solid = scene
                .as_ref()
                .is_none_or(|s| s.z.child(node, "di").is_some());
            let model = p.resolve(&i.model).map(|m| m.kind);
            if i.kind == Kind::Reference
                && !solid
                && !matches!(
                    model,
                    None | Some(ModelKind::Character | ModelKind::Weapon | ModelKind::Sky)
                )
            {
                let text = format!("{} is not solid.", i.name);
                v.add("info", "no-collision", text, at);
            }
        }
        self.validate_points(&instances, &mut v);
        let (count, bytes) = self.validate_textures(vram_budget, &mut v);
        json!({
            "ok": v.0.iter().all(|p| p["severity"] != "error"),
            "counts": v.counts(),
            "instances": instances.len(),
            "textures": count,
            "textureBytes": bytes,
            "problems": v.0,
        })
    }

    fn validate_points(&self, instances: &[Instance], v: &mut Problems) {
        let points = self.package.points();
        self.check_points(&points, v);
        if self.package.guest.is_some() {
            return;
        }
        let Ok(file) = self.package.aimaps() else {
            let text = "The package has no AIMAPS.MPS, so nobody can start.";
            return v.add("warning", "no-aimaps", text.into(), json!({}));
        };
        if !points.iter().any(|p| p.kind == points::Kind::Start) {
            let text = "The map has no starts.";
            v.add("warning", "no-start", text.into(), json!({}));
        }
        let Some(grid) = points::grid(&file.data) else {
            return;
        };
        for i in instances.iter().filter(|i| {
            matches!(i.kind, Kind::Reference | Kind::Clutter)
                && !is_sky(&i.model)
                && !grid.contains(i.matrix[12], i.matrix[14])
        }) {
            let (key, index) = i.at.key();
            let text = format!("{} is outside the AI map.", i.name);
            let at = json!({ key: index });
            v.add("info", "outside-ai-map", text, at);
        }
    }

    fn check_points(&self, points: &[points::Point], v: &mut Problems) {
        for (i, p) in points.iter().enumerate() {
            let same = |q: &points::Point| q.name.eq_ignore_ascii_case(&p.name);
            if !points[..i].iter().any(same) && points[i + 1..].iter().any(same) {
                let text = format!("More than one point is named {}.", p.name);
                v.add("error", "duplicate-point", text, json!({ "point": p.name }));
            }
        }
    }

    fn validate_textures(&self, budget: Option<u64>, v: &mut Problems) -> (usize, u64) {
        let p = &self.package;
        let (mut count, mut bytes) = (0, 0);
        let mut names = std::collections::HashSet::new();
        for (name, data, _) in p.textures() {
            count += 1;
            bytes += data.len() as u64;
            names.insert(name.to_lowercase());
            if name.len() > 15 {
                let text = format!(
                    "{name} is longer than the 15 characters the game's models have for it."
                );
                v.add(
                    "warning",
                    "long-texture-name",
                    text,
                    json!({ "texture": name }),
                );
            }
        }
        if budget.is_some_and(|b| bytes > b) {
            let text = format!("The textures take {bytes} bytes.");
            v.add("warning", "vram-budget", text, json!({}));
        }
        for m in p
            .models()
            .iter()
            .filter(|m| matches!(m.kind, ModelKind::Prop | ModelKind::World | ModelKind::Sky))
        {
            let mut seen = Vec::new();
            for t in p
                .mesh(m)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|c| c.texture)
            {
                if names.contains(&t) || seen.contains(&t) {
                    continue;
                }
                let text = format!(
                    "{} is drawn with {t}, which the package does not have.",
                    m.name
                );
                v.add(
                    "error",
                    "missing-texture",
                    text,
                    json!({ "model": m.name, "texture": t }),
                );
                seen.push(t);
            }
        }
        (count, bytes)
    }
}

#[derive(Default)]
struct Problems(Vec<Value>);

impl Problems {
    fn add(&mut self, severity: &str, code: &str, message: String, about: Value) {
        let mut p = json!({ "severity": severity, "code": code, "message": message });
        if let (Some(p), Value::Object(about)) = (p.as_object_mut(), about) {
            p.extend(about.into_iter().filter(|(_, v)| !v.is_null()));
        }
        self.0.push(p);
    }

    fn counts(&self) -> HashMap<&str, usize> {
        let mut out = HashMap::new();
        for p in &self.0 {
            *out.entry(p["severity"].as_str().unwrap_or_default())
                .or_default() += 1;
        }
        out
    }
}

fn files_of(p: &Package) -> HashMap<String, Arc<[u8]>> {
    p.files()
        .iter()
        .map(|f| (f.name.clone(), f.data.clone()))
        .collect()
}

/// Every palette with the textures drawn with it.
pub fn list_palettes(p: &Package) -> Value {
    let mut used: HashMap<(String, u32), Vec<&str>> = HashMap::new();
    for (name, data, f) in p.textures() {
        if let Some(id) = parse_header(data).ok().and_then(|h| h.palette) {
            used.entry((f.namespace.clone(), id))
                .or_default()
                .push(name);
        }
    }
    let mut out = Vec::new();
    for f in p.files().iter().filter(|f| f.role == Role::Palettes) {
        let Ok(z) = f.zed() else { continue };
        for (i, n) in z.nodes.iter().enumerate() {
            let Some(id) = n.name.strip_prefix("texpal_").and_then(|n| n.parse().ok()) else {
                continue;
            };
            let data = z.nodes[i + 1..].iter().take(3).find(|n| n.name == "buf");
            out.push(json!({
                "id": id,
                "namespace": f.namespace,
                "archive": f.name,
                "bits": if data.is_some_and(|d| d.data.len() >= 1024) { 32 } else { 16 },
                "textures": used.get(&(f.namespace.clone(), id)).cloned().unwrap_or_default(),
            }));
        }
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture::Folder,
        zipper::{collision, mission, zdb::Archive},
    };

    fn open(dir: &Folder) -> Session {
        Session::open(&dir.zdb()).unwrap()
    }

    fn at(s: &Session, path: &str) -> Instance {
        let all = s.package.instances().unwrap();
        all.into_iter().find(|i| i.path == path).unwrap()
    }

    fn geo(i: &Instance) -> usize {
        match i.at {
            At::Geo(n) => n,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn edits_undo_and_redo_byte_for_byte() {
        let dir = Folder::new("undo");
        let mut s = open(&dir);
        let crate_1 = geo(&at(&s, "/worldmodel/crate_1"));
        let ops = [
            json!({ "op": "moveInstance", "geoIndex": crate_1, "position": [1, 2, 3], "yaw": 90 }),
            json!({ "op": "duplicateInstance", "geoIndex": crate_1, "name": "crate_9" }),
            json!({ "op": "placeInstance", "model": "tree", "position": [4, 0, 4], "scale": 2 }),
            json!({ "op": "deleteInstance", "geoIndex": crate_1 }),
            json!({ "op": "moveClutter", "clutterIndex": 0, "position": [9, 0, 9] }),
            json!({ "op": "addClutter", "model": "crate", "position": [5, 0, 5] }),
            json!({ "op": "deleteClutter", "clutterIndex": 0 }),
            json!({ "op": "movePoint", "name": "Alpha1", "position": [500, 0, 500] }),
            json!({ "op": "setPoint", "name": "Alpha1", "newName": "Alpha2", "team": 3 }),
            json!({ "op": "addPoint", "name": "New1", "kind": "start", "position": [5, 0, 5] }),
            json!({ "op": "removePoint", "name": "New1" }),
        ];
        let mut states = vec![files_of(&s.package)];
        for op in &ops {
            s.edit(op).unwrap_or_else(|e| panic!("{op}: {e}"));
            states.push(files_of(&s.package));
        }
        for state in states.iter().rev().skip(1) {
            s.undo().unwrap();
            assert_eq!(&files_of(&s.package), state);
        }
        assert!(s.dirty().is_empty() && s.undo().is_err());
        for state in &states[1..] {
            s.redo().unwrap();
            assert_eq!(&files_of(&s.package), state);
        }
    }

    #[test]
    fn a_new_prop_has_its_models_bounds_and_place() {
        let dir = Folder::new("place");
        let mut s = open(&dir);
        let op =
            json!({ "op": "placeInstance", "model": "crate", "position": [4, 5, 6], "yaw": 45 });
        let made = s.edit(&op).unwrap();
        let new = at(&s, "/worldmodel/crate");
        assert_eq!(made["newGeoIndex"], geo(&new));
        assert_eq!(new.model, "crate");
        assert_eq!(position_of(&new.matrix), [4., 5., 6.]);
        let z = s.package.map_file().unwrap().zed().unwrap();
        assert!(z.child(geo(&new), "di").is_some());
        // The two placed before it are not solid, this one is.
        let codes = s.validate(None)["problems"].clone();
        assert_eq!(
            codes
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| p["code"] == "no-collision")
                .count(),
            2
        );
    }

    #[test]
    fn another_model_takes_the_place_of_several() {
        let dir = Folder::new("replace");
        let mut s = open(&dir);
        let was = at(&s, "/worldmodel/crate_1");
        s.edit(&json!({ "op": "batch", "ops": [
            { "op": "moveInstance", "geoIndex": geo(&was), "yaw": 30, "scale": 2 },
            { "op": "addClutter", "model": "crate", "position": [5, 0, 5] },
            { "op": "addClutter", "model": "tree", "position": [6, 0, 6] },
        ] }))
        .unwrap();
        let before = files_of(&s.package);
        let clutter = |s: &Session| -> Vec<(String, [i32; 3])> {
            let all = s.package.clutter().unwrap().into_iter();
            let mut all: Vec<_> = all
                .map(|c| (c.model, position_of(&c.matrix).map(|v| v.round() as i32)))
                .collect();
            all.sort();
            all
        };
        let of = |s: &Session, kind: Kind| -> Vec<Instance> {
            let all = s.package.instances().unwrap().into_iter();
            all.filter(|i| i.kind == kind).collect()
        };
        let keys = |all: &[Instance]| -> Vec<Value> {
            all.iter()
                .map(|i| json!({ i.at.key().0: i.at.key().1 }))
                .collect()
        };

        // The new ones go to another group than the old, before it or after it: each still takes the place of its own.
        for (to, gone) in [("crate", "tree"), ("tree", "crate")] {
            let all = clutter(&s);
            let old: Vec<_> = of(&s, Kind::Clutter)
                .into_iter()
                .filter(|i| i.model == gone)
                .collect();
            assert!(!old.is_empty());
            let op = json!({ "op": "replaceModel", "model": to, "things": keys(&old) });
            assert_eq!(s.edit(&op).unwrap()["replaced"], old.len());
            let mut wanted: Vec<_> = all.into_iter().map(|c| (to.to_owned(), c.1)).collect();
            wanted.sort();
            assert_eq!(clutter(&s), wanted);
            // One of them back, for the next round to have both.
            s.undo().unwrap();
            assert_eq!(files_of(&s.package), before);
        }

        // Only some of a group.
        let one = of(&s, Kind::Clutter)
            .into_iter()
            .find(|i| i.model == "tree");
        let one = one.unwrap();
        let op = json!({ "op": "replaceModel", "model": "crate", "things": keys(std::slice::from_ref(&one)) });
        let mut wanted = clutter(&s);
        let place = position_of(&one.matrix).map(|v| v.round() as i32);
        for c in wanted.iter_mut().filter(|c| c.1 == place) {
            c.0 = "crate".into();
        }
        wanted.sort();
        s.edit(&op).unwrap();
        assert_eq!(clutter(&s), wanted);
        s.undo().unwrap();

        // Props keep their places and the names the map's actions know them by.
        let props = of(&s, Kind::Reference);
        let op = json!({ "op": "replaceModel", "model": "tree", "things": keys(&props) });
        assert_eq!(s.edit(&op).unwrap()["replaced"], props.len());
        let now = of(&s, Kind::Reference);
        assert_eq!(now.len(), props.len());
        for p in &props {
            let n = now.iter().find(|n| n.path == p.path).unwrap();
            assert_eq!((n.model.as_str(), n.matrix), ("tree", p.matrix));
        }
        // They have the model already.
        let op = json!({ "op": "replaceModel", "model": "tree", "things": keys(&now) });
        assert_eq!(s.edit(&op).unwrap()["replaced"], 0);
        for op in [
            json!({ "op": "replaceModel", "model": "nothing", "things": keys(&now) }),
            json!({ "op": "replaceModel", "model": "crate", "things": [{ "clutterIndex": 99 }] }),
            json!({ "op": "replaceModel", "model": "crate" }),
        ] {
            assert!(s.edit(&op).is_err());
        }
        s.undo().unwrap();
        assert_eq!(files_of(&s.package), before);
    }

    #[test]
    fn a_batch_is_one_step_or_nothing() {
        let dir = Folder::new("batch");
        let mut s = open(&dir);
        let good = json!({ "op": "moveClutter", "clutterIndex": 0, "position": [9, 0, 9] });
        let bad = json!({ "op": "deleteClutter", "clutterIndex": 99 });
        let failed = s.edit(&json!({ "op": "batch", "ops": [good, bad] }));
        assert!(failed.unwrap_err().contains("Edit 2"));
        assert!(s.dirty().is_empty() && s.revision == 0);

        let dry = json!({ "op": "batch", "dryRun": true, "ops": [good] });
        assert_eq!(s.edit(&dry).unwrap()["dryRun"], true);
        assert!(s.dirty().is_empty() && s.revision == 0);

        s.edit(&json!({ "op": "batch", "ops": [good, good] }))
            .unwrap();
        s.undo().unwrap();
        assert!(s.dirty().is_empty() && s.undo_label().is_none());
    }

    #[test]
    fn saves_over_itself_to_a_copy_and_as_a_pack() {
        let dir = Folder::new("save");
        let mut s = open(&dir);
        let original = std::fs::read(s.path()).unwrap();
        s.edit(&json!({ "op": "movePoint", "name": "Alpha1", "position": [500, 0, 500] }))
            .unwrap();

        let copy = dir.0.join("copy.ZDB");
        s.save(Some(&copy)).unwrap();
        assert_eq!(s.dirty(), ["AIMAPS.MPS"]);
        assert_eq!(std::fs::read(s.path()).unwrap(), original);
        assert_eq!(
            Session::open(&copy).unwrap().package.points()[0].cell,
            [50, 50]
        );

        let card = dir.0.join("card");
        std::fs::create_dir(&card).unwrap();
        let written = s.save_pack("mtest", &dir.0, Some(&card)).unwrap();
        assert!(written[1].ends_with("BASCUS-97275MTEST/MTEST.CDB"));
        let pack = Archive::parse(&std::fs::read(&written[0]).unwrap()).unwrap();
        assert_eq!(pack.entries.len(), 1);
        assert_eq!(pack.entries[0].path, r"RUN\MP\TST\AIMAPS.MPS");
        assert!(s.save_pack("test", &dir.0, None).is_err());

        s.save(None).unwrap();
        assert!(s.dirty().is_empty());
        assert_eq!(std::fs::read(dir.0.join("TST.ZDB.bak")).unwrap(), original);
        s.undo().unwrap();
        assert_eq!(s.dirty(), ["AIMAPS.MPS"]);
        s.save(None).unwrap();
        assert_eq!(std::fs::read(s.path()).unwrap(), original);
    }

    #[test]
    fn a_folder_saves_only_what_changed() {
        let dir = Folder::new("loose");
        let mut s = Session::open(&dir.loose()).unwrap();
        s.edit(&json!({ "op": "deleteClutter", "clutterIndex": 0 }))
            .unwrap();
        assert_eq!(
            s.save(None).unwrap(),
            [dir.0.join("TST").join("CLUTTER.ZAR")]
        );
        // The backup it left is not one of the map's files.
        assert_eq!(
            Session::open(&dir.0.join("TST"))
                .unwrap()
                .package
                .clutter()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn pages_the_scene_and_checks_the_map() {
        let dir = Folder::new("scene");
        let s = open(&dir);
        let page = s.map_scene(&json!({ "limit": 2 })).unwrap();
        assert_eq!(
            (&page["matched"], &page["nextOffset"]),
            (&json!(5), &json!(2))
        );
        let trees = s
            .map_scene(&json!({ "query": "tree", "kind": "clutter" }))
            .unwrap();
        assert_eq!(trees["returned"], 2);
        assert_eq!(s.validate(None)["ok"], true);
        assert_eq!(
            s.describe_model("crate", None).unwrap()["chunks"][0]["hasTexture"],
            true
        );
        assert_eq!(list_palettes(&s.package)[0]["textures"][0], "wood.tif");
        assert_eq!(s.list_textures(&json!({})).unwrap()[0]["palette"], 7);
        assert_eq!(s.map_points().unwrap()["points"][0]["name"], "Alpha1");
    }

    #[test]
    fn refuses_what_makes_no_sense() {
        let dir = Folder::new("refuse");
        let mut s = open(&dir);
        for op in [
            json!({}),
            json!({ "op": "fly" }),
            json!({ "op": "moveClutter" }),
            json!({ "op": "moveClutter", "clutterIndex": 0, "scale": 0 }),
            json!({ "op": "moveClutter", "clutterIndex": 0, "scale": [1, 2, 1] }),
            json!({ "op": "moveClutter", "clutterIndex": 0, "position": [1, 2] }),
            json!({ "op": "moveInstance", "geoIndex": 1, "matrix": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] }),
            json!({ "op": "moveInstance", "geoIndex": 0, "position": [0, 0, 0] }),
            json!({ "op": "addClutter", "model": "nothing", "position": [0, 0, 0] }),
            json!({ "op": "setPoint", "name": "Alpha1" }),
            json!({ "op": "setPoint", "name": "Alpha1", "team": 300 }),
        ] {
            assert!(s.edit(&op).is_err(), "{op}");
        }
        assert!(s.dirty().is_empty());
    }

    #[test]
    fn a_mission_is_read_and_changed() {
        let dir = Folder::new("mission");
        let mut s = open(&dir);
        let actions = |s: &Session| mission::actions(&s.package).unwrap();
        let tables = |s: &Session| mission::tables(&s.package).unwrap();
        assert_eq!(actions(&s)["rows"][0]["range"], json!([40]));
        let t = tables(&s);
        assert_eq!(t["texts"]["_FIND_"], "Find the crate");
        assert_eq!(t["objectives"][0]["location"], json!([10.0, 20.0]));
        assert_eq!(t["actors"][0]["ai"][0]["value"], 80.0);
        assert_eq!(t["actors"][0]["starts"][0]["point"], "Alpha1");

        let crate_2 = geo(&at(&s, "/worldmodel/crate_2"));
        let add = |node: &str| {
            json!({
                "op": "mapAction", "row": -1, "renamePlacement": crate_2,
                "fields": { "node": [node], "range": [30], "tcm": [] },
            })
        };
        assert!(s.edit(&add("crate_1")).is_err());
        s.edit(&add("bomb_site")).unwrap();
        assert_eq!(actions(&s)["rows"][2]["node"], json!(["bomb_site"]));
        at(&s, "/worldmodel/bomb_site");
        let change = json!({
            "op": "mapAction", "row": 1, "fields": { "node": ["door_9"], "range": [5] },
        });
        s.edit(&change).unwrap();
        s.edit(&json!({ "op": "clearActions", "dangling": true }))
            .unwrap();
        let rows = actions(&s)["rows"].as_array().unwrap().len();
        assert_eq!(rows, 2);

        let path = ["HUD_OBJECTIVES", "LOCATION"];
        let set = |path: Value| json!({ "op": "mapTable", "table": "hudobjectives.rdr", "path": path, "values": [1, 2.5] });
        assert!(s.edit(&set(json!(["OBJECTIVES", 0]))).is_err());
        s.edit(&set(json!([path[0], 0, path[1]]))).unwrap();
        s.edit(&json!({ "op": "mapText", "key": "_FIND_", "text": "Go home" }))
            .unwrap();
        let t = tables(&s);
        assert_eq!(t["objectives"][0]["location"], json!([1.0, 2.5]));
        assert_eq!(t["texts"]["_FIND_"], "Go home");
    }

    #[test]
    fn what_is_solid_follows_its_model() {
        let dir = Folder::new("solid");
        let mut s = open(&dir);
        let faces = |s: &Session| {
            let f = s.package.map_file().unwrap();
            collision::world_faces(&Scene::new(f.zed().unwrap())).len()
        };
        assert_eq!(faces(&s), 1);
        let set = |shape: &str| json!({ "op": "setCollision", "model": "crate", "shape": shape });
        let answer = s.edit(&set("box")).unwrap();
        assert_eq!(
            (&answer["faces"], &answer["references"]),
            (&json!(5), &json!(2))
        );
        assert_eq!(faces(&s), 11);
        s.edit(&set("mesh")).unwrap();
        assert_eq!(faces(&s), 25);
        s.edit(&json!({ "op": "clearCollision", "area": [5, 15, 15, 25], "references": true }))
            .unwrap();
        assert_eq!(faces(&s), 13);
        let ladder = json!({ "op": "addLadder", "position": [0, 0, 0], "top": 20 });
        assert_eq!(s.edit(&ladder).unwrap()["name"], "ladderdown_1");
        assert_eq!(faces(&s), 15);
        let crate_2 = geo(&at(&s, "/worldmodel/crate_2"));
        let climb =
            json!({ "op": "traversalFace", "geoIndex": crate_2, "side": "+Z", "profile": "climb" });
        s.edit(&climb).unwrap();
        assert_eq!(faces(&s), 16);
        s.edit(&json!({ "op": "clearCollision", "all": true }))
            .unwrap();
        assert_eq!(faces(&s), 13);
    }

    #[test]
    fn a_map_is_emptied_and_pruned() {
        let dir = Folder::new("clear");
        let mut s = open(&dir);
        let before = s.package.file("TST_GEO.ZED").unwrap().data.clone();
        let answer = s.edit(&json!({ "op": "clearMap" })).unwrap();
        assert_eq!(
            (&answer["props"], &answer["clutter"]),
            (&json!(2), &json!(2))
        );
        assert_eq!(answer["hiddenVisuals"], json!([]));
        assert_eq!(s.package.instances().unwrap().len(), 1);
        let answer = s.edit(&json!({ "op": "pruneAssets" })).unwrap();
        // The crate stays: a text has its name.
        assert_eq!(answer["models"][0]["name"], "tree");
        assert_eq!(answer["models"].as_array().unwrap().len(), 1);
        assert_eq!(answer["textures"], json!([]));
        assert!(s.package.resolve("tree").is_none());
        s.undo().unwrap();
        s.undo().unwrap();
        assert_eq!(s.package.file("TST_GEO.ZED").unwrap().data, before);
    }

    #[test]
    fn a_prefab_is_placed_turned() {
        let dir = Folder::new("prefab");
        let mut s = open(&dir);
        let folder = dir.0.join("prefabs");
        let pick = [At::Geo(geo(&at(&s, "/worldmodel/crate_1"))), At::Clutter(0)];
        let save = |name: &str| {
            prefabs::save(
                &folder,
                &s.package,
                name,
                &pick,
                Some([10., 0., 20.]),
                false,
            )
        };
        save("yard").unwrap();
        assert!(save("yard").is_err() && save("../yard").is_err());
        assert_eq!(prefabs::list(&folder)[0]["items"], 2);
        s.prefabs = Some(folder.clone());
        let place =
            json!({ "op": "placePrefab", "prefab": "yard", "position": [100, 0, 0], "yaw": 180 });
        s.edit(&place).unwrap();
        let all = s.package.instances().unwrap();
        let last = position_of(&all.last().unwrap().matrix);
        assert!((last[0] - 109.).abs() < 1e-3 && (last[2] - 18.).abs() < 1e-3);
        assert_eq!(all.len(), 7);
        s.undo().unwrap();
        prefabs::delete(&folder, "yard").unwrap();
        assert!(s.edit(&place).is_err());
    }
}
