//! Models and textures from another package, and new models that start as a copy of one there is.
//!
//! What a model needs comes with it: its record, its definition in the scene, its textures with their smaller copies
//! and palettes, and the models its definition is made of. A texture whose name is taken by another picture gets a
//! new name as long as the old one, so that it fits where the model names it.

use std::collections::{HashMap, HashSet};

use crate::{
    Res,
    bytes::{put, put_u32, to_latin1},
};

use super::{
    edits::Changed,
    geo::{ascii, clean},
    package::{File, Model, ModelKind, Package, Role},
    pictures,
    texture::{self, parse_header},
    zed::{Tree, Zed},
};

#[derive(Default, Debug)]
pub struct Imported {
    pub changed: Changed,
    pub archive: String,
    pub name: String,
    /// The model asked for, then those it is made of.
    pub models: Vec<String>,
    pub textures: Vec<String>,
    /// Textures the package had already, with the same picture.
    pub reused: Vec<String>,
    pub renamed: Vec<(String, String)>,
    pub palettes: Vec<(u32, u32)>,
    pub warnings: Vec<String>,
}

/// A copy of a package's file, to be changed.
struct Target {
    name: String,
    z: Zed,
}

impl Target {
    fn new(f: &File) -> Res<Self> {
        Ok(Self {
            name: f.name.clone(),
            z: f.zed()?.clone(),
        })
    }
}

struct Job<'a> {
    to: &'a Package,
    from: &'a Package,
    /// Its models and their definitions, when models are brought.
    models: Option<(Target, Target)>,
    textures: Target,
    palettes: Target,
    names: HashSet<String>,
    numbers: HashSet<u32>,
    next: u32,
    /// What each texture is called now.
    called: HashMap<String, String>,
    done: HashSet<String>,
    out: Imported,
}

/// The definition of a character is its skeleton, whose name lacks the start of its mesh's.
pub fn definition_name(model: &str) -> &str {
    match model.get(..5) {
        Some(start) if start.eq_ignore_ascii_case("mesh_") => &model[5..],
        _ => model,
    }
}

/// The names of a model's textures, each once.
pub fn textures_of(p: &Package, model: &Model) -> Res<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for t in p.mesh(model)?.into_iter().filter_map(|c| c.texture) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Puts another name where a texture is named in a model's data: whole fields only. The number of them.
fn rename(d: &mut [u8], from: &str, to: &str) -> usize {
    let (mut old, mut new) = (to_latin1(from), to_latin1(to));
    old.push(0);
    new.push(0);
    let mut count = 0;
    if new.len() > old.len() {
        return 0;
    }
    new.resize(old.len(), 0);
    for at in 0..(d.len() + 1).saturating_sub(old.len()) {
        let whole = at == 0 || d[at - 1] == 0;
        if whole && d[at..at + old.len()].eq_ignore_ascii_case(&old) {
            put(d, at, &new);
            count += 1;
        }
    }
    count
}

pub fn rename_all(t: &mut Tree, from: &str, to: &str) -> usize {
    let below: usize = t.children.iter_mut().map(|c| rename_all(c, from, to)).sum();
    below + rename(&mut t.data, from, to)
}

fn references(t: &Tree, out: &mut Vec<String>) {
    if t.name == "model_name" {
        out.push(clean(&ascii(&t.data)));
    }
    t.children.iter().for_each(|c| references(c, out));
}

fn call(t: &mut Tree, name: &str) {
    let start = format!("{}_START", t.name);
    for c in t.children.iter_mut().filter(|c| c.name == start) {
        c.name = format!("{name}_START");
    }
    t.name = name.to_owned();
}

/// Whether a model by this name can be added: the scene finds models by names that are only alike.
fn is_free(p: &Package, name: &str) -> Res<()> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("A model's name is plain characters without spaces.".into());
    }
    match p.resolve(name) {
        Some(m) => Err(format!(
            "The package's model {} answers to {name} already: give it another name.",
            m.name
        )),
        None => Ok(()),
    }
}

impl<'a> Job<'a> {
    fn new(to: &'a Package, from: &'a Package, models: Option<&File>, ns: &str) -> Res<Self> {
        let models = match models {
            Some(f) => {
                let scene = to.find(&f.namespace, Role::Scene).ok_or_else(|| {
                    format!("There is no scene for the definitions of {}.", f.name)
                })?;
                Some((Target::new(f)?, Target::new(scene)?))
            }
            None => None,
        };
        let (t, p) = pictures::pair(to, Some(ns))?;
        Ok(Self {
            names: pictures::names(to),
            numbers: pictures::palette_numbers(to),
            next: pictures::next_number(t.zed()?),
            textures: Target::new(t)?,
            palettes: Target::new(p)?,
            called: HashMap::new(),
            done: HashSet::new(),
            out: Imported::default(),
            to,
            from,
            models,
        })
    }

    fn model(&mut self, m: &Model, name: &str) -> Res<()> {
        if !self.done.insert(m.name.to_lowercase()) {
            return Ok(());
        }
        let is_character = |n: &str| definition_name(n).len() != n.len();
        if is_character(&m.name) != is_character(name) {
            return Err("A character's name starts with MESH_, and no other's does.".into());
        }
        is_free(self.to, name)?;
        let mut record = self.from.file(&m.archive)?.zed()?.copy(m.index);
        let mut definition = match self.from.definition(m) {
            Some((f, node)) => Some(f.zed()?.copy(node)),
            None => {
                let text = format!("{} has no definition, so only its model is copied.", m.name);
                self.out.warnings.push(text);
                None
            }
        };
        let ns = self.from.texture_namespace(&m.namespace).map(str::to_owned);
        for t in textures_of(self.from, m)? {
            let now = self.texture(&t, ns.as_deref(), None)?;
            if !now.eq_ignore_ascii_case(&t) && rename_all(&mut record, &t, &now) == 0 {
                let text = format!("{} does not name {t} where it can be changed.", m.name);
                self.out.warnings.push(text);
            }
        }
        call(&mut record, name);
        let (models, scene) = self.models.as_mut().expect("models are brought");
        models.z.add(&record);
        let mut needs = Vec::new();
        if let Some(d) = &mut definition {
            definition_name(name).clone_into(&mut d.name);
            references(d, &mut needs);
            pictures::append(&mut scene.z, "models", d);
        }
        self.out.models.push(name.to_owned());
        for n in needs {
            if self.to.resolve(&n).is_some() || self.done.contains(&n.to_lowercase()) {
                continue;
            }
            match self.from.resolve(&n).filter(|m| m.kind != ModelKind::World) {
                Some(m) => {
                    let m = m.clone();
                    self.model(&m, &m.name.clone())?;
                }
                None => {
                    let text = format!("{name} is made with {n}, which neither package has.");
                    self.out.warnings.push(text);
                }
            }
        }
        Ok(())
    }

    /// Brings a texture; what it is called now.
    fn texture(&mut self, name: &str, ns: Option<&str>, called: Option<&str>) -> Res<String> {
        if let Some(done) = self.called.get(&name.to_lowercase()) {
            return Ok(done.clone());
        }
        let keep = |this: &mut Self, now: &str| {
            this.called.insert(name.to_lowercase(), now.to_owned());
            now.to_owned()
        };
        let Ok((picture, own)) = self.from.texture(name, ns) else {
            let text = format!("The other package has no texture {name}.");
            self.out.warnings.push(text);
            return Ok(keep(self, name));
        };
        let taken = self.names.contains(&name.to_lowercase());
        if called.is_none() && taken {
            // The same picture does for both.
            let same = self.to.texture(name, None).is_ok_and(|(t, _)| {
                (t.header.width, &t.rgba) == (picture.header.width, &picture.rgba)
            });
            if same {
                self.out.reused.push(name.to_owned());
                return Ok(keep(self, name));
            }
        }
        let f = self
            .from
            .find(own, Role::Textures)
            .expect("it was found in one");
        let z = f.zed()?;
        let first = z.find(name).ok_or("The texture has no record.")?;
        let group = texture::with_levels(z, first);
        let mut numbers = HashMap::new();
        for r in &group {
            if let Some(d) = texture::data_of(z, *r) {
                numbers.insert(texture::number(&z.nodes[d].data), self.next);
                self.next += 1;
            }
        }
        let mut now = String::new();
        for (level, r) in group.iter().enumerate() {
            let old = &z.nodes[*r].name;
            let mut new = match called {
                Some(c) if level == 0 => c.to_owned(),
                Some(c) => format!("{}_mip{level}.tif", c.trim_end_matches(".tif")),
                None => old.clone(),
            };
            if self.names.contains(&new.to_lowercase()) {
                new = self.free_name(&new)?;
            }
            self.names.insert(new.to_lowercase());
            if !new.eq_ignore_ascii_case(old) {
                self.out.renamed.push((old.clone(), new.clone()));
            }
            let mut copy = z.copy(*r);
            copy.name.clone_from(&new);
            for c in copy.children.iter_mut().filter(|c| c.name == "texdat") {
                self.renumber(&mut c.data, &numbers, own)?;
            }
            pictures::append(&mut self.textures.z, "textures", &copy);
            self.called.insert(old.to_lowercase(), new.clone());
            self.out.textures.push(new.clone());
            if level == 0 {
                now = new;
            }
        }
        Ok(now)
    }

    /// Another name as long as the one that is taken.
    fn free_name(&self, name: &str) -> Res<String> {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let (stem, end) = name.split_at(name.rfind('.').unwrap_or(name.len()));
        let stem = &stem[..stem.len().saturating_sub(2)];
        (1..36 * 36)
            .map(|k: usize| {
                let (a, b) = (DIGITS[k / 36] as char, DIGITS[k % 36] as char);
                format!("{stem}{a}{b}{end}")
            })
            .find(|n| !self.names.contains(&n.to_lowercase()))
            .ok_or_else(|| format!("There is no free name like {name}."))
    }

    /// Gives a texture its new number, its smaller copies' and its palette's.
    fn renumber(&mut self, d: &mut [u8], numbers: &HashMap<u32, u32>, ns: &str) -> Res<()> {
        let own = numbers
            .get(&texture::number(d))
            .copied()
            .unwrap_or(self.next);
        let palette = match parse_header(d)?.palette {
            Some(id) => Some(self.palette(id, ns)?),
            None => None,
        };
        let registers = texture::values(d)?;
        put_u32(d, 8, own);
        for (at, r, mut v) in registers {
            match r {
                0x06 | 0x07 => {
                    v = v & !0x3FFF | own as u64;
                    if let Some(p) = palette {
                        v = v & !(0x3FFF << 37) | (p as u64) << 37;
                    }
                }
                0x34 | 0x35 => {
                    for shift in [0, 20, 40] {
                        if let Some(n) = numbers.get(&((v >> shift & 0x3FFF) as u32)) {
                            v = v & !(0x3FFF << shift) | (*n as u64) << shift;
                        }
                    }
                }
                _ => continue,
            }
            put(d, at, &v.to_le_bytes());
        }
        Ok(())
    }

    fn palette(&mut self, id: u32, ns: &str) -> Res<u32> {
        if let Some((_, now)) = self.out.palettes.iter().find(|(old, _)| *old == id) {
            return Ok(*now);
        }
        let name = format!("texpal_{id}");
        let has = |f: &&File| f.zed().is_ok_and(|z| z.find(&name).is_some());
        let mut all = self.from.files().iter().map(|f| &**f);
        let f = self
            .from
            .find(ns, Role::Palettes)
            .filter(has)
            .or_else(|| all.find(|f| f.role == Role::Palettes && has(f)))
            .ok_or_else(|| format!("The other package has no palette {name}."))?;
        let z = f.zed()?;
        let new = if id == 0 || self.numbers.contains(&id) {
            pictures::free_palette(self.to, &self.numbers)
        } else {
            id
        };
        self.numbers.insert(new);
        let mut copy = z.copy(z.find(&name).expect("it has one"));
        copy.name = format!("texpal_{new}");
        for c in copy.children.iter_mut() {
            if c.name == "par" && c.data.len() >= 4 {
                put_u32(&mut c.data, 0, new);
            }
        }
        pictures::append(&mut self.palettes.z, "palettes", &copy);
        self.out.palettes.push((id, new));
        Ok(new)
    }

    fn finish(mut self) -> Imported {
        let mut put = |t: Target| self.out.changed.push((t.name, t.z.to_bytes()));
        if let Some((models, scene)) = self.models {
            put(models);
            put(scene);
        }
        if !self.out.textures.is_empty() {
            self.out
                .changed
                .push((self.textures.name, self.textures.z.to_bytes()));
        }
        if !self.out.palettes.is_empty() {
            self.out
                .changed
                .push((self.palettes.name, self.palettes.z.to_bytes()));
        }
        self.out
    }
}

/// Brings a model with all it needs.
pub fn model(
    to: &Package,
    from: &Package,
    m: &Model,
    archive: Option<&str>,
    name: Option<&str>,
) -> Res<Imported> {
    if m.kind == ModelKind::World {
        return Err("The world of another map cannot be brought into this one.".into());
    }
    let f = match archive {
        Some(a) => to
            .file(a)
            .ok()
            .filter(|f| f.role == Role::Models && f.namespace != "worl")
            .ok_or_else(|| format!("{a} is not a file of models here."))?,
        None => {
            let own = to.namespace.as_deref();
            to.find(&m.namespace, Role::Models)
                .or_else(|| {
                    to.find(own?, Role::Models)
                        .filter(|_| m.kind != ModelKind::Character)
                })
                .ok_or_else(|| {
                    let ns = m.namespace.to_uppercase();
                    format!("The package has no {ns}_MDL.ZED: say which file it goes into.")
                })?
        }
    };
    let ns = to
        .texture_namespace(&f.namespace)
        .ok_or_else(|| format!("There is no file for the textures of {}.", f.name))?;
    let mut job = Job::new(to, from, Some(f), ns)?;
    let name = name.map_or(m.name.as_str(), str::trim).to_owned();
    job.model(m, &name)?;
    job.out.archive.clone_from(&f.name);
    job.out.name = name;
    Ok(job.finish())
}

/// Brings a texture.
pub fn texture(
    to: &Package,
    from: &Package,
    name: &str,
    source: Option<&str>,
    namespace: Option<&str>,
    called: Option<&str>,
) -> Res<Imported> {
    let (_, own) = from.texture(name, source)?;
    let ns = namespace.or_else(|| to.find(own, Role::Textures).map(|_| own));
    let (f, _) = pictures::pair(to, ns)?;
    let mut job = Job::new(to, from, None, &f.namespace)?;
    let called = called.map(pictures::texture_name).transpose()?;
    if let Some(c) = &called
        && to.has_texture(c)
    {
        return Err(format!("The package already has a texture {c}."));
    }
    let now = job.texture(name, source, called.as_deref())?;
    job.out.archive.clone_from(&f.name);
    job.out.name = now;
    Ok(job.finish())
}

/// A new model that is a copy of `like`; also returns the scene its definition went into.
pub fn copy(p: &Package, like: &Model, name: &str) -> Res<(Changed, Option<String>)> {
    is_free(p, name)?;
    let mut z = p.file(&like.archive)?.zed()?.clone();
    let mut record = z.copy(like.index);
    call(&mut record, name);
    z.add(&record);
    let mut changed = vec![(like.archive.clone(), z.to_bytes())];
    let mut scene = None;
    if let Some((f, node)) = p.definition(like) {
        let mut z = f.zed()?.clone();
        let mut d = z.copy(node);
        definition_name(name).clone_into(&mut d.name);
        pictures::append(&mut z, "models", &d);
        changed.push((f.name.clone(), z.to_bytes()));
        scene = Some(f.name.clone());
    }
    Ok((changed, scene))
}
