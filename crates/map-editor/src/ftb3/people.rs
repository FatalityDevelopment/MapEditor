//! Fireteam Bravo 3's characters: one `.ssg` for each part (`Sandman.ssg` the body, `Sandman_H.ssg` the head, and what
//! they carry), which all follow the bones of one skeleton that is written as text.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use crate::{
    Res,
    matrix::{IDENTITY, Matrix, inverse, multiply},
    store,
    zipper::{
        character::{Bone, Skeleton},
        model::Chunk,
        package::{Model, ModelKind},
        texture::Texture,
    },
};

use super::{
    inside, number_of, numbered, shapes,
    ssg::{MODEL, Ssg, TEXTURE},
};

pub const ARCHIVE: &str = "characters";
/// The body, the head, gloves, pouches and what is on the chest. `_U` is another uniform, which is not worn with it.
const PARTS: [&str; 5] = ["", "_h", "_g", "_p", "_t"];

/// The bones, and for each what takes a place in the model into its space.
type Bones = Arc<(Arc<Skeleton>, Vec<Matrix>)>;

#[derive(Default)]
pub struct People {
    bones: Option<PathBuf>,
    list: Vec<(String, Vec<PathBuf>)>,
    skeleton: OnceLock<Res<Bones>>,
    files: Mutex<HashMap<PathBuf, Arc<Ssg>>>,
}

impl People {
    /// Those of the disc whose folder with the levels is in `root`; nobody for a level that was copied off it.
    pub fn find(root: &Path) -> Self {
        let dir = inside(root, "common").and_then(|d| inside(&d, "characters"));
        let found = dir.and_then(|d| {
            let bones = inside(&inside(&d, "skeleton")?, "skelly.skel")?;
            Some((d, bones))
        });
        let Some((dir, bones)) = found else {
            return Self::default();
        };
        let all = store::list(&dir).unwrap_or_default().into_iter();
        let all: HashMap<String, String> = all
            .filter_map(|i| {
                let name = i.name.to_lowercase();
                Some((name.strip_suffix(".ssg")?.to_owned(), i.name))
            })
            .collect();
        let mut names: Vec<_> = all.iter().collect();
        names.sort();
        let is_whole = |name: &str| all.contains_key(&format!("{name}_h"));
        let list = names
            .into_iter()
            .filter(|(name, _)| is_whole(name))
            .map(|(name, file)| {
                let parts = PARTS.iter().filter_map(|p| all.get(&format!("{name}{p}")));
                let stem = file[..name.len()].to_owned();
                (stem, parts.map(|f| dir.join(f)).collect())
            });
        Self {
            list: list.collect(),
            bones: Some(bones),
            ..Self::default()
        }
    }

    pub fn models(&self) -> impl Iterator<Item = Model> {
        let of = |(index, (name, files)): (usize, &(String, Vec<PathBuf>))| Model {
            archive: ARCHIVE.into(),
            index,
            namespace: ARCHIVE.into(),
            name: name.clone(),
            size: 0,
            visuals: files.len(),
            kind: ModelKind::Character,
        };
        self.list.iter().enumerate().map(of)
    }

    pub fn skeleton(&self) -> Res<Bones> {
        let read = || {
            let path = self.bones.as_ref().ok_or("The disc has no skelly.skel.")?;
            let d = store::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            skeleton(&String::from_utf8_lossy(&d))
        };
        self.skeleton.get_or_init(read).clone()
    }

    fn parts(&self, name: &str) -> Res<Vec<Arc<Ssg>>> {
        let mut all = self.list.iter();
        let (_, files) = all
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("There is no character {name}."))?;
        let mut known = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        let open = |path: &PathBuf| {
            if let Some(a) = known.get(path) {
                return Ok(a.clone());
            }
            let a = Arc::new(Ssg::open(path)?);
            known.insert(path.clone(), a.clone());
            Ok(a)
        };
        files.iter().map(open).collect()
    }

    /// A character at rest. Its textures have its name before theirs, as others have some of the same names.
    pub fn mesh(&self, name: &str) -> Res<Vec<Chunk>> {
        let bones = self.skeleton()?;
        let mut out = Vec::new();
        for a in self.parts(name)? {
            let textures = a.of(TEXTURE).filter(|e| e.size >= 0x20);
            let textures: HashMap<u32, &str> =
                textures.map(|e| (a.u32(e.at), e.name.as_str())).collect();
            let named = |n: u32| {
                let own = textures.get(&n);
                let own = own.map_or_else(|| numbered(n), |t| (*t).to_owned());
                format!("{name}/{own}")
            };
            for (i, _) in a.entries.iter().enumerate().filter(|e| e.1.kind == MODEL) {
                out.extend(shapes::chunks(&a, i, &named, Some((&bones.0, &bones.1))));
            }
        }
        for (i, c) in out.iter_mut().enumerate() {
            c.visual = format!("section{i}");
        }
        Ok(out)
    }

    pub fn texture(&self, person: &str, name: &str) -> Res<Texture> {
        let number = number_of(name);
        for a in self.parts(person)? {
            let mut all = a.of(TEXTURE).filter(|e| e.size >= 0x20);
            let is = |n: &str, at: usize| match number {
                Some(number) => a.u32(at) == number,
                None => n.eq_ignore_ascii_case(name),
            };
            if let Some(e) = all.find(|e| is(&e.name, e.at)) {
                return shapes::texture(&a, e);
            }
        }
        Err(format!("{person} has no texture {name}."))
    }
}

/// Reads the skeleton. First `-1 ; parent of 0 (hips) is -1` for each bone, then for each its turn (4 numbers), its
/// place (3) and what takes the model into its space (16), and after them `; 0 (hips)`.
fn skeleton(text: &str) -> Res<Bones> {
    let mut parents = Vec::new();
    let mut names = Vec::new();
    let mut inverses: Vec<Matrix> = Vec::new();
    let mut before = "";
    for (i, piece) in text.split(';').enumerate() {
        let (note, rest) = match i {
            0 => ("", piece),
            _ => piece.split_once('\n').unwrap_or((piece, "")),
        };
        let note = note.trim();
        let numbers = || {
            let all = before.split(|c: char| c.is_whitespace() || "()".contains(c));
            all.filter_map(|n| n.parse::<f32>().ok())
        };
        if note.starts_with("parent of") {
            parents.push(numbers().next_back().unwrap_or(-1.));
        } else if let Some((number, name)) = note.split_once('(')
            && number.trim().parse::<usize>().is_ok()
        {
            let all: Vec<f32> = numbers().collect();
            if let Some(m) = all.last_chunk::<16>().filter(|_| all.len() >= 23) {
                names.push(name.split(')').next().unwrap_or_default().trim());
                inverses.push(*m);
            }
        }
        before = rest;
    }
    if names.is_empty() || parents.len() < names.len() {
        return Err("skelly.skel has no bones that can be read.".into());
    }
    let worlds: Vec<_> = inverses
        .iter()
        .map(|m| inverse(m).unwrap_or(IDENTITY))
        .collect();
    let bones = names.iter().enumerate().map(|(i, name)| {
        let parent = Some(parents[i] as usize).filter(|p| parents[i] >= 0. && *p < i);
        Bone {
            name: (*name).to_owned(),
            id: Some(i as i32),
            parent,
            local: parent.map_or(worlds[i], |p| multiply(&inverses[p], &worlds[i])),
            world: worlds[i],
        }
    });
    let skeleton = Skeleton {
        bones: bones.collect(),
    };
    Ok(Arc::new((Arc::new(skeleton), inverses)))
}
