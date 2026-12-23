//! Takes out what a map no longer uses: props nothing places, then the textures and palettes nothing draws with. Only
//! what is in the map's own files goes, and a name that any table, animation or script has stays. The tables of the
//! tools that made the map list everything, so they do not count; the names that go are taken out of them.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::Res;

use super::{
    edits::Changed,
    geo::{Scene, ascii, clean},
    package::{File, ModelKind, Package, Role},
    rdr::Rdr,
    texture::{self, data_of, parse_header},
    zed::{Zed, splice},
};

/// Files of these names are of all maps.
const SHARED: [&str; 13] = [
    "weap", "flib", "clib", "effe", "alph", "font", "hud", "hud2", "hudw", "load", "junk", "objt",
    "worl",
];

pub struct Gone {
    pub file: String,
    pub name: String,
    pub bytes: usize,
}

#[derive(Default)]
pub struct Plan {
    pub models: Vec<Gone>,
    pub textures: Vec<Gone>,
    pub palettes: Vec<Gone>,
}

impl Plan {
    pub fn bytes(&self) -> usize {
        self.all().map(|g| g.bytes).sum()
    }

    fn all(&self) -> impl Iterator<Item = &Gone> {
        self.models
            .iter()
            .chain(&self.textures)
            .chain(&self.palettes)
    }
}

/// Names to look for whole names in.
#[derive(Default)]
struct Text {
    all: Vec<u8>,
    /// Its words, to know quickly that a name is not there.
    words: HashSet<Vec<u8>>,
}

fn in_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl Text {
    fn add(&mut self, d: &[u8]) {
        let start = self.all.len();
        self.all.extend(d.iter().map(u8::to_ascii_lowercase));
        for w in self.all[start..].split(|b| !in_word(*b)) {
            if !w.is_empty() && !self.words.contains(w) {
                self.words.insert(w.to_vec());
            }
        }
        self.all.push(0);
    }

    /// Whether the name is there, not as a part of a longer one.
    fn has(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        let name = name.as_bytes();
        let known = |w: &[u8]| w.is_empty() || self.words.contains(w);
        if name.is_empty() || !name.split(|b| !in_word(*b)).all(known) {
            return false;
        }
        self.all.windows(name.len()).enumerate().any(|(i, w)| {
            w == name
                && !self.all.get(i + name.len()).is_some_and(|b| in_word(*b))
                && !(i > 0 && in_word(self.all[i - 1]))
        })
    }
}

fn is_authoring(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with("_lib.rdr") || name == "lod.rdr"
}

/// The tables, scripts and animations: everything but models, scenes and pictures.
fn others(p: &Package) -> Text {
    let mut out = Text::default();
    for f in p.files().iter().filter(|f| f.role == Role::Other) {
        match f.zed() {
            Ok(z) if f.name.to_uppercase().ends_with(".ZAR") => {
                for n in z.nodes.iter().filter(|n| !is_authoring(&n.name)) {
                    out.add(&n.data);
                }
            }
            _ => out.add(&f.data),
        }
    }
    out
}

fn size(z: &Zed, i: usize) -> usize {
    z.nodes[i..z.end(i)].iter().map(|n| n.data.len()).sum()
}

/// The models the map draws, by their file and record.
fn used(p: &Package) -> Res<HashSet<(String, usize)>> {
    let names = |f: &File, from: usize| -> Vec<String> {
        let Ok(z) = f.zed() else { return Vec::new() };
        z.nodes[from..z.end(from)]
            .iter()
            .filter(|n| n.name == "model_name")
            .map(|n| clean(&ascii(&n.data)))
            .collect()
    };
    let scene = p.map_file()?;
    let world = Scene::new(scene.zed()?)
        .world()
        .ok_or("The scene has no world.")?;
    let mut wanted = names(scene, world);
    wanted.push("worldmodel".into());
    wanted.extend(p.clutter()?.into_iter().map(|c| c.model));
    let mut out = HashSet::new();
    let mut queue: Vec<_> = p
        .models()
        .iter()
        .filter(|m| m.kind != ModelKind::Prop)
        .collect();
    loop {
        for n in std::mem::take(&mut wanted) {
            queue.extend(p.resolve(&n));
        }
        let Some(m) = queue.pop() else { break };
        if out.insert((m.archive.clone(), m.index))
            && let Some((f, node)) = p.definition(m)
        {
            wanted = names(f, node);
        }
    }
    Ok(out)
}

/// What would go. `keep` are models and textures to leave.
pub fn find(p: &Package, models: bool, textures: bool, keep: &[String]) -> Res<Plan> {
    let own = p.namespace.as_deref().ok_or("The package is not a map.")?;
    let kept = |n: &str| keep.iter().any(|k| k.eq_ignore_ascii_case(n));
    let mut text = others(p);
    let mut plan = Plan::default();
    let mut gone = HashSet::new();
    if models {
        let used = used(p)?;
        for m in p.models().iter().filter(|m| {
            m.kind == ModelKind::Prop && m.namespace.eq_ignore_ascii_case(own) && !kept(&m.name)
        }) {
            let key = (m.archive.clone(), m.index);
            if !used.contains(&key) && !text.has(&m.name) {
                gone.insert(key);
                plan.models.push(Gone {
                    file: m.archive.clone(),
                    name: m.name.clone(),
                    bytes: m.size,
                });
            }
        }
    }
    if !textures {
        return Ok(plan);
    }
    for f in p.files() {
        match f.role {
            Role::Scene => text.add(&f.data),
            Role::Models => {
                let z = f.zed()?;
                let mut i = 0;
                while i < z.nodes.len() {
                    if !gone.contains(&(f.name.clone(), i)) {
                        for n in &z.nodes[i..z.end(i)] {
                            text.add(&n.data);
                        }
                    }
                    i = z.end(i);
                }
            }
            _ => {}
        }
    }
    let palette = |z: &Zed, r: usize| {
        let d = &z.nodes[data_of(z, r)?].data;
        parse_header(d).ok()?.palette
    };
    let (mut drawn, mut left) = (HashSet::new(), BTreeMap::new());
    for f in p.files().iter().filter(|f| f.role == Role::Textures) {
        let z = f.zed()?;
        let ours = !SHARED.contains(&f.namespace.as_str()) && f.namespace.eq_ignore_ascii_case(own);
        let records = texture::records(z);
        let mut stay = HashSet::new();
        for r in &records {
            let name = &z.nodes[*r].name;
            if !ours || kept(name) || text.has(name) {
                stay.extend(texture::with_levels(z, *r));
            }
        }
        for r in records {
            let id = palette(z, r);
            if stay.contains(&r) {
                drawn.extend(id);
                continue;
            }
            left.extend(id.map(|id| (id, f.namespace.clone())));
            plan.textures.push(Gone {
                file: f.name.clone(),
                name: z.nodes[r].name.clone(),
                bytes: size(z, r),
            });
        }
    }
    for (id, namespace) in left.into_iter().filter(|(id, _)| !drawn.contains(id)) {
        let Some(f) = p.find(&namespace, Role::Palettes) else {
            continue;
        };
        let (z, name) = (f.zed()?, format!("texpal_{id}"));
        if let Some(r) = z.find(&name) {
            plan.palettes.push(Gone {
                file: f.name.clone(),
                name,
                bytes: size(z, r),
            });
        }
    }
    Ok(plan)
}

/// Also returns how many rows of the tools' tables went.
pub fn apply(p: &Package, plan: &Plan) -> Res<(Changed, usize)> {
    let mut cuts: HashMap<String, Vec<usize>> = HashMap::new();
    for m in &plan.models {
        let model = p
            .model(&m.file, &m.name)
            .ok_or_else(|| format!("The package has no model {}.", m.name))?;
        if let Some((f, node)) = p.definition(model) {
            cuts.entry(f.name.clone()).or_default().push(node);
        }
        cuts.entry(m.file.clone()).or_default().push(model.index);
    }
    for t in plan.textures.iter().chain(&plan.palettes) {
        if let Some(r) = p.file(&t.file)?.zed()?.find(&t.name) {
            cuts.entry(t.file.clone()).or_default().push(r);
        }
    }
    let mut out = Vec::new();
    for (name, mut records) in cuts {
        records.sort_unstable();
        records.dedup();
        let mut z = p.file(&name)?.zed()?.clone();
        for r in records.into_iter().rev() {
            z.cut(r);
        }
        out.push((name, z.to_bytes()));
    }
    out.sort();
    let mut names = HashSet::new();
    for g in plan.models.iter().chain(&plan.textures) {
        let name = g.name.to_lowercase();
        names.extend(name.rsplit_once('.').map(|(stem, _)| stem.to_owned()));
        names.insert(name);
    }
    let mut rows = 0;
    for f in p.files() {
        if f.role != Role::Other || !f.name.to_uppercase().ends_with(".ZAR") {
            continue;
        }
        let Ok(z) = f.zed() else { continue };
        let mut data = None;
        for (i, n) in z.nodes.iter().enumerate() {
            let Ok(mut r) = Rdr::parse(&n.data) else {
                continue;
            };
            let count = if is_authoring(&n.name) {
                delist(&mut r, &names)?
            } else {
                0
            };
            if count > 0 {
                rows += count;
                let now = data.unwrap_or_else(|| f.data.to_vec());
                data = Some(splice(&now, i, &r.to_bytes())?);
            }
        }
        out.extend(data.map(|d| (f.name.clone(), d)));
    }
    Ok((out, rows))
}

/// Takes out the rows named after what is gone, and it from the lists of what changes with distance.
fn delist(r: &mut Rdr, names: &HashSet<String>) -> Res<usize> {
    let gone = |t: Option<String>| t.is_some_and(|t| names.contains(&t.to_lowercase()));
    let (mut cuts, mut seen, mut open) = (Vec::new(), HashSet::new(), vec![0]);
    while let Some(list) = open.pop() {
        if !seen.insert(list) {
            continue;
        }
        for (k, item) in r.children(list).enumerate() {
            if !r.is_list(item) {
                continue;
            }
            let fields: Vec<usize> = r.children(item).collect();
            let is = |a: usize, key: &str| r.text(a).as_deref() == Some(key);
            if let [name, value, ..] = fields[..]
                && is(name, "name")
                && gone(r.text(value).or_else(|| r.text(r.children(value).next()?)))
            {
                cuts.push((list, k));
                continue;
            }
            for pair in fields.windows(2).filter(|f| is(f[0], "ObjectList")) {
                let objects = r.children(pair[1]);
                if !r.is_list(pair[1]) {
                    if gone(r.text(pair[1])) {
                        cuts.push((list, k));
                    }
                    continue;
                }
                let all = objects.len();
                let drop: Vec<usize> = objects
                    .enumerate()
                    .filter(|(_, o)| gone(r.text(*o)))
                    .map(|(i, _)| i)
                    .collect();
                if !drop.is_empty() && drop.len() == all {
                    cuts.push((list, k));
                } else {
                    cuts.extend(drop.into_iter().map(|d| (pair[1], d)));
                }
            }
            open.push(item);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    for (list, k) in cuts.iter().rev() {
        r.remove_child(*list, *k)?;
    }
    Ok(cuts.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_names_count() {
        let mut t = Text::default();
        t.add(b"a crategroup3 \0Old_Crate\0");
        assert!(!t.has("crate") && t.has("OLD_crate") && t.has("crategroup3"));
    }
}
