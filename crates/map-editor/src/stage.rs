//! What stands on the Animation Editor's stage: a character posed by a clip, what it wears, the weapon it holds and
//! the effects that weapon starts when it is fired. The scripts run as the game's do, as far as they are about what
//! can be shown: tracks side by side, conditions by chance, waits, loops, objects shown, turned and scaled, lights and
//! further effects. The others are stepped over and named.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use crate::{
    Res,
    arrange::Chance,
    matrix::{
        IDENTITY, Matrix, Vec3, apply, apply_direction, axes_of, multiply, position_of, turn,
    },
    people::Cue,
    scene::{Mesh, Part, Scene, dot, length, mesh_from, part_light, sub},
    zipper::{
        character::{self, Skeleton},
        effects::{self, Effect, Instruction},
        geo,
        mission::{self, Shared},
        model::Chunk,
        motion::{self, Clip, Library, Posed},
        package::{Model, Package},
        rdr::{Gear, Weapon},
    },
};

// -- the character

/// Light from a place, which falls off up to twice its range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    pub at: Vec3,
    pub color: Vec3,
    pub range: f32,
}

/// A character ready to be posed.
pub struct Body {
    chunks: Vec<Chunk>,
    parts: Vec<Part>,
    pub skeleton: Arc<Skeleton>,
}

impl Body {
    pub fn new(p: &Package, m: &Model, scene: &Scene) -> Res<Self> {
        let skeleton = Arc::new(character::skeleton(p, m)?);
        let chunks: Vec<Chunk> = p.mesh(m)?;
        let parts = scene.parts(p, m, &chunks);
        Ok(Self {
            chunks,
            parts,
            skeleton,
        })
    }

    pub fn posed(&self, bones: &[Posed], glow: Option<&Glow>) -> Mesh {
        let count = self.skeleton.bones.len().min(bones.len());
        let worlds: Vec<Matrix> = bones[..count].iter().map(|b| b.world).collect();
        let parts = self.chunks.iter().zip(&self.parts).map(|(c, part)| {
            let mut part = part.clone();
            let Some(skin) = &c.skin else { return part };
            for (i, v) in part.vertices.iter_mut().enumerate() {
                let (at, normal) = skin.pose(i, &worlds);
                v.position = at;
                if c.colors.is_none() {
                    v.color = part_light(normal);
                }
                if let Some(g) = glow {
                    let to = sub(g.at, at);
                    let far = length(to).max(0.01);
                    let much = (1. - far / (g.range * 2.)).max(0.) * dot(to, normal).max(0.) / far;
                    for (c, g) in v.color.iter_mut().zip(g.color) {
                        *c += g * much;
                    }
                }
            }
            part.bound();
            part
        });
        mesh_from(parts.collect())
    }
}

// -- what it wears

/// A model on a bone.
#[derive(Clone, Debug, PartialEq)]
pub struct Worn {
    pub name: String,
    /// The model's file and name.
    pub model: [String; 2],
    pub bone: String,
    pub place: Vec3,
    /// In degrees.
    pub turn: Vec3,
    /// Whether it is to be seen, whatever the game does.
    pub on: bool,
    /// Some clip brings it out: until then it is not there.
    pub hidden: bool,
}

impl Worn {
    /// Whether effects mean it by a name: its own, its model's, or how its own starts.
    fn is(&self, object: &str) -> bool {
        let starts = |n: &str| {
            n.get(..object.len())
                .is_some_and(|n| n.eq_ignore_ascii_case(object))
        };
        self.name.eq_ignore_ascii_case(object)
            || self.model[1].eq_ignore_ascii_case(object)
            || (object.len() >= 3 && starts(&self.name))
    }

    /// Whether the game shows it at a time of a clip that starts `cues`. `before` is how the clip before left it; what
    /// the clip itself turns on or off starts the other way round.
    pub fn is_shown(&self, cues: &[Cue], time: f32, before: bool) -> bool {
        let any = |list: &[String]| list.iter().any(|o| self.is(o));
        let first = cues.iter().find(|c| any(&c.shows) || any(&c.hides));
        let mut shown = first.map_or(before, |c| !any(&c.shows));
        for c in cues.iter().filter(|c| c.time <= time + 1e-6) {
            if any(&c.shows) {
                shown = true;
            }
            if any(&c.hides) {
                shown = false;
            }
        }
        shown
    }

    pub fn matrix(&self, bones: &[Posed]) -> Option<Matrix> {
        let bone = &bones[motion::bone_of(bones, &self.bone)?];
        Some(multiply(&bone.world, &motion::worn(self.place, self.turn)))
    }

    pub fn find<'a>(&self, p: &'a Package) -> Option<&'a Model> {
        p.model(&self.model[0], &self.model[1])
    }
}

/// The objects the game brings out while some clip plays.
fn brought_out(shared: &Shared, all: &[Effect]) -> BTreeSet<String> {
    let started: BTreeSet<&str> = shared
        .motions
        .iter()
        .flat_map(|m| m.callbacks.iter().map(|c| c.0.as_str()))
        .collect();
    started
        .into_iter()
        .filter_map(|n| effects::find(all, n))
        .flat_map(|e| e.switches().filter(|s| s.1).map(|s| s.0.to_owned()))
        .collect()
}

fn worn(p: &Package, g: &Gear, on: bool, out: &BTreeSet<String>) -> Option<Worn> {
    let is = |m: &&Model| m.name.eq_ignore_ascii_case(&g.model);
    let m = p.models().iter().find(is)?;
    let mut w = Worn {
        name: g.name.clone(),
        model: [m.archive.clone(), m.name.clone()],
        bone: g.bone.clone(),
        place: g.position,
        turn: g.rotation,
        on,
        hidden: false,
    };
    w.hidden = out.iter().any(|o| w.is(o));
    Some(w)
}

/// All that can be worn, as far as the package has it.
pub fn wardrobe(p: &Package, shared: &Shared, all: &[Effect]) -> Vec<Worn> {
    let out = brought_out(shared, all);
    let gear = shared.characters.iter().flat_map(|c| &c.gear);
    gear.filter(|g| !g.is_eye())
        .filter_map(|g| worn(p, g, true, &out))
        .collect()
}

/// A kind of character and what it wears.
#[derive(Clone, Debug)]
pub struct Outfit {
    pub kind: String,
    pub gear: Vec<Worn>,
}

fn outfit(
    p: &Package,
    shared: &Shared,
    out: &BTreeSet<String>,
    c: &crate::zipper::rdr::Character,
) -> Outfit {
    let carries = |name: &str| {
        let mut own = c.weapons.iter().flatten();
        own.any(|w| w.name.eq_ignore_ascii_case(name))
    };
    let list = shared.characters.as_ref();
    let gear = c.gear.iter().flatten();
    Outfit {
        kind: c.name.clone(),
        gear: gear
            .filter_map(|n| list?.gear(n))
            .filter(|g| !g.is_eye())
            // What is named after a weapon is that weapon on the body, worn by those who carry it.
            .filter_map(|g| {
                let on = shared.weapon(&g.name).is_none() || carries(&g.name);
                worn(p, g, on, out)
            })
            .collect(),
    }
}

/// The kinds of character drawn with a model.
pub fn outfits(p: &Package, shared: &Shared, all: &[Effect], model: &str) -> Vec<Outfit> {
    let out = brought_out(shared, all);
    let kinds = shared.characters.iter();
    kinds
        .flat_map(|c| mission::kinds_drawn(c, Some(model)))
        .map(|c| outfit(p, shared, &out, &c))
        .collect()
}

// -- what it holds

/// A weapon in the hands, with what its effects show.
pub struct Gun {
    pub name: String,
    pub model: [String; 2],
    pub mesh: Arc<Mesh>,
    /// The effect it starts when it is fired, by its place among all.
    pub fires: Option<usize>,
    /// Seconds from one shot to the next.
    pub wait: f32,
    /// Its places without anything to draw, such as where the barrel ends.
    marks: Vec<(String, Matrix)>,
    /// The models of each effect it starts.
    models: HashMap<usize, Vec<(String, Arc<Mesh>)>>,
}

/// The places in a model that draw nothing, by their names: where shots and shells leave a weapon, and its aim.
pub fn marks(p: &Package, m: &Model) -> Vec<(String, Matrix)> {
    fn visit(s: &geo::Scene, i: usize, above: &Matrix, out: &mut Vec<(String, Matrix)>) {
        for c in s.z.children(i) {
            if s.node(c).name == "children" {
                visit(s, c, above, out);
            } else if s.is_node(c) {
                let own = multiply(above, &s.local(c));
                let has = |name| s.z.child(c, name).is_some();
                if !has("visuals") && !has("di") && !has("children") {
                    out.push((s.node(c).name.clone(), own));
                }
                visit(s, c, &own, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some((f, node)) = p.definition(m)
        && let Ok(z) = f.zed()
    {
        visit(&geo::Scene::new(z), node, &IDENTITY, &mut out);
    }
    out
}

/// A weapon's mesh without its copies for far away and the view through its scope.
fn weapon_mesh(p: &Package, m: &Model, scene: &Scene) -> Res<Arc<Mesh>> {
    let mut chunks = p.mesh(m)?;
    let far = |c: &Chunk| {
        let n = c.node.as_deref().unwrap_or_default().to_lowercase();
        n.ends_with("_low") || n.starts_with("thermal_scope")
    };
    if !chunks.iter().all(far) {
        chunks.retain(|c| !far(c));
    }
    if let Some(held) = p.guest.as_ref().and_then(|g| g.held()) {
        for c in &mut chunks {
            c.positions.iter_mut().for_each(|v| *v = apply(&held, *v));
            let normals = c.normals.iter_mut();
            normals.for_each(|n| *n = apply_direction(&held, *n));
        }
    }
    Ok(Arc::new(mesh_from(scene.parts(p, m, &chunks))))
}

/// A worn thing's mesh. Eyes have a shut copy of themselves, for blinking.
pub fn worn_mesh(p: &Package, m: &Model, scene: &Scene) -> Res<Arc<Mesh>> {
    let mut chunks = p.mesh(m)?;
    chunks.retain(|c| {
        let t = c.texture.as_deref().unwrap_or_default().to_lowercase();
        !t.contains("_shut")
    });
    Ok(Arc::new(mesh_from(scene.parts(p, m, &chunks))))
}

impl Gun {
    pub fn new(p: &Package, w: &Weapon, all: &[Effect], scene: &Scene) -> Res<Self> {
        let is = |m: &&Model| m.name.eq_ignore_ascii_case(&w.model);
        let m = p
            .models()
            .iter()
            .find(is)
            .ok_or_else(|| format!("The package has no model {}.", w.model))?;
        let wait = w
            .fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("FireWait"))
            .and_then(|(_, v)| v.number())
            .filter(|v| *v > 0.);
        let place = |name: &str| all.iter().position(|e| e.name.eq_ignore_ascii_case(name));
        let fires = place(&w.fire);
        let mut models: HashMap<usize, Vec<_>> = HashMap::new();
        let mut next: Vec<usize> = fires.into_iter().collect();
        while let Some(e) = next.pop() {
            if models.contains_key(&e) {
                continue;
            }
            let names = all[e].models(p).into_iter();
            let own = names.filter_map(|n| {
                let m = p.resolve(&n)?;
                let mesh = mesh_from(scene.parts(p, m, &p.mesh(m).ok()?));
                Some((n, Arc::new(mesh)))
            });
            models.insert(e, own.collect());
            next.extend(all[e].starts().into_iter().filter_map(place));
        }
        Ok(Self {
            name: w.name.clone(),
            model: [m.archive.clone(), m.name.clone()],
            mesh: weapon_mesh(p, m, scene)?,
            fires,
            wait: wait.unwrap_or(0.12).max(0.03),
            marks: marks(p, m),
            models,
        })
    }

    pub fn mark(&self, name: &str) -> Option<&Matrix> {
        let found = self.marks.iter().find(|m| m.0.eq_ignore_ascii_case(name));
        found.map(|m| &m.1)
    }

    /// The effects it starts when it is fired, the first one first.
    pub fn effects(&self, all: &[Effect]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut next: std::collections::VecDeque<usize> = self.fires.into_iter().collect();
        while let Some(e) = next.pop_front() {
            if out.contains(&e) || e >= all.len() {
                continue;
            }
            out.push(e);
            let more = all[e].starts();
            next.extend(
                more.into_iter()
                    .filter_map(|n| all.iter().position(|e| e.name.eq_ignore_ascii_case(n))),
            );
        }
        out
    }
}

// -- its shots

const FRAME: f32 = 1. / 30.;
/// An effect that starts others does so up to this deep.
const DEPTH: usize = 4;
/// An effect that has not ended by then is stopped.
const LONGEST: f32 = 5.;
/// Instructions in one step of a track: more are a loop without a wait.
const MOST: usize = 512;

#[derive(Clone, Copy, Debug)]
struct Object {
    shown: bool,
    /// In radians, about X, then Y, then Z, each in the space the one before it left.
    turn: Vec3,
    scale: Vec3,
}

impl Default for Object {
    fn default() -> Self {
        Self {
            shown: false,
            turn: [0.; 3],
            scale: [1.; 3],
        }
    }
}

struct Growing {
    object: String,
    age: f32,
    seconds: f32,
    end: Vec3,
    rate: Vec3,
}

#[derive(Default)]
struct Track {
    next: usize,
    wait: f32,
    loops: i32,
    growing: Option<Growing>,
    /// The effect it started and waits for.
    waits: Option<usize>,
    /// On its way to the next ELSEIF or ELSE after a condition that did not hold.
    entering: bool,
    done: bool,
}

struct Light {
    color: Vec3,
    range: f32,
    age: f32,
    life: f32,
}

/// An effect while it runs.
struct Run {
    effect: usize,
    depth: usize,
    age: f32,
    objects: HashMap<String, Object>,
    tracks: Vec<Track>,
    lights: Vec<Light>,
    started: Vec<Run>,
    /// Its shells are out.
    thrown: bool,
}

/// What running effects share.
struct World<'a> {
    all: &'a [Effect],
    chance: &'a mut Chance,
    skipped: &'a mut BTreeSet<String>,
}

fn is_branch(i: &Instruction, depth: usize, ops: &[usize]) -> bool {
    i.depth == depth && !i.condition && ops.contains(&i.op)
}

/// The next branch of the conditions the IF or ELSEIF at `at` starts.
fn next_branch(list: &[Instruction], at: usize) -> usize {
    let more = list[at + 1..]
        .iter()
        .position(|i| is_branch(i, list[at].depth, &[3, 4, 5]));
    more.map_or(list.len(), |n| at + 1 + n)
}

/// Behind the ENDIF of the conditions the ELSEIF or ELSE at `at` is of.
fn behind(list: &[Instruction], at: usize) -> usize {
    let more = list[at + 1..]
        .iter()
        .position(|i| is_branch(i, list[at].depth, &[5]));
    more.map_or(list.len(), |n| at + 2 + n)
}

impl Run {
    fn new(effect: usize, depth: usize, all: &[Effect]) -> Self {
        let track = |t: &effects::Track| Track {
            done: t.instructions.is_empty(),
            ..Track::default()
        };
        Self {
            effect,
            depth,
            age: 0.,
            objects: HashMap::new(),
            tracks: all[effect].tracks.iter().map(track).collect(),
            lights: Vec::new(),
            started: Vec::new(),
            thrown: false,
        }
    }

    fn is_done(&self) -> bool {
        self.lights.is_empty()
            && self.tracks.iter().all(|t| t.done)
            && self.started.iter().all(Run::is_done)
    }

    fn object(&mut self, i: &Instruction) -> &mut Object {
        let name = i.text("object").unwrap_or("self").to_lowercase();
        self.objects.entry(name).or_default()
    }

    fn step(&mut self, t: f32, w: &mut World) {
        self.age += t;
        for i in 0..self.tracks.len() {
            let mut track = std::mem::take(&mut self.tracks[i]);
            self.play(i, &mut track, t, w);
            self.tracks[i] = track;
        }
        self.lights.iter_mut().for_each(|l| l.age += t);
        self.lights.retain(|l| l.age < l.life);
        self.started.iter_mut().for_each(|r| r.step(t, w));
    }

    /// One step of a track: up to a wait, something that takes time, the start of a loop, or its end.
    fn play(&mut self, own: usize, k: &mut Track, t: f32, w: &mut World) {
        if k.done {
            return;
        }
        if k.wait > 0. {
            k.wait -= t;
            if k.wait > 0. {
                return;
            }
        }
        if let Some(g) = &mut k.growing {
            let o = self.objects.entry(g.object.clone()).or_default();
            g.age += t;
            if g.age < g.seconds {
                for n in 0..3 {
                    o.scale[n] += g.rate[n] * t;
                }
                return;
            }
            o.scale = g.end;
            k.growing = None;
        }
        if k.waits.is_some_and(|r| !self.started[r].is_done()) {
            return;
        }
        k.waits = None;
        let all = w.all;
        let list = &all[self.effect].tracks[own].instructions;
        for _ in 0..MOST {
            let Some(i) = list.get(k.next) else {
                k.done = true;
                return;
            };
            let at = k.next;
            k.next += 1;
            match i.op {
                // An ELSEIF or ELSE that is come upon ends the branch before it.
                3 | 4 if !k.entering => k.next = behind(list, at),
                2 | 3 => {
                    k.entering = false;
                    let mut holds = true;
                    while let Some(c) = list.get(k.next).filter(|c| c.condition) {
                        // By chance; the others are about the game's state.
                        holds &= match c.op {
                            0x0A => w.chance.roll() <= c.number("weight").unwrap_or(0.),
                            _ => {
                                w.skipped.insert(format!("{} as a condition", c.name()));
                                false
                            }
                        };
                        k.next += 1;
                    }
                    if !holds {
                        k.next = next_branch(list, at);
                        k.entering = true;
                    }
                }
                4 | 5 => k.entering = false,
                0x0A | 0x01 => {}
                0x0E => {
                    k.loops += 1;
                    let count = i.number("count");
                    if count.is_none_or(|c| c < 0. || (k.loops as f32) < c) {
                        k.next = 0;
                        return;
                    }
                }
                0x0F => {
                    let (long, unit) = match i.number("frames") {
                        Some(f) => (f, FRAME),
                        None => (i.number("seconds").unwrap_or(0.), 1.),
                    };
                    let more = i.number("random").unwrap_or(0.) * w.chance.roll();
                    k.wait = ((long + more) * unit).max(FRAME / 2.);
                    return;
                }
                0x11 => self.object(i).shown = i.is("active"),
                0x12 => {}
                0x13 => {
                    let flags = i.number("flags").unwrap_or(0.) as u32;
                    let by = i.vector("euler").unwrap_or_default();
                    let o = self.object(i);
                    if flags & 1 != 0 {
                        o.turn = by;
                    } else if flags & 2 != 0 {
                        o.turn = std::array::from_fn(|n| o.turn[n] + by[n]);
                    }
                }
                0x16 => {
                    let v = |name| i.vector(name);
                    let (Some(start), Some(end), Some(rate)) =
                        (v("scaleStart"), v("scaleEnd"), v("scaleRate"))
                    else {
                        w.skipped.insert(format!("{} along a path", i.name()));
                        continue;
                    };
                    self.object(i).scale = start;
                    k.growing = Some(Growing {
                        object: i.text("object").unwrap_or("self").to_lowercase(),
                        age: 0.,
                        seconds: i.number("duration").unwrap_or(0.),
                        end,
                        rate,
                    });
                    return;
                }
                0x20 => {
                    let time = i.number("time").unwrap_or(0.);
                    self.lights.push(Light {
                        color: i.vector("color").unwrap_or([255.; 3]).map(|c| c / 255.),
                        range: i.number("range").unwrap_or(20.),
                        age: 0.,
                        life: if time > 0. && time < 5. { time } else { 0.07 },
                    });
                }
                0x2D => {
                    let name = i.text("animation").unwrap_or_default();
                    let found = all.iter().position(|e| e.name.eq_ignore_ascii_case(name));
                    if let Some(e) = found.filter(|_| self.depth < DEPTH) {
                        self.started.push(Run::new(e, self.depth + 1, all));
                        if i.is("waitForEnd") {
                            k.waits = Some(self.started.len() - 1);
                            return;
                        }
                    }
                }
                // Flashes stop the track that keeps them turning before they go.
                0x33 => {
                    for (n, other) in self.tracks.iter_mut().enumerate() {
                        other.done |= n != own;
                    }
                }
                _ => {
                    w.skipped.insert(i.name());
                }
            }
        }
    }

    fn each<'a>(&'a self, f: &mut dyn FnMut(&'a Run)) {
        f(self);
        self.started.iter().for_each(|r| r.each(f));
    }

    fn each_mut(&mut self, f: &mut dyn FnMut(&mut Run)) {
        f(self);
        self.started.iter_mut().for_each(|r| r.each_mut(f));
    }
}

struct Shell {
    mesh: Arc<Mesh>,
    at: Vec3,
    /// How it lay when it left.
    lay: Matrix,
    way: Vec3,
    turn: Vec3,
    spin: Vec3,
    life: f32,
}

/// The shots of the weapon that is held.
pub struct Shots {
    runs: Vec<Run>,
    shells: Vec<Shell>,
    chance: Chance,
    /// To the next one, while it goes on firing.
    wait: f32,
    pub auto: bool,
    /// What the scripts had that cannot be shown.
    pub skipped: BTreeSet<String>,
}

impl Default for Shots {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            shells: Vec::new(),
            chance: Chance(0x9E37_79B9_7F4A_7C15),
            wait: 0.,
            auto: false,
            skipped: BTreeSet::new(),
        }
    }
}

fn turned([x, y, z]: Vec3) -> Matrix {
    let by = |axis, angle: f32| turn(axis, angle.to_degrees());
    let (x, y, z) = (
        by([1., 0., 0.], x),
        by([0., 1., 0.], y),
        by([0., 0., 1.], z),
    );
    multiply(&x, &multiply(&y, &z))
}

/// Where an effect of a weapon is: shells come from their own place, all else from the barrel's end.
fn port(gun: &Gun, held: &Matrix, effect: &Effect) -> Option<Matrix> {
    let shell = effect.name.to_lowercase().contains("shell");
    let own = if shell {
        gun.mark("firepoint_shell")
    } else {
        None
    };
    let mark = own.or_else(|| gun.mark("firepoint"))?;
    Some(multiply(held, mark))
}

fn is_shell(name: &str) -> bool {
    name.to_lowercase().starts_with("bullet_shell")
}

impl Shots {
    /// Whether nothing of a shot is left.
    pub fn is_still(&self) -> bool {
        !self.auto && self.runs.is_empty() && self.shells.is_empty()
    }

    /// Forgets what is under way: the effects are others now.
    pub fn clear(&mut self) {
        self.runs.clear();
        self.shells.clear();
    }

    pub fn fire(&mut self, gun: &Gun, all: &[Effect]) {
        if let Some(e) = gun.fires.filter(|e| *e < all.len())
            && gun.mark("firepoint").is_some()
        {
            self.runs.push(Run::new(e, 0, all));
        }
    }

    pub fn step(&mut self, t: f32, gun: &Gun, held: &Matrix, all: &[Effect]) {
        if self.auto {
            self.wait -= t;
            if self.wait <= 0. {
                self.fire(gun, all);
                self.wait = (self.wait + gun.wait).max(0.);
            }
        } else {
            self.wait = 0.;
        }
        for s in &mut self.shells {
            s.life -= t;
            s.way[1] -= 60. * t;
            for k in 0..3 {
                s.at[k] += s.way[k] * t;
                s.turn[k] += s.spin[k] * t;
            }
        }
        self.shells.retain(|s| s.life > 0.);
        let mut w = World {
            all,
            chance: &mut self.chance,
            skipped: &mut self.skipped,
        };
        self.runs.iter_mut().for_each(|r| r.step(t, &mut w));
        let (shells, chance) = (&mut self.shells, &mut self.chance);
        for r in &mut self.runs {
            r.each_mut(&mut |r| {
                if std::mem::replace(&mut r.thrown, true) {
                    return;
                }
                let Some(from) = port(gun, held, &all[r.effect]) else {
                    return;
                };
                let own = gun.models.get(&r.effect).into_iter().flatten();
                for (_, mesh) in own.filter(|m| is_shell(&m.0)) {
                    // Out of the weapon's right side and a little up: how the scripts throw them is not known.
                    let side = axes_of(&from)[2];
                    let mut way = side.map(|v| v * chance.between(14., 18.));
                    way[1] += chance.between(10., 14.);
                    let mut lay = from;
                    lay[12..15].fill(0.);
                    shells.push(Shell {
                        mesh: mesh.clone(),
                        at: position_of(&from),
                        lay,
                        way,
                        turn: [0.; 3],
                        spin: [0; 3].map(|_| chance.between(0., 20.)),
                        life: 0.8,
                    });
                }
            });
        }
        self.runs.retain(|r| !r.is_done() && r.age < LONGEST);
    }

    /// The models to draw now.
    pub fn models(&self, gun: &Gun, held: &Matrix, all: &[Effect]) -> Vec<(Arc<Mesh>, Matrix)> {
        let mut out = Vec::new();
        for s in &self.shells {
            let mut m = multiply(&turned(s.turn), &s.lay);
            m[12..15].copy_from_slice(&s.at);
            out.push((s.mesh.clone(), m));
        }
        for r in &self.runs {
            r.each(&mut |r| {
                let Some(from) = port(gun, held, &all[r.effect]) else {
                    return;
                };
                let object = |name: &str| r.objects.get(&name.to_lowercase()).copied();
                // The model is the effect itself; the objects in it carry the roll and the size.
                let turn = object("rotate").unwrap_or_default().turn;
                let size = object("scale").unwrap_or_default().scale;
                let mut scale = IDENTITY;
                (0..3).for_each(|k| scale[k * 5] = size[k]);
                let m = multiply(&from, &multiply(&scale, &turned(turn)));
                for (name, mesh) in gun.models.get(&r.effect).into_iter().flatten() {
                    let own = object("self").or_else(|| object(name));
                    if !is_shell(name) && own.is_some_and(|o| o.shown) {
                        out.push((mesh.clone(), m));
                    }
                }
            });
        }
        out
    }

    /// The light of all that is under way, as one.
    pub fn glow(&self, gun: &Gun, held: &Matrix, all: &[Effect]) -> Option<Glow> {
        let mut out: Option<Glow> = None;
        for r in &self.runs {
            r.each(&mut |r| {
                for l in &r.lights {
                    let Some(from) = port(gun, held, &all[r.effect]) else {
                        continue;
                    };
                    let fade = 1. - l.age / l.life;
                    let glow = out.get_or_insert(Glow {
                        at: position_of(&from),
                        color: [0.; 3],
                        range: l.range,
                    });
                    glow.range = glow.range.max(l.range);
                    for k in 0..3 {
                        glow.color[k] = (glow.color[k] + l.color[k] * fade).min(1.5);
                    }
                }
            });
        }
        out
    }
}

// -- characters where they start

/// What a mesh of a standing character is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Piece {
    Body,
    Gear,
    Weapon,
}

/// A kind of character as it stands in a map: with its clip for standing, its gear and its weapon, each a mesh and
/// where it is from its feet.
pub fn standing(
    p: &Package,
    shared: &Shared,
    library: &Library,
    all: &[Effect],
    scene: &Scene,
    kind: &str,
) -> Option<Vec<(Piece, Arc<Mesh>, Matrix)>> {
    let record = mission::character_model(p, shared, kind)?;
    let (archive, name) = record.split_once(':')?;
    let m = p.model(archive, name)?;
    if !character::is_character(p, m) {
        return Some(vec![(Piece::Body, scene.mesh(p, m)?, IDENTITY)]);
    }
    let body = Body::new(p, m, scene).ok()?;
    let c = shared.characters.as_ref().and_then(|c| c.get(kind));
    let clip: Option<Clip> = c.as_ref().and_then(|c| {
        let set = c.animations.as_ref()?;
        let name = shared.animations.as_ref()?.clip(set, "Stand")?;
        motion::find(p, library, &name, None).ok().map(|c| c.0)
    });
    let bones = motion::pose(&body.skeleton, clip.as_ref(), 0.);
    let mut out = vec![(Piece::Body, Arc::new(body.posed(&bones, None)), IDENTITY)];
    let Some(c) = c else { return Some(out) };
    for w in outfit(p, shared, &brought_out(shared, all), &c).gear {
        if let (true, false, Some(m), Some(at)) = (w.on, w.hidden, w.find(p), w.matrix(&bones))
            && let Ok(mesh) = worn_mesh(p, m, scene)
        {
            out.push((Piece::Gear, mesh, at));
        }
    }
    let carried = c.weapons.iter().flatten();
    let weapon = carried
        .filter_map(|w| mission::weapon_model(p, shared, &w.name))
        .find(|w| w.1);
    if let (Some((record, _)), Some(held)) = (weapon, motion::held(&bones))
        && let Some((archive, name)) = record.split_once(':')
        && let Some(m) = p.model(archive, name)
        && let Ok(mesh) = weapon_mesh(p, m, scene)
    {
        out.push((Piece::Weapon, mesh, *held));
    }
    Some(out)
}

/// The same from what the tables of another game's map say of a character: its model and its weapon's.
pub fn standing_as(
    p: &Package,
    library: &Library,
    scene: &Scene,
    character: &serde_json::Value,
) -> Option<Vec<(Piece, Arc<Mesh>, Matrix)>> {
    let find = |key: &str| {
        let (archive, name) = character[key].as_str()?.rsplit_once(':')?;
        p.model(archive, name)
    };
    let m = find("model")?;
    if !character::is_character(p, m) {
        return Some(vec![(Piece::Body, scene.mesh(p, m)?, IDENTITY)]);
    }
    let body = Body::new(p, m, scene).ok()?;
    let clip = motion::find(p, library, "seal_stand", None).ok();
    let bones = motion::pose(&body.skeleton, clip.as_ref().map(|c| &c.0), 0.);
    let mut out = vec![(Piece::Body, Arc::new(body.posed(&bones, None)), IDENTITY)];
    if let (Some(m), Some(held)) = (find("weapon"), motion::held(&bones))
        && let Ok(mesh) = weapon_mesh(p, m, scene)
    {
        out.push((Piece::Weapon, mesh, *held));
    }
    Some(out)
}

/// The box round meshes in their places.
pub fn bounds<'a>(all: impl IntoIterator<Item = (&'a Mesh, &'a Matrix)>) -> [Vec3; 2] {
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (mesh, m) in all {
        for v in mesh.parts.iter().flat_map(|p| &p.vertices) {
            let at = apply(m, v.position);
            for k in 0..3 {
                low[k] = low[k].min(at[k]);
                high[k] = high[k].max(at[k]);
            }
        }
    }
    if low[0] > high[0] {
        return [[-2., 0., -2.], [2., 8., 2.]];
    }
    [low, high]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    fn open(name: &str) -> (Folder, Package) {
        let dir = Folder::new(name);
        let path = dir.people();
        dir.tables();
        (dir, Package::open(&path).unwrap())
    }

    fn cue(time: f32, shows: &[&str], hides: &[&str]) -> Cue {
        let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
        Cue {
            effect: "e".into(),
            time,
            shows: own(shows),
            hides: own(hides),
        }
    }

    #[test]
    fn a_character_is_posed_with_what_it_wears() {
        let (_dir, p) = open("stage-body");
        let shared = Shared::of(&p);
        let all = effects::of(&p).unwrap();
        let scene = Scene::empty(&p, None);
        let m = p.models().iter().find(|m| m.name == "MESH_man").unwrap();
        let body = Body::new(&p, m, &scene).unwrap();
        let rest = body.posed(&motion::pose(&body.skeleton, None, 0.), None);
        // As the model is stored, when no clip moves it.
        let stored = p.mesh(m).unwrap();
        for (c, part) in stored.iter().zip(&rest.parts) {
            for (a, v) in c.positions.iter().zip(&part.vertices) {
                assert!(length(sub(*a, v.position)) < 0.01, "{a:?} {:?}", v.position);
            }
        }
        let (clip, _) = motion::find(&p, &Library::default(), "walk", None).unwrap();
        let bones = motion::pose(&body.skeleton, Some(&clip), 1.);
        let up = body.posed(&bones, None);
        assert!(up.max[1] > rest.min[1] + 1. && up.min != rest.min);
        let at = position_of(&bones[1].world);
        let glow = Glow {
            at: [at[0] + 3., at[1], at[2]],
            color: [1.; 3],
            range: 20.,
        };
        let bright = |m: &Mesh| -> f32 {
            m.parts
                .iter()
                .flat_map(|p| &p.vertices)
                .map(|v| v.color[0])
                .sum()
        };
        assert!(bright(&body.posed(&bones, Some(&glow))) > bright(&up));

        let wears = outfits(&p, &shared, &all, "MESH_man");
        assert_eq!(wears[0].kind, "guard");
        let [hat, cig] = &wears[0].gear[..] else {
            panic!("{wears:?}")
        };
        assert!(hat.on && !hat.hidden && cig.hidden);
        assert_eq!(wardrobe(&p, &shared, &all).len(), 2);
        let on = position_of(&hat.matrix(&bones).unwrap());
        let head = motion::bone_of(&bones, "head").unwrap();
        assert!((length(sub(on, position_of(&bones[head].world))) - 1.).abs() < 1e-3);
        // As it stands in a map: itself, its hat and its weapon, but not what a clip brings out.
        let library = Library::of(&p);
        let stands = standing(&p, &shared, &library, &all, &scene, "guard").unwrap();
        assert_eq!(stands.len(), 3);
        assert!(standing(&p, &shared, &library, &all, &scene, "nobody").is_none());
    }

    #[test]
    fn a_clip_shows_and_hides() {
        let (_dir, p) = open("stage-cues");
        let shared = Shared::of(&p);
        let all = effects::of(&p).unwrap();
        let cig = &wardrobe(&p, &shared, &all)[1];
        assert!(cig.is_shown(&[], 0., true) && !cig.is_shown(&[], 0., false));
        let cues = [cue(0.5, &["CIG"], &[]), cue(1., &[], &["cig"])];
        for (time, shown) in [(0., false), (0.5, true), (0.9, true), (1., false)] {
            assert_eq!(cig.is_shown(&cues, time, true), shown, "{time}");
        }
        let toss = [cue(0.4, &[], &["tree"])];
        assert!(cig.is_shown(&toss, 0., false) && !cig.is_shown(&toss, 0.4, true));
        // A name that is only the start of the object is another thing.
        assert!(!cig.is_shown(&[cue(0., &["cigar"], &[])], 1., false));
        let named = Worn {
            name: "cigarette".into(),
            ..cig.clone()
        };
        assert!(named.is_shown(&[cue(0., &["cig"], &[])], 1., false));
    }

    #[test]
    fn a_shot_runs_its_scripts() {
        let (_dir, p) = open("stage-shot");
        let shared = Shared::of(&p);
        let all = effects::of(&p).unwrap();
        let scene = Scene::empty(&p, None);
        let gun = Gun::new(&p, &shared.weapons[0], &all, &scene).unwrap();
        assert_eq!(gun.wait, 0.1);
        assert_eq!(gun.mark("FirePoint").map(position_of), Some([0., 1., 1.]));
        assert_eq!(gun.effects(&all), [0, 1]);
        let mut shots = Shots::default();
        assert!(shots.is_still());
        shots.fire(&gun, &all);
        shots.step(0.01, &gun, &IDENTITY, &all);
        assert!(shots.glow(&gun, &IDENTITY, &all).is_none());
        // Half a second later its light is on, for half a second; then it is over.
        shots.step(0.5, &gun, &IDENTITY, &all);
        let glow = shots.glow(&gun, &IDENTITY, &all);
        assert!(glow.is_none_or(|g| g.at == [0., 1., 1.]));
        for _ in 0..80 {
            shots.step(0.01, &gun, &IDENTITY, &all);
        }
        assert!(shots.is_still());
        shots.auto = true;
        for _ in 0..30 {
            shots.step(0.01, &gun, &IDENTITY, &all);
        }
        assert_eq!(shots.runs.len(), 3);
        shots.clear();
        assert!(shots.runs.is_empty());
    }
}
