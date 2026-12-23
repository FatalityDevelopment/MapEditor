//! A model of any game as a pack for SOCOM II, from its triangles: characters are put on the bones of one of the
//! game's soldiers and fitted to its size, and clips are turned the same way, so that the mesh and what it does agree.

use std::collections::HashMap;

use crate::{
    Res,
    matrix::{
        IDENTITY, Matrix, Vec3, about, apply, apply_direction, compose, inverse, multiply,
        position_of,
    },
    mesh::{add, times, unit},
    picture::Picture,
    scene::{cross, dot, length, sub},
    zipper::{
        character::{self, Skeleton},
        layout::Geometry,
        model::Chunk,
        motion::{self, Clip},
        pack::group,
        texture::Texture,
        zed::Tree,
    },
};

use super::{
    Made,
    socom2::{
        self, Body, Drawn, Moves, Options, Pack, Pictures, Section, Skinned, Templates, Visual,
    },
};

const GROUP: [usize; 2] = [40, 45];
const BATCH: [usize; 2] = [72, 48];

/// Finds a texture by its name.
pub type Texturer<'a> = Box<dyn Fn(&str) -> Res<Texture> + 'a>;

/// What to convert.
pub struct Source<'a> {
    pub mesh: Vec<Chunk>,
    /// A character, a weapon, a vehicle or a prop.
    pub kind: &'static str,
    /// SOCOM II's units for each of its own.
    pub scale: f32,
    /// For each of a character's bones the one of SOCOM II's its vertices follow.
    pub bones: HashMap<String, String>,
    /// SOCOM II's bones and the joints they sit on.
    pub anchors: Vec<(String, String)>,
    /// Where a weapon fires from and is held, in its own space.
    pub points: Vec<(String, Vec3)>,
    pub clips: Vec<(String, Clip)>,
    pub texture: Texturer<'a>,
    pub warnings: Vec<String>,
}

pub fn export(src: &Source, t: &Templates, o: &Options) -> Res<Made> {
    let mut pack = Pack::new(o, src.kind)?;
    pack.made.warnings.extend(src.warnings.iter().cloned());
    if src.kind == "character" {
        character(src, t, o, &mut pack)?;
    } else {
        if !src.clips.is_empty() {
            return Err("Clips are exported with a character.".into());
        }
        object(src, t, o, &mut pack)?;
    }
    pack.finish()
}

/// Textures by the names they had and those they get.
#[derive(Default)]
struct Names(Vec<(String, String)>);

impl Names {
    fn of(&mut self, texture: Option<&str>, pack: &str) -> String {
        let texture = texture.unwrap_or_default();
        if let Some(known) = self.0.iter().find(|n| n.0 == texture) {
            return known.1.clone();
        }
        let name = format!("{pack}_{:02x}.tif", self.0.len());
        self.0.push((texture.to_owned(), name.clone()));
        name
    }

    fn pictures(
        &self,
        src: &Source,
        o: &Options,
        most: usize,
        body: &Body,
        pack: &mut Pack,
    ) -> Res<Pictures> {
        let mut out = Pictures::new(&o.pack);
        for (texture, name) in &self.0 {
            let picture = match (src.texture)(texture) {
                Ok(t) => Picture::new(t.header.width, t.header.height, t.rgba),
                Err(e) => {
                    pack.made.warnings.push(format!(
                        "The texture {texture} is grey, as it cannot be read. {e}"
                    ));
                    Picture::new(8, 8, [128, 128, 128, 255].repeat(64))
                }
            };
            out.picture(name, &picture, most, &body.samples)?;
        }
        Ok(out)
    }
}

// -- characters

/// The bones that are the length of a limb, with the joint at its other end.
const LIMBS: [(&str, &str); 13] = [
    ("rscap", "rbicep"),
    ("rbicep", "rforearm"),
    ("rforearm", "rhand"),
    ("lscap", "lbicep"),
    ("lbicep", "lforearm"),
    ("lforearm", "lhand"),
    ("rthigh", "rcalf"),
    ("rcalf", "rfoot"),
    ("lthigh", "lcalf"),
    ("lcalf", "lfoot"),
    ("spinelo", "spinehi"),
    ("spinehi", "neck"),
    ("neck", "head"),
];
/// The ends of limbs, which sit on their joint and are turned as their limb is.
const ENDS: [(&str, &str); 7] = [
    ("rhand", "rforearm"),
    ("lhand", "lforearm"),
    ("rfoot", "rcalf"),
    ("lfoot", "lcalf"),
    ("rtoe", "rfoot"),
    ("ltoe", "lfoot"),
    ("head", "neck"),
];
/// The soldier's shoulders sit lower and closer than most, which looks narrow without some more to them.
const WIDER: [&str; 4] = ["rscap", "lscap", "rbicep", "lbicep"];

fn after<'a>(all: &[(&'a str, &'a str)], bone: &str) -> Option<&'a str> {
    all.iter()
        .find(|l| l.0.eq_ignore_ascii_case(bone))
        .map(|l| l.1)
}

/// The bones of a model on those of SOCOM II's soldier. Each limb starts where the one before it ends and is turned
/// and stretched along itself so that its other end is on the soldier's joint too.
pub struct Rig<'a> {
    from: &'a Skeleton,
    onto: &'a Skeleton,
    scale: f32,
    bones: &'a HashMap<String, String>,
    /// SOCOM II's bone and the joint it sits on.
    anchors: Vec<(String, usize)>,
    /// For a bone what brings the model as it is at rest to the soldier's place, and only the turn of it.
    places: HashMap<String, (Matrix, Matrix)>,
    into: HashMap<String, (i32, Matrix)>,
}

/// The shortest turn from one way to another.
fn between(a: Vec3, b: Vec3) -> Matrix {
    let axis = cross(a, b);
    let (sin, cos) = (length(axis), dot(a, b));
    if sin < 1e-6 {
        if cos > 0. {
            return IDENTITY;
        }
        let other = if a[0].abs() < 0.9 {
            [1., 0., 0.]
        } else {
            [0., 1., 0.]
        };
        return crate::matrix::turn(unit(cross(a, other)), 180.);
    }
    crate::matrix::turn(unit(axis), sin.atan2(cos).to_degrees())
}

impl<'a> Rig<'a> {
    pub fn new(
        src: &'a Source,
        from: &'a Skeleton,
        onto: &'a Skeleton,
        warnings: &mut Vec<String>,
    ) -> Self {
        let mut out = Self {
            from,
            onto,
            scale: src.scale,
            bones: &src.bones,
            anchors: Vec::new(),
            places: HashMap::new(),
            into: HashMap::new(),
        };
        for b in &onto.bones {
            if let Some(id) = b.id {
                let into = inverse(&b.world).unwrap_or(IDENTITY);
                out.into.entry(b.name.to_lowercase()).or_insert((id, into));
            }
        }
        for (bone, joint) in &src.anchors {
            // A joint can be spelled in several ways.
            let found = joint.split('|').find_map(|n| from.find(n));
            match found.filter(|_| out.into.contains_key(bone)) {
                Some(j) => out.anchors.push((bone.clone(), j)),
                None => warnings.push(format!("The model has no {joint} for the bone {bone}.")),
            }
        }
        out.fit();
        out
    }

    fn joint(&self, bone: &str) -> Option<Vec3> {
        let found = self.anchors.iter().find(|a| a.0 == bone)?;
        Some(position_of(&self.from.bones[found.1].world))
    }

    fn target(&self, bone: &str) -> Option<Vec3> {
        let b = self
            .onto
            .bones
            .iter()
            .find(|b| b.id.is_some() && b.name.eq_ignore_ascii_case(bone))?;
        Some(position_of(&b.world))
    }

    fn fit(&mut self) {
        let middle = |of: &dyn Fn(&str) -> Option<Vec3>| match (of("rthigh"), of("lthigh")) {
            (Some(a), Some(b)) => times(add(a, b), 0.5),
            _ => of("hips").unwrap_or_default(),
        };
        let from = middle(&|b| self.joint(b));
        let to = middle(&|b| self.target(b));
        let size = compose([0.; 3], 0., self.scale);
        let all = (sized(&IDENTITY, &size, from, to), IDENTITY);
        for bone in &self.onto.bones {
            let name = bone.name.to_lowercase();
            if self.places.contains_key(&name) {
                continue;
            }
            let mut above = socom2::parent_of(&name);
            while let Some(p) = above.filter(|p| !self.places.contains_key(*p)) {
                above = socom2::parent_of(p);
            }
            let parent = above.map_or(all, |p| self.places[p]);
            let limb = after(&LIMBS, &name)
                .and_then(|end| Some((self.joint(&name)?, self.joint(end)?, self.target(end)?)));
            let end = after(&ENDS, &name)
                .and_then(|limb| Some((self.places.get(limb)?.1, self.joint(&name)?)));
            let place = if let Some((start, end, to)) = limb {
                let (start, end) = (apply(&parent.0, start), apply(&parent.0, end));
                let long = length(sub(end, start));
                let by = if long > 1e-6 {
                    length(sub(to, start)) / long
                } else {
                    1.
                };
                let way = |v: Vec3| {
                    if length(v) > 1e-9 {
                        unit(v)
                    } else {
                        [1., 0., 0.]
                    }
                };
                let u = way(sub(end, start));
                let turn = between(u, way(sub(to, start)));
                let wide = if WIDER.contains(&name.as_str()) {
                    1.15
                } else {
                    1.
                };
                let mut stretch = IDENTITY;
                for r in 0..3 {
                    for c in 0..3 {
                        let own = if r == c { wide } else { 0. };
                        stretch[c * 4 + r] = own + (by - wide) * u[r] * u[c];
                    }
                }
                let t = about(start, &multiply(&turn, &stretch));
                (multiply(&t, &parent.0), multiply(&turn, &parent.1))
            } else if let Some((turn, joint)) = end {
                (sized(&turn, &size, joint, position_of(&bone.world)), turn)
            } else {
                parent
            };
            self.places.insert(name, place);
        }
    }

    /// The bone of the soldier's that one of the model's own becomes: its own, or that of one it is under.
    fn becomes(&self, bone: usize) -> &str {
        let mut at = Some(bone);
        while let Some(i) = at {
            let b = &self.from.bones[i];
            let named = self.bones.get(&b.name.to_lowercase());
            let mut to = named.map(String::as_str);
            while let Some(t) = to {
                if let Some((k, _)) = self.into.get_key_value(t) {
                    return k;
                }
                to = socom2::parent_of(t);
            }
            at = b.parent;
        }
        "hips"
    }

    /// A vertex's place or normal among the soldier's, between those of the bones it follows.
    fn at(&self, follows: &[(&str, f32)], v: Vec3, way: bool) -> Vec3 {
        follows.iter().fold([0.; 3], |sum, (bone, much)| {
            let Some((map, turn)) = self.places.get(*bone) else {
                return sum;
            };
            let to = if way {
                apply_direction(turn, v)
            } else {
                apply(map, v)
            };
            add(sum, times(to, *much))
        })
    }
}

/// Turned by `turn` and sized, with `from` going to `to`.
fn sized(turn: &Matrix, size: &Matrix, from: Vec3, to: Vec3) -> Matrix {
    let m = multiply(turn, size);
    let off = sub(to, apply(&m, from));
    multiply(&compose(off, 0., 1.), &m)
}

fn character(src: &Source, t: &Templates, o: &Options, pack: &mut Pack) -> Res<()> {
    let skeleton = src
        .mesh
        .iter()
        .find_map(|c| Some(c.skin.as_ref()?.skeleton.clone()));
    let skeleton = skeleton.ok_or("The model has no bones, so it cannot be a character.")?;
    let body = t.body()?;
    let rig = Rig::new(src, &skeleton, &body.skeleton, &mut pack.made.warnings);
    let mut names = Names::default();
    let mut all = Vec::new();
    for c in src.mesh.iter().filter(|c| !c.triangles.is_empty()) {
        let Some(skin) = &c.skin else { continue };
        let placed: Vec<Vec<socom2::Part>> = (0..c.positions.len())
            .map(|v| {
                let mut follows: Vec<(&str, f32)> = Vec::new();
                for f in skin.vertices[v].iter().filter(|f| f.weight > 0.) {
                    let bone = rig.becomes(f.bone);
                    match follows.iter_mut().find(|o| o.0 == bone) {
                        Some(o) => o.1 += f.weight,
                        None => follows.push((bone, f.weight)),
                    }
                }
                if follows.is_empty() {
                    follows.push(("hips", 1.));
                }
                let sum: f32 = follows.iter().map(|f| f.1).sum();
                follows.iter_mut().for_each(|f| f.1 /= sum);
                let place = rig.at(&follows, c.positions[v], false);
                let normal = rig.at(&follows, c.normals[v], true);
                let part = |(bone, much): &(&str, f32)| {
                    let (id, into) = rig.into.get(*bone)?;
                    let n = apply_direction(into, normal);
                    Some((*id, apply(into, place), unit(n), *much))
                };
                follows.iter().filter_map(part).collect()
            })
            .collect();
        let triangles: Vec<[u32; 3]> = c.triangles.iter().map(|t| t.map(u32::from)).collect();
        let groups = character::split(&triangles, GROUP)
            .into_iter()
            .map(|(own, triangles)| {
                pack.made.triangles += triangles.len();
                Skinned {
                    vertices: own.iter().map(|v| placed[*v as usize].clone()).collect(),
                    uvs: own.iter().map(|v| c.uvs[*v as usize]).collect(),
                    triangles,
                }
            });
        all.push(Drawn {
            groups: groups.collect(),
            texture: names.of(c.texture.as_deref(), &o.pack),
        });
    }
    if all.is_empty() {
        return Err("The model has no triangles that follow bones.".into());
    }
    let pictures = names.pictures(src, o, 256, &body, pack)?;
    let (mesh, bones) = socom2::character(&o.name, &body, all);
    pack.library("CLIB", &body.library, pictures, bones, mesh);
    let clips = src.clips.iter().map(|(n, c)| {
        let moves = Fitted::new(&rig, c);
        (n.clone(), Box::new(moves) as Box<dyn Moves>)
    });
    pack.clips(t, clips.collect())
}

/// A clip of the model's own as the soldier's bones do it: each is turned as the joint it sits on is.
struct Fitted<'a> {
    rig: &'a Rig<'a>,
    clip: &'a Clip,
    worlds: Vec<Matrix>,
    of: Option<usize>,
    /// For each of the soldier's bones its joint, and how it is turned to it.
    turns: HashMap<String, (usize, Matrix)>,
}

/// Only the turn of a placement.
fn turn_only(m: &Matrix) -> Matrix {
    let [x, y, z] = crate::matrix::axes_of(m);
    let mut out = IDENTITY;
    for (k, axis) in [x, y, z].into_iter().enumerate() {
        out[k * 4..k * 4 + 3].copy_from_slice(&axis);
    }
    out
}

impl<'a> Fitted<'a> {
    fn new(rig: &'a Rig<'a>, clip: &'a Clip) -> Self {
        let back = |m: &Matrix| inverse(&turn_only(m)).unwrap_or(IDENTITY);
        let turns = rig.anchors.iter().filter_map(|(bone, joint)| {
            let own = back(&rig.from.bones[*joint].world);
            let place = back(&rig.places.get(bone)?.1);
            let to = &rig.onto.bones[rig.onto.find(bone)?].world;
            let all = multiply(&multiply(&own, &place), &turn_only(to));
            Some((bone.clone(), (*joint, all)))
        });
        Self {
            clip,
            worlds: Vec::new(),
            of: None,
            turns: turns.collect(),
            rig,
        }
    }

    fn at(&mut self, frame: usize) -> &[Matrix] {
        if self.of != Some(frame) {
            let time = frame as f32 / self.time().1.max(1) as f32 * self.clip.seconds;
            let posed = motion::pose(self.rig.from, Some(self.clip), time);
            self.worlds = posed.into_iter().map(|b| b.world).collect();
            self.of = Some(frame);
        }
        &self.worlds
    }
}

impl Moves for Fitted<'_> {
    fn time(&self) -> (f32, usize) {
        let frames = (self.clip.seconds * 30.).round().max(1.) as usize;
        (self.clip.seconds, frames)
    }

    fn turn(&mut self, frame: usize, bone: &str) -> Option<[f64; 4]> {
        let (joint, turn) = *self.turns.get(bone)?;
        let world = turn_only(self.at(frame).get(joint)?);
        Some(socom2::turn_of(motion::turn_of(&multiply(&world, &turn))))
    }

    fn hips(&mut self, frame: usize, stand: Vec3, root: [f64; 4]) -> Option<Vec3> {
        let joint = self.rig.anchors.iter().find(|a| a.0 == "hips")?.1;
        let rest = position_of(&self.rig.from.bones[joint].world);
        let now = position_of(self.at(frame).get(joint)?);
        let off = times(sub(now, rest), self.rig.scale);
        let [x, y, z, w] = root;
        Some(add(stand, socom2::turned([-x, -y, -z, w], off)))
    }
}

// -- objects

/// The nodes of a held weapon after its meshes, in the order the game finds them by.
pub const HELD: [&str; 4] = ["firepoint", "firepoint_shell", "aimpoint", "Gun_box"];

/// A held weapon: its mesh from near and from afar, then its points.
pub fn weapon(name: &str, mesh: Vec<Tree>, points: Vec<Tree>, own: Tree) -> Tree {
    let of = |far: &str| group(&format!("{name}_{far}"), mesh.clone());
    let mut all = vec![of("high"), of("low")];
    all.extend(points);
    group(name, vec![own, group("children", all)])
}

fn object(src: &Source, t: &Templates, o: &Options, pack: &mut Pack) -> Res<()> {
    let is_weapon = src.kind == "weapon";
    let on = t.object(if is_weapon { "weapon" } else { "prop" })?;
    let mut names = Names::default();
    let mut sections: Vec<Section> = Vec::new();
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for c in src.mesh.iter().filter(|c| !c.triangles.is_empty()) {
        let triangles: Vec<[u32; 3]> = c.triangles.iter().map(|t| t.map(u32::from)).collect();
        let mut batches = Vec::new();
        for (own, triangles) in character::split(&triangles, BATCH) {
            let places: Vec<Vec3> = own
                .iter()
                .map(|v| times(c.positions[*v as usize], src.scale))
                .collect();
            for p in &places {
                for k in 0..3 {
                    (low[k], high[k]) = (low[k].min(p[k]), high[k].max(p[k]));
                }
            }
            let far = places.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
            let far = if far > 0. { far * 1.0001 } else { 1. };
            let (scale, steps) = if is_weapon {
                (far, 32768. / far)
            } else {
                (1., 16.)
            };
            let mut g = Geometry::new(scale);
            for (v, p) in own.iter().zip(&places) {
                let v = *v as usize;
                g.vertices
                    .push(socom2::vertex(times(*p, steps), c.normals[v], c.uvs[v]));
            }
            triangles.iter().for_each(|t| g.triangle(*t));
            let color = |v: &u32| {
                c.colors
                    .as_ref()
                    .and_then(|all| all.get(*v as usize))
                    .copied()
            };
            let colors = own.iter().map(|v| color(v).unwrap_or([0x80; 4])).collect();
            batches.push((colors, g));
        }
        sections.push(Section {
            texture: names.of(c.texture.as_deref(), &o.pack),
            batches,
        });
    }
    if sections.is_empty() {
        return Err("The model has no triangles.".into());
    }
    let size = [low, high];
    let middle = times(add(low, high), 0.5);
    let mut visual = Visual {
        key: "N000_000".into(),
        sections,
        middle,
    };
    pack.made.triangles = visual.counts().1;
    let drawn = group("visuals", vec![visual.record(is_weapon)]);
    let place = |m: &Matrix, kind, flags| socom2::placement(m, size, kind, flags);
    let (scene, visuals) = if is_weapon {
        let other = [
            [high[0], middle[1], middle[2]],
            [middle[0], high[1], middle[2]],
            [low[0] * 0.5, high[1], middle[2]],
            [0.; 3],
        ];
        let points = HELD.into_iter().zip(other).map(|(name, other)| {
            let own = src.points.iter().find(|p| p.0 == name);
            let at = own.map_or(other, |p| times(p.1, src.scale));
            let node = place(&compose(at, 0., 1.), 1, 0x8080_0055);
            group(name, vec![node])
        });
        if !src.points.iter().any(|p| p.0 == "firepoint") {
            pack.made.warnings.push(
                "The model does not say where it fires from, so that is the front of it.".into(),
            );
        }
        let mesh = vec![place(&IDENTITY, 1, 0x8004_0055), drawn];
        let scene = weapon(
            &o.name,
            mesh,
            points.collect(),
            place(&IDENTITY, 7, 0x8080_0055),
        );
        let near = Visual {
            key: "N001_000".into(),
            sections: std::mem::take(&mut visual.sections),
            middle,
        };
        let far = Visual {
            sections: near.copy(),
            ..visual
        };
        (scene, vec![far, near])
    } else {
        if src.kind == "vehicle" {
            pack.made
                .warnings
                .push("The vehicle is a prop: it has no wheels that turn and no seats.".into());
        }
        let all = vec![place(&IDENTITY, 7, 0x8084_0051), drawn];
        (group(&o.name, all), vec![visual])
    };
    let model = socom2::object(&o.name, &visuals, &on)?;
    let body = t.body()?;
    let pictures = names.pictures(src, o, o.most, &body, pack)?;
    pack.library(on.name, &on.library, pictures, scene, model);
    Ok(())
}
