//! Models of SOCOM 3 and Combined Assault as packs for SOCOM II. The two games draw from the same blocks and pixels,
//! so those are kept, and what is round them is made anew: vertices go to the bones of SOCOM II's soldier, nodes to a
//! scene, and textures get the headers the game wants. Those of Fireteam Bravo are made from their triangles.

use std::collections::HashMap;

use crate::{
    Res,
    bytes::slice,
    convert::{
        Made,
        socom2::{
            self, Body, Drawn, Moves, Options, Pack, Pictures, Pixels, Section, Skinned, Templates,
            Visual,
        },
        to_socom2::{self, HELD, Source},
    },
    guest::Guest,
    matrix::{IDENTITY, Matrix, Vec3, apply, apply_direction, inverse, multiply, position_of},
    mesh::add,
    scene::{length, sub},
    zipper::{
        character::Skeleton,
        layout::Geometry,
        model::Chunk,
        motion::Clip,
        pack::group,
        package::{Model, ModelKind},
        zed::Tree,
    },
};

use super::{
    library::{Library, texture_name},
    names::{BONES, hash},
    package::Ca,
};

/// The bones clips have, each with the one it is under.
const PARENTS: [(&str, &str); 26] = [
    ("skel_root", ""),
    ("hips", "skel_root"),
    ("spinelo", "hips"),
    ("spinehi", "spinelo"),
    ("rightCollar", "spinehi"),
    ("rightShoulder", "rightCollar"),
    ("rightElbow", "rightShoulder"),
    ("rightWrist", "rightElbow"),
    ("rightHand", "rightWrist"),
    ("neck", "spinehi"),
    ("head", "neck"),
    ("headTop", "head"),
    ("leftCollar", "spinehi"),
    ("leftShoulder", "leftCollar"),
    ("leftElbow", "leftShoulder"),
    ("leftWrist", "leftElbow"),
    ("leftHand", "leftWrist"),
    ("rightThigh", "hips"),
    ("rightKnee", "rightThigh"),
    ("rightFoot", "rightKnee"),
    ("leftThigh", "hips"),
    ("leftKnee", "leftThigh"),
    ("leftFoot", "leftKnee"),
    ("rifle", "rightHand"),
    ("rightToe", "rightFoot"),
    ("leftToe", "leftFoot"),
];
/// Bones that keep what SOCOM II's own do in clips.
const KEPT: [&str; 4] = ["body", "rifle", "rtoe", "ltoe"];
/// Bones that tell whether a character stands as SOCOM II's do: those of the trunk, the arms and the legs.
const STANCE: [&str; 12] = [
    "hips",
    "head",
    "rightShoulder",
    "rightElbow",
    "leftShoulder",
    "leftElbow",
    "rightThigh",
    "rightKnee",
    "rightFoot",
    "leftThigh",
    "leftKnee",
    "leftFoot",
];
/// The names a scene of SOCOM II's has for the parts of weapons and vehicles.
const PARTS: [&str; 18] = [
    "firepoint",
    "firepoint_shell",
    "aimpoint",
    "Gun_box",
    "body",
    "turret",
    "gun",
    "wheel",
    "door",
    "seat",
    "driver",
    "gunner",
    "passenger",
    "hatch",
    "barrel",
    "rotor",
    "tail_rotor",
    "prop",
];

/// SOCOM II's bone for one of these games, by its name.
fn known(name: &str) -> Option<&'static str> {
    BONES.iter().find(|b| b.1 == name).map(|b| b.2)
}

impl Ca {
    pub(super) fn make_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        let kind = match m.kind {
            ModelKind::Character => "character",
            ModelKind::Weapon => "weapon",
            ModelKind::Prop if self.is_vehicle(m) => "vehicle",
            ModelKind::Prop => "prop",
            _ => {
                return Err(format!(
                    "{} is a whole island, which cannot be exported; export what is on it.",
                    m.name
                ));
            }
        };
        if self.is_psp() {
            return to_socom2::export(&self.foreign(m, kind, t, o)?, t, o);
        }
        let mut pack = Pack::new(o, kind)?;
        let clips = self.wanted(o)?;
        if kind == "character" {
            self.character(m, t, o, &mut pack)?;
        } else {
            self.object_of(m, kind, t, o, &mut pack)?;
        }
        let clips = clips.iter().map(|(n, c)| {
            let moves = Own {
                clip: c,
                of: None,
                worlds: HashMap::new(),
            };
            (n.clone(), Box::new(moves) as Box<dyn Moves>)
        });
        pack.clips(t, clips.collect())?;
        pack.finish()
    }

    fn is_vehicle(&self, m: &Model) -> bool {
        let shelf = self
            .shelf_of(m)
            .map(|s| self.shelves[s].name.to_lowercase());
        shelf.is_ok_and(|n| n.starts_with("veh_"))
    }

    fn wanted(&self, o: &Options) -> Res<Vec<(String, Clip)>> {
        if o.clips.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.clips();
        let one = |n: &String| {
            let found = all.iter().find(|c| c.0.eq_ignore_ascii_case(n));
            found
                .cloned()
                .ok_or_else(|| format!("There is no clip {n}."))
        };
        o.clips.iter().map(one).collect()
    }

    // -- characters

    /// Where the bones are at rest. Some are stored in a pose, for menus; those have the rest of another character
    /// of their library, as what vertices are relative to is all that matters.
    fn at_rest(&self, m: &Model, own: &Skeleton, body: &Body, pack: &mut Pack) -> Vec<Matrix> {
        let off = |s: &Skeleton| {
            let one = |name: &&str| {
                let a = &s.bones[s.find(name)?].world;
                let b = &body.skeleton.bones[body.skeleton.find(known(name)?)?].world;
                Some(length(sub(position_of(a), position_of(b))))
            };
            STANCE.iter().filter_map(one).fold(0., f32::max)
        };
        let worlds = |s: &Skeleton| s.bones.iter().map(|b| b.world).collect::<Vec<_>>();
        if off(own) <= 1.5 {
            return worlds(own);
        }
        let same = |x: &&Model| {
            x.kind == ModelKind::Character && x.archive == m.archive && x.index != m.index
        };
        let others = self.models().iter().filter(same);
        let others = others
            .filter_map(|x| self.skeleton(x))
            .map(|s| (off(&s), s));
        let best = others
            .filter(|s| s.0 <= 1.5)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, best)) = best else {
            pack.made.warnings.push("The character is stored in a pose, which it keeps: its library has none that stands.".into());
            return worlds(own);
        };
        let mut out: Vec<Matrix> = Vec::new();
        for b in &own.bones {
            let above = b.parent.map_or(IDENTITY, |p| out[p]);
            let other = best.find(&b.name).map(|i| best.bones[i].world);
            out.push(other.unwrap_or_else(|| multiply(&above, &b.local)));
        }
        out
    }

    fn character(&self, m: &Model, t: &Templates, o: &Options, pack: &mut Pack) -> Res<()> {
        let body = t.body()?;
        let own = self.skeleton(m).ok_or("The character has no bones.")?;
        let rest = self.at_rest(m, &own, &body, pack);
        // For each bone the number of SOCOM II's and what brings a place in its space into that one's.
        let to = |bone: usize| {
            let mut at = Some(bone);
            let soldier = &body.skeleton.bones;
            let named = |n: &str| {
                let found = soldier
                    .iter()
                    .find(|b| b.id.is_some() && b.name.eq_ignore_ascii_case(n));
                found.or_else(|| soldier.iter().find(|b| b.id.is_some()))
            };
            let mut found = None;
            while let (Some(i), None) = (at, found) {
                found = known(&own.bones[i].name).and_then(|n| {
                    soldier
                        .iter()
                        .find(|b| b.id.is_some() && b.name.eq_ignore_ascii_case(n))
                });
                at = own.bones[i].parent;
            }
            let b = found.or_else(|| named("body"))?;
            let into = inverse(&b.world).unwrap_or(IDENTITY);
            Some((b.id?, multiply(&into, &rest[bone])))
        };
        let to: Vec<(i32, Matrix)> = (0..own.bones.len())
            .map(|b| to(b).ok_or("SOCOM II's soldier has no bones."))
            .collect::<Result<_, _>>()?;
        let mut names: Vec<(String, String)> = Vec::new();
        let mut all: Vec<Drawn> = Vec::new();
        for c in self.mesh(m)? {
            let Some(skin) = c.skin.as_ref().filter(|_| !c.triangles.is_empty()) else {
                continue;
            };
            let part = |f: &crate::zipper::character::Follows| {
                let (id, m) = &to[f.bone];
                (
                    *id,
                    apply(m, f.position),
                    apply_direction(m, f.normal),
                    f.weight,
                )
            };
            pack.made.triangles += c.triangles.len();
            let texture = c.texture.clone().unwrap_or_default();
            let name = format!("{texture}.tif");
            let g = Skinned {
                vertices: skin
                    .vertices
                    .iter()
                    .map(|v| v.iter().map(part).collect())
                    .collect(),
                triangles: c.triangles.iter().map(|t| t.map(|v| v as u8)).collect(),
                // As they are stored: V goes down.
                uvs: c.uvs.iter().map(|uv| [uv[0], -uv[1]]).collect(),
            };
            match all.last_mut().filter(|s| s.texture == name) {
                Some(s) => s.groups.push(g),
                None => all.push(Drawn {
                    texture: name.clone(),
                    groups: vec![g],
                }),
            }
            if !names.iter().any(|n| n.0 == texture) {
                names.push((texture, name));
            }
        }
        if all.is_empty() {
            return Err(format!("{} has nothing that draws it.", m.name));
        }
        let pictures = self.pictures(m, &names, usize::MAX, &body, o, pack)?;
        let (mesh, bones) = socom2::character(&o.name, &body, all);
        pack.library("CLIB", &body.library, pictures, bones, mesh);
        Ok(())
    }

    // -- objects

    fn object_of(
        &self,
        m: &Model,
        kind: &'static str,
        t: &Templates,
        o: &Options,
        pack: &mut Pack,
    ) -> Res<()> {
        let is_weapon = kind == "weapon";
        let on = t.object(kind)?;
        let shelf = self.shelf_of(m)?;
        let l = &self.shelves[shelf].library;
        let nodes = l.nodes(m.index);
        if nodes.is_empty() {
            return Err(format!("{} has no nodes.", m.name));
        }
        let far = self.far(shelf, &nodes);
        let mut visuals: Vec<Visual> = Vec::new();
        let mut of_node: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        let mut names = Vec::new();
        let mut count = 0;
        for (i, n) in nodes.iter().enumerate().filter(|n| !far.contains(&n.1.at)) {
            let objects = self.drawn(shelf, n);
            for (k, object) in objects.iter().enumerate() {
                let sections = self.sections(l, &self.object(shelf, *object), o, &mut names)?;
                of_node[i].push(visuals.len());
                visuals.push(Visual {
                    key: format!("N{count:03}_{k:03}"),
                    sections,
                    middle: [0x10, 0x14, 0x18].map(|k| l.f32(object + k)),
                });
            }
            count += usize::from(!objects.is_empty());
        }
        if visuals.iter().all(|v| v.sections.is_empty()) {
            return Err(format!("{} has nothing that draws it.", m.name));
        }
        pack.made.triangles = visuals.iter().map(|v| v.counts().1).sum();
        let mesh = self.mesh(m)?;
        let size = size_of(&mesh);
        let node = |i: usize| {
            let n = &nodes[i];
            let is_leaf = !nodes.iter().any(|c| c.parent == Some(i));
            let mut flags = if is_weapon {
                0x8080_0055u32
            } else {
                0x8080_0051
            };
            if !of_node[i].is_empty() {
                flags |= 0x4_0000;
                if i > 0 && is_leaf {
                    flags &= !0x80_0000;
                }
            }
            let mut all = vec![socom2::placement(
                &n.local,
                size,
                if i == 0 { 7 } else { 1 },
                flags,
            )];
            if !of_node[i].is_empty() {
                let drawn = of_node[i].iter().map(|v| visuals[*v].record(is_weapon));
                all.push(group("visuals", drawn.collect()));
            }
            let named = PARTS.into_iter().find(|p| hash(p) == n.hash);
            let name = named.map_or_else(|| format!("n_{:08x}", n.hash), str::to_owned);
            group(&name, all)
        };
        // The last first, so that each is whole before it goes under another.
        let mut made: Vec<Option<Tree>> = (0..nodes.len()).map(|i| Some(node(i))).collect();
        for i in (0..nodes.len()).rev() {
            let under: Vec<Tree> = (i + 1..nodes.len())
                .filter(|c| nodes[*c].parent == Some(i))
                .filter_map(|c| made[c].take())
                .collect();
            if let Some(t) = made[i].as_mut().filter(|_| !under.is_empty()) {
                t.children.push(group("children", under));
            }
        }
        let mut scene = made[0].take().ok_or("The model has no nodes.")?;
        o.name.clone_into(&mut scene.name);
        if is_weapon {
            (scene, visuals) = held(scene, visuals, pack);
        }
        let model = socom2::object(&o.name, &visuals, &on)?;
        let pictures = self.pictures(m, &names, o.most, &t.body()?, o, pack)?;
        pack.library(on.name, &on.library, pictures, scene, model);
        Ok(())
    }

    /// What a mesh object draws, texture by texture, its geometry as it is stored.
    fn sections(
        &self,
        l: &Library,
        chunks: &[Chunk],
        o: &Options,
        names: &mut Vec<(String, String)>,
    ) -> Res<Vec<Section>> {
        let mut out = Vec::new();
        let mut drawn: Vec<Geometry> = Vec::new();
        for same in chunks.chunk_by(|a, b| a.texture == b.texture) {
            let Some(texture) = &same[0].texture else {
                continue;
            };
            let raw = self.raw(l, texture);
            let triangles: usize = same.iter().map(|c| c.triangles.len()).sum();
            if raw.is_some_and(|(l, r)| kind_of(l, r) == Some(0)) && triangles <= 4 {
                // A card a rotor is drawn on while it turns.
                continue;
            }
            let mut batches = Vec::new();
            for c in same {
                let g = Geometry::read(l.data.get(c.offset..).unwrap_or_default())?;
                // The same can be there again in another chain, as for wheels.
                let is_same = |d: &Geometry| d.vertices == g.vertices && d.triangles == g.triangles;
                if drawn.iter().any(is_same) {
                    continue;
                }
                drawn.push(g.clone());
                let black = |all: &&Vec<[u8; 4]>| all.iter().any(|c| c[..3] != [0; 3]);
                let colors = c.colors.as_ref().filter(black).cloned();
                // Without light of its own the game gives it some; here it is as bright as its texture.
                let colors = colors.filter(|c| c.len() == g.vertices.len());
                batches.push((
                    colors.unwrap_or_else(|| vec![[0x80; 4]; g.vertices.len()]),
                    g,
                ));
            }
            if batches.is_empty() {
                continue;
            }
            let name = format!("{}_{}.tif", o.pack, texture.trim_start_matches("ca_"));
            if !names.iter().any(|n| n.0 == *texture) {
                names.push((texture.clone(), name.clone()));
            }
            out.push(Section {
                texture: name,
                batches,
            });
        }
        Ok(out)
    }

    // -- textures

    /// A texture whose pixels are there, from its own library first.
    fn raw<'a>(&'a self, own: &'a Library, texture: &str) -> Option<(&'a Library, usize)> {
        let all = self.shelves.iter().map(|s| &s.library);
        let of = |l: &'a Library| {
            let is =
                |t: &usize| texture_name(l.texture_hash(*t)) == texture && l.header(*t).is_ok();
            l.textures().into_iter().find(is).map(|t| (l, t))
        };
        std::iter::once(own).chain(all).find_map(of)
    }

    fn pictures(
        &self,
        m: &Model,
        names: &[(String, String)],
        most: usize,
        body: &Body,
        o: &Options,
        pack: &mut Pack,
    ) -> Res<Pictures> {
        let own = &self.shelves[self.shelf_of(m)?].library;
        let mut out = Pictures::new(&o.pack);
        let mut palettes: HashMap<(*const u8, usize), u32> = HashMap::new();
        for (texture, name) in names {
            let Some((l, record)) = self.raw(own, texture) else {
                let text = format!("The texture {texture} has no pixels here, so it is left out.");
                pack.made.warnings.push(text);
                continue;
            };
            let tex0 = l.tex0(record).unwrap_or(0);
            let h = l.header(record)?;
            let (mut w, mut tall) = (h.width, h.height);
            let d = l.data.get(l.word(record + 0x54)..).unwrap_or_default();
            let form = kind_of(l, record).unwrap_or(0);
            let (each, mut pixels): (usize, Vec<u8>) = match form {
                // 16 colours are where the first 16 of 256 are.
                0x14 => {
                    let all = slice(d, 0, w * tall / 2)?.iter();
                    (1, all.flat_map(|b| [b & 15, b >> 4]).collect())
                }
                0x13 => (1, slice(d, 0, w * tall)?.to_vec()),
                0x02 => (2, slice(d, 0, w * tall * 2)?.to_vec()),
                _ => {
                    let five = |c: &[u8; 4]| {
                        let v = [c[0], c[1], c[2]].map(|v| u16::from(v >> 3));
                        let solid = if c[3] >= 0x40 { 0x8000 } else { 0 };
                        (v[0] | v[1] << 5 | v[2] << 10 | solid).to_le_bytes()
                    };
                    let all = slice(d, 0, w * tall * 4)?.as_chunks::<4>().0;
                    (2, all.iter().flat_map(five).collect())
                }
            };
            while w.max(tall) > most && w > 1 && tall > 1 {
                let at = |i: usize| ((i / (w / 2)) * 2 * w + i % (w / 2) * 2) * each;
                let kept = (0..w / 2 * (tall / 2)).flat_map(|i| &pixels[at(i)..at(i) + each]);
                pixels = kept.copied().collect();
                (w, tall) = (w / 2, tall / 2);
            }
            let pixels = if each == 2 {
                Pixels::Direct(pixels)
            } else {
                let from = l.word(record + 0x58);
                let key = (l.data.as_ptr(), from);
                let wide = tex0 >> 51 & 0xF == 0;
                let id = match palettes.get(&key) {
                    Some(id) => *id,
                    None => {
                        let colors = palette_of(l, from, wide, form == 0x14)?;
                        let id = out.palette(if wide { 0x400 } else { 0x20200 }, &colors);
                        palettes.insert(key, id);
                        id
                    }
                };
                Pixels::Indexed(pixels, id, wide)
            };
            out.texture(name, [w, tall], pixels, Some(tex0), &body.samples)?;
        }
        Ok(out)
    }

    // -- Fireteam Bravo

    fn foreign<'a>(
        &'a self,
        m: &Model,
        kind: &'static str,
        t: &Templates,
        o: &Options,
    ) -> Res<Source<'a>> {
        if !o.clips.is_empty() {
            return Err(
                "The clips of Fireteam Bravo are not known, so none can be exported.".into(),
            );
        }
        let mut mesh = self.mesh(m)?;
        let mut warnings = Vec::new();
        let l = &self.shelves[self.shelf_of(m)?].library;
        let is_piece = !l.models().contains(&m.index);
        let own = self
            .skeleton(m)
            .filter(|_| mesh.iter().any(|c| c.skin.is_some()));
        let kind = if kind == "character" && own.is_none() {
            "prop"
        } else {
            kind
        };
        if is_piece {
            // Some are stored where they stand in the world.
            let [low, high] = size_of(&mesh);
            let base = [(low[0] + high[0]) / 2., low[1], (low[2] + high[2]) / 2.];
            let span = (high[0] - low[0]).max(high[2] - low[2]);
            if base[0].hypot(base[2]) > span {
                let all = mesh.iter_mut().flat_map(|c| &mut c.positions);
                all.for_each(|p| *p = sub(*p, base));
                warnings.push(format!(
                    "The object was stored at {:.1}, {:.1}, {:.1} in the world; the middle of its base is now at 0.",
                    base[0], base[1], base[2]
                ));
            }
        }
        // One size for all, so that a weapon fits a soldier's hands.
        let tall = |s: &Skeleton, foot: &str| {
            let y = |n: &str| s.find(n).map(|i| s.bones[i].world[13]);
            Some(y("head")? - y(foot)?)
        };
        let measure = own
            .clone()
            .or_else(|| self.models().iter().find_map(|m| self.skeleton(m)));
        let scale = measure
            .and_then(|s| Some(tall(&t.body().ok()?.skeleton, "lfoot")? / tall(&s, "leftFoot")?));
        let scale = scale.filter(|s| s.is_finite() && *s > 0.);
        if scale.is_none() {
            warnings.push(
                "There is no character to measure, so the model keeps its size in numbers.".into(),
            );
        }
        let bones = own.iter().flat_map(|s| &s.bones);
        let bones = bones.map(|b| {
            (
                b.name.to_lowercase(),
                known(&b.name).unwrap_or("hips").to_owned(),
            )
        });
        let bones: HashMap<_, _> = bones.collect();
        let mut anchors: Vec<(String, String)> = Vec::new();
        for (_, name, to) in BONES {
            let is_end =
                ["skel_root", "headTop", "headPiece", "headPiece2", "body"].contains(&name);
            let there = own.as_ref().is_some_and(|s| s.find(name).is_some());
            if there && !is_end && !anchors.iter().any(|a| a.0 == to) {
                anchors.push((to.to_owned(), name.to_owned()));
            }
        }
        let points = l.nodes(m.index).into_iter().filter_map(|n| {
            let name = HELD.into_iter().find(|h| hash(h) == n.hash)?;
            Some((name.to_owned(), position_of(&n.world)))
        });
        Ok(Source {
            points: if is_piece {
                Vec::new()
            } else {
                points.collect()
            },
            mesh,
            kind,
            scale: scale.unwrap_or(1.),
            bones,
            anchors,
            clips: Vec::new(),
            texture: Box::new(|name| Guest::texture(self, name, None)),
            warnings,
        })
    }
}

/// How a texture's pixels are stored.
fn kind_of(l: &Library, record: usize) -> Option<u64> {
    Some(l.tex0(record)? >> 20 & 0x3F)
}

/// A palette's colours as they are stored, 256 of them.
fn palette_of(l: &Library, record: usize, wide: bool, short: bool) -> Res<Vec<u8>> {
    let at = l.word(record + 0x14);
    let each = if wide { 4 } else { 2 };
    if record == 0 || at == 0 {
        return Err("A texture's palette is not here.".into());
    }
    // Of 16 colours the second 8 are after 8 others.
    let count = if short { 24 } else { 256 };
    let d = l.data.get(at..).unwrap_or_default();
    let mut out = d[..d.len().min(count * each)].to_vec();
    out.resize(256 * each, 0);
    Ok(out)
}

fn size_of(mesh: &[Chunk]) -> [Vec3; 2] {
    let all = mesh.iter().flat_map(|c| &c.positions);
    let out = all.fold([[f32::MAX; 3], [f32::MIN; 3]], |[low, high], p| {
        [
            std::array::from_fn(|k| low[k].min(p[k])),
            std::array::from_fn(|k| high[k].max(p[k])),
        ]
    });
    if out[0][0] > out[1][0] {
        return [[-4.; 3], [4.; 3]];
    }
    out
}

/// A weapon's scene as the game holds one, which finds the nodes under it by their order: the mesh from near and from
/// afar with all it draws, then the points.
fn held(scene: Tree, visuals: Vec<Visual>, pack: &mut Pack) -> (Tree, Vec<Visual>) {
    let of = |t: &Tree, name: &str| t.children.iter().find(|c| c.name == name).cloned();
    let rows = of(&scene, "children")
        .map(|c| c.children)
        .unwrap_or_default();
    let meshes: Vec<&Tree> = rows.iter().filter(|r| of(r, "visuals").is_some()).collect();
    let (Some(own), [mesh]) = (of(&scene, "nparams"), &meshes[..]) else {
        pack.made.warnings.push(format!(
            "The weapon has {} meshes under its root where SOCOM II has one, so the game may not hold it right.",
            meshes.len()
        ));
        return (scene, visuals);
    };
    if of(&scene, "visuals").is_some() {
        pack.made
            .warnings
            .push("What the weapon's root draws is with its mesh.".into());
    }
    let middle = visuals.first().map_or([0.; 3], |v| v.middle);
    let all: Vec<Section> = visuals.into_iter().flat_map(|v| v.sections).collect();
    let one = |key: &str| Visual {
        key: key.into(),
        sections: all.clone(),
        middle,
    };
    let visuals = vec![one("N000_000"), one("N001_000")];
    let place = of(mesh, "nparams").unwrap_or_else(|| own.clone());
    let drawn = group("visuals", vec![visuals[0].record(true)]);
    let points = HELD
        .into_iter()
        .filter_map(|n| rows.iter().find(|r| r.name == n).cloned());
    let points: Vec<Tree> = points.collect();
    if !points.iter().any(|p| p.name == "firepoint") {
        let text = "The weapon does not say where it fires from, so that is its origin.";
        pack.made.warnings.push(text.into());
    }
    let base = scene
        .name
        .strip_prefix("ca_")
        .unwrap_or(&scene.name)
        .to_owned();
    let mut out = to_socom2::weapon(&base, vec![place, drawn], points, own);
    out.name = scene.name;
    (out, visuals)
}

/// A clip of these games on SOCOM II's bones, whose limbs run along the same axis: each bone is turned in the model as
/// the one it stands for is.
struct Own<'a> {
    clip: &'a Clip,
    of: Option<usize>,
    /// Each bone's place in the model and how it is turned.
    worlds: HashMap<&'static str, (Vec3, [f64; 4])>,
}

impl Own<'_> {
    fn at(&mut self, frame: usize) -> &HashMap<&'static str, (Vec3, [f64; 4])> {
        if self.of != Some(frame) {
            self.of = Some(frame);
            self.worlds.clear();
            for (bone, parent) in PARENTS {
                let Some(track) = self.clip.track(bone) else {
                    continue;
                };
                let (places, turns) = track.keys();
                if places.is_empty() || turns.is_empty() {
                    continue;
                }
                let (place, turn) = track.sample(frame as f32);
                let turn = socom2::turn_of(turn);
                let world = match self.worlds.get(parent) {
                    Some((at, above)) => {
                        let place = add(*at, socom2::turned(*above, place));
                        (place, socom2::after(*above, turn))
                    }
                    None => (place, turn),
                };
                self.worlds.insert(bone, world);
            }
        }
        &self.worlds
    }
}

impl Moves for Own<'_> {
    fn time(&self) -> (f32, usize) {
        (self.clip.seconds, self.clip.intervals)
    }

    fn turn(&mut self, frame: usize, bone: &str) -> Option<[f64; 4]> {
        if KEPT.contains(&bone) {
            return None;
        }
        let own = BONES.iter().find(|b| b.2 == bone)?.1;
        self.at(frame).get(own).map(|w| w.1)
    }

    fn hips(&mut self, frame: usize, _: Vec3, _: [f64; 4]) -> Option<Vec3> {
        self.at(frame).get("hips").map(|w| w.0)
    }
}
