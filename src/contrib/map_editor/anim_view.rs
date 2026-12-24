//! A character in 3D while a clip plays: its bones to pick and to pose, what it wears and holds, and what its weapon
//! does when it is fired.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, Window,
    prelude::FluentBuilder,
};
use map_editor::{
    gizmo::{self, Gizmo, Handle, Steps, Tool},
    matrix::{IDENTITY, Matrix, Vec3, axes_of, inverse, multiply, position_of},
    people::{self, Cue},
    render::{Light, Line, Shading, View},
    scene::{Item, Layer, Mesh, Scene, Target},
    stage::{self, Body, Gun, Outfit, Shots, Worn},
    zipper::{
        character,
        effects::{self, Effect},
        mission::Shared,
        motion::{self, Clip, Library, Posed},
        package::Package,
    },
};
use serde_json::{Value, json};

use super::{
    maps::Map,
    model_view::Named,
    screen::{self, CLICK, Glide, Screen, Viewed},
    viewport::CHANNEL,
};
use crate::{base::storage, platform::notifications};

const ATTACHED: &str = "mapEditor.attached";
const TICK: Duration = Duration::from_millis(16);
/// A bone is picked from so many pixels off.
const NEAR: f32 = 12.;
const PICKED: [u8; 3] = [0xFF, 0xB0, 0x30];

/// What the maps share and the package's effects, read off the UI thread.
#[derive(Default)]
pub struct Tables {
    pub shared: Shared,
    pub library: Library,
}

/// A clip that is open.
pub struct Playing {
    pub name: String,
    /// The package's own, which can be changed.
    pub own: bool,
    pub clip: Clip,
    pub cues: Vec<Cue>,
}

/// Something on a bone, with what it draws.
pub struct Mount {
    pub worn: Worn,
    /// The user put it on for this clip.
    pub attached: bool,
    mesh: Option<Arc<Mesh>>,
}

struct Turning {
    handle: Handle,
    frame: gizmo::Frame,
    bone: usize,
    world: Matrix,
    /// What its place is under.
    above: Matrix,
}

enum Drag {
    Glide(Glide),
    Bone(Box<Turning>),
}

struct Press {
    drag: Drag,
    from: [f32; 2],
    last: [f32; 2],
    moved: bool,
}

pub struct AnimView {
    pub map: Entity<Map>,
    pub screen: Screen,
    pub tables: Option<Tables>,
    pub effects: Vec<Effect>,
    pub clips: Vec<motion::Named>,
    pub person: Option<Named>,
    /// The clip to start with, and whether it is the package's own.
    pub wanted: Option<(String, bool)>,
    pub body: Option<Arc<Body>>,
    pub playing: Option<Playing>,
    pub time: f32,
    pub runs: bool,
    pub looped: bool,
    pub speed: f32,
    pub tool: Tool,
    pub bone: Option<String>,
    pub outfits: Vec<Outfit>,
    pub outfit: usize,
    pub mounts: Vec<Mount>,
    /// What the clip before left shown or hidden, by names.
    before: HashMap<String, bool>,
    pub gun: Option<Gun>,
    pub shots: Shots,
    pub shading: Shading,
    pub light: Light,
    pub with_mesh: bool,
    pub with_bones: bool,
    pub with_gear: bool,
    pub with_weapon: bool,
    pub problem: Option<String>,
    /// The bones as they are now.
    bones: Vec<Posed>,
    /// A bone as a drag has it, by its place.
    held: Option<(usize, Matrix)>,
    scene: Option<Scene>,
    /// What all this was read from.
    read: Option<(u64, Package)>,
    press: Option<Press>,
    hover: Option<Handle>,
    under: Option<usize>,
    ticking: bool,
}

/// Whether two packages differ only in the clips.
fn same_but_clips(a: &Package, b: &Package) -> bool {
    let files = |p: &Package| -> Vec<_> {
        let all = p.files().iter().filter(|f| f.name != motion::OWN);
        all.map(|f| f.data.clone()).collect()
    };
    let (a, b) = (files(a), files(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| Arc::ptr_eq(a, b))
}

/// The characters of a package, which have bones.
pub fn people_of(p: &Package) -> Vec<Named> {
    p.models()
        .iter()
        .filter(|m| character::is_character(p, m))
        .map(Named::of)
        .collect()
}

impl AnimView {
    pub fn new(map: Entity<Map>, cx: &mut Context<Self>) -> Self {
        cx.observe(&map, |this, _, cx| this.follow_map(cx)).detach();
        screen::watch(cx);
        let package = map.read(cx).session.package.clone();
        let read = cx.background_executor().spawn(async move {
            Tables {
                shared: Shared::of(&package),
                library: Library::of(&package),
            }
        });
        cx.spawn(async move |this, cx| {
            let tables = read.await;
            let _ = this.update(cx, |this, cx| this.start(tables, cx));
        })
        .detach();
        Self {
            map,
            screen: Screen::new(cx),
            tables: None,
            effects: Vec::new(),
            clips: Vec::new(),
            person: None,
            wanted: None,
            body: None,
            playing: None,
            time: 0.,
            runs: false,
            looped: true,
            speed: 1.,
            tool: Tool::Select,
            bone: None,
            outfits: Vec::new(),
            outfit: 0,
            mounts: Vec::new(),
            before: HashMap::new(),
            gun: None,
            shots: Shots::default(),
            shading: Shading::Textured,
            light: Light::Baked,
            with_mesh: true,
            with_bones: true,
            with_gear: true,
            with_weapon: true,
            problem: None,
            bones: Vec::new(),
            held: None,
            scene: None,
            read: None,
            press: None,
            hover: None,
            under: None,
            ticking: false,
        }
    }

    pub fn package<'a>(&self, cx: &'a App) -> &'a Package {
        &self.map.read(cx).session.package
    }

    /// Goes on once the tables are there: with a character, a weapon and a clip for a start.
    fn start(&mut self, tables: Tables, cx: &mut Context<Self>) {
        self.tables = Some(tables);
        self.follow_map(cx);
        let p = self.map.read(cx).session.package.clone();
        let all = people_of(&p);
        if self.person.is_none() {
            let seal = all.iter().find(|m| {
                let n = m.name.to_lowercase();
                n.contains("seal") && !n.trim_end_matches("_lo").ends_with("_1")
            });
            match seal.or(all.first()) {
                Some(m) => self.show_person(m.clone(), cx),
                None => self.problem = Some("The package has no character with bones.".into()),
            }
        }
        let shared = &self.tables.as_ref().expect("they are there").shared;
        let weapons = || {
            let has = |n: &str| p.models().iter().any(|m| m.name.eq_ignore_ascii_case(n));
            shared.weapons.iter().filter(move |w| has(&w.model))
        };
        let m4 = weapons().find(|w| w.model.to_lowercase().starts_with("m4"));
        let weapon = m4.or_else(|| weapons().next()).map(|w| w.name.clone());
        self.show_weapon(weapon.as_deref(), cx);
        if let Some((name, own)) = self.wanted.take() {
            self.show_clip(&name, own, cx);
            self.play(true, cx);
        }
        let stand = self.clips.iter().find(|c| c.name == "seal_stand");
        if self.playing.is_none()
            && let Some(c) = stand.or(self.clips.first()).cloned()
        {
            self.show_clip(&c.name, c.own, cx);
        }
    }

    /// Reads again what changed in the package.
    pub fn follow_map(&mut self, cx: &mut Context<Self>) {
        let Some(tables) = &self.tables else { return };
        let map = self.map.read(cx);
        let revision = map.session.revision;
        if self.read.as_ref().is_some_and(|r| r.0 == revision) {
            return;
        }
        let p = map.session.package.clone();
        let before = std::mem::replace(&mut self.clips, motion::names(&p, &tables.library));
        let clips_only = self.read.as_ref().is_some_and(|r| same_but_clips(&r.1, &p));
        self.read = Some((revision, p.clone()));
        if !clips_only {
            self.effects = effects::of(&p).unwrap_or_default();
            self.scene = Some(Scene::empty(&p, self.scene.as_ref()));
            self.shots.clear();
            self.read_person(&p);
            let weapon = self.gun.as_ref().map(|g| g.name.clone());
            self.read_weapon(weapon.as_deref(), &p);
        }
        let was_open = self.playing.is_some();
        if let Some(old) = self.playing.take() {
            // Renamed, made or gone: then the one that is new is the one that is meant.
            let has = |own: bool| {
                self.clips
                    .iter()
                    .find(|c| c.name == old.name && c.own == own)
            };
            let new = self.clips.iter().find(|c| {
                let was = |b: &motion::Named| b.name == c.name && b.own;
                c.own && !before.iter().any(was)
            });
            let next = has(old.own).or(new.filter(|_| old.own)).or(has(!old.own));
            if let Some(c) = next.cloned() {
                self.read_clip(&c.name, c.own, &p);
            }
        }
        if was_open && !self.playing.as_ref().is_some_and(|c| c.own) {
            self.tool = Tool::Select;
        }
        self.held = None;
        self.pose();
        self.redraw(cx);
    }

    /// Says what could not be read, unless the view itself does.
    fn tell(&mut self, cx: &mut Context<Self>) {
        if self.body.is_some()
            && let Some(e) = self.problem.take()
        {
            notifications::error(cx, e, CHANNEL);
        }
    }

    // ── What is shown ────────────────────────────────────────────────────────

    fn read_person(&mut self, p: &Package) {
        self.body = None;
        let (Some(person), Some(scene)) = (&self.person, &self.scene) else {
            return;
        };
        let made = person
            .find(p)
            .ok_or_else(|| format!("{} is no longer there.", person.name))
            .and_then(|m| Body::new(p, m, scene));
        match made {
            Ok(b) => {
                self.body = Some(Arc::new(b));
                self.problem = None;
            }
            Err(e) => self.problem = Some(e),
        }
        if let Some(t) = &self.tables {
            self.outfits = stage::outfits(p, &t.shared, &self.effects, &person.name);
        }
        self.outfit = self.outfit.min(self.outfits.len().saturating_sub(1));
        self.dress(p);
    }

    pub fn show_person(&mut self, person: Named, cx: &mut Context<Self>) {
        if self.person.as_ref() == Some(&person) {
            return;
        }
        let first = self.person.replace(person).is_none();
        self.outfit = 0;
        self.before.clear();
        let p = self.map.read(cx).session.package.clone();
        self.read_person(&p);
        self.pose();
        if first {
            // Characters face -Z: from the front, a little to the side.
            self.look_from(205., -10., cx);
        }
        self.redraw(cx);
    }

    pub fn show_outfit(&mut self, outfit: usize, cx: &mut Context<Self>) {
        self.outfit = outfit;
        let p = self.map.read(cx).session.package.clone();
        self.dress(&p);
        self.redraw(cx);
    }

    /// Puts on what the outfit has and what the user attached to the clip.
    fn dress(&mut self, p: &Package) {
        let gear = self.outfits.get(self.outfit).map(|o| o.gear.clone());
        let own = gear.into_iter().flatten().map(|w| (w, false));
        let clip = self.playing.as_ref().map(|c| c.name.as_str());
        let added = clip.map(attached_to).unwrap_or_default();
        let Some(scene) = &self.scene else { return };
        self.mounts = own
            .chain(added.into_iter().map(|w| (w, true)))
            .map(|(worn, attached)| Mount {
                mesh: worn
                    .find(p)
                    .and_then(|m| stage::worn_mesh(p, m, scene).ok()),
                worn,
                attached,
            })
            .collect();
    }

    fn read_clip(&mut self, name: &str, own: bool, p: &Package) {
        let Some(t) = &self.tables else { return };
        match motion::find(p, &t.library, name, Some(own)) {
            Ok((clip, own)) => {
                self.time = self.time.min(clip.seconds);
                self.playing = Some(Playing {
                    name: name.to_owned(),
                    own,
                    clip,
                    cues: people::cues(&t.shared, &self.effects, name),
                });
            }
            Err(e) => {
                self.playing = None;
                self.problem = Some(e);
            }
        }
    }

    pub fn show_clip(&mut self, name: &str, own: bool, cx: &mut Context<Self>) {
        // What one clip shows or hides stays so in the next.
        let now: Vec<_> = self
            .mounts
            .iter()
            .map(|m| (m.worn.name.clone(), self.is_shown(m)))
            .collect();
        let p = self.map.read(cx).session.package.clone();
        self.read_clip(name, own, &p);
        self.before.extend(now);
        self.time = 0.;
        self.held = None;
        if !own {
            self.tool = Tool::Select;
        }
        self.tell(cx);
        self.dress(&p);
        self.pose();
        self.redraw(cx);
    }

    fn read_weapon(&mut self, name: Option<&str>, p: &Package) {
        self.gun = None;
        let (Some(name), Some(t), Some(scene)) = (name, &self.tables, &self.scene) else {
            return;
        };
        if let Some(w) = t.shared.weapon(name) {
            match Gun::new(p, w, &self.effects, scene) {
                Ok(g) => self.gun = Some(g),
                Err(e) => self.problem = Some(e),
            }
        }
    }

    pub fn show_weapon(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        self.shots = Shots::default();
        let p = self.map.read(cx).session.package.clone();
        self.read_weapon(name, &p);
        self.tell(cx);
        self.redraw(cx);
    }

    /// Whether the game shows something worn at this time of the clip.
    pub fn is_shown(&self, m: &Mount) -> bool {
        let before = self.before.get(&m.worn.name).copied();
        let cues = self.playing.as_ref().map_or(&[][..], |c| &c.cues);
        m.worn
            .is_shown(cues, self.time, before.unwrap_or(!m.worn.hidden))
    }

    pub fn change_mount(&mut self, i: usize, f: impl FnOnce(&mut Worn), cx: &mut Context<Self>) {
        if let Some(m) = self.mounts.get_mut(i) {
            f(&mut m.worn);
            self.keep_attached();
            self.redraw(cx);
        }
    }

    pub fn attach(&mut self, mut worn: Worn, cx: &mut Context<Self>) {
        if self.playing.is_none() {
            return;
        }
        let taken = |n: &str| self.mounts.iter().any(|m| m.worn.name == n);
        if taken(&worn.name) {
            let first = worn.name.clone();
            worn.name = (2..)
                .map(|n| format!("{first} {n}"))
                .find(|n| !taken(n))
                .expect("a name is free");
        }
        (worn.on, worn.hidden) = (true, false);
        let p = self.map.read(cx).session.package.clone();
        let mesh = worn.find(&p).zip(self.scene.as_ref());
        let mesh = mesh.and_then(|(m, scene)| stage::worn_mesh(&p, m, scene).ok());
        self.mounts.push(Mount {
            worn,
            attached: true,
            mesh,
        });
        self.keep_attached();
        self.redraw(cx);
    }

    pub fn detach(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.mounts.get(i).is_some_and(|m| m.attached) {
            self.mounts.remove(i);
            self.keep_attached();
            self.redraw(cx);
        }
    }

    /// The game keeps what a clip carries on the disc, so what is tried out here is the user's own.
    fn keep_attached(&self) {
        let Some(clip) = &self.playing else { return };
        let mut all = storage::get(ATTACHED).unwrap_or_else(|| json!({}));
        let own: Vec<Value> = self
            .mounts
            .iter()
            .filter(|m| m.attached)
            .map(|m| {
                let w = &m.worn;
                json!({
                    "name": w.name, "model": w.model, "bone": w.bone, "place": w.place, "turn": w.turn, "on": w.on,
                })
            })
            .collect();
        let was = all.get(&clip.name).is_some();
        match all.as_object_mut() {
            Some(o) if own.is_empty() => {
                o.remove(&clip.name);
            }
            Some(o) => {
                o.insert(clip.name.clone(), own.into());
            }
            None => return,
        }
        if was || all.get(&clip.name).is_some() {
            storage::set(ATTACHED, all);
        }
    }

    // ── Time ─────────────────────────────────────────────────────────────────

    pub fn samples(&self) -> usize {
        self.playing.as_ref().map_or(1, |c| c.clip.samples())
    }

    pub fn seconds(&self) -> f32 {
        self.playing.as_ref().map_or(0., |c| c.clip.seconds)
    }

    /// The nearest sample.
    pub fn frame(&self) -> usize {
        let of = self.playing.as_ref().map(|c| c.clip.frame(self.time));
        of.map_or(0, |f| f.round() as usize)
    }

    pub fn set_time(&mut self, time: f32, cx: &mut Context<Self>) {
        self.time = time.clamp(0., self.seconds());
        self.held = None;
        self.pose();
        self.redraw(cx);
    }

    pub fn set_frame(&mut self, frame: i64, cx: &mut Context<Self>) {
        let last = self.samples() as i64 - 1;
        self.runs = false;
        let part = frame.clamp(0, last) as f32 / last.max(1) as f32;
        self.set_time(part * self.seconds(), cx);
    }

    pub fn play(&mut self, on: bool, cx: &mut Context<Self>) {
        self.runs = on && self.playing.is_some();
        if self.runs && !self.looped && self.time >= self.seconds() {
            self.time = 0.;
        }
        self.tick(cx);
        cx.notify();
    }

    pub fn fire(&mut self, cx: &mut Context<Self>) {
        if let Some(g) = self.gun.as_ref().filter(|_| self.with_weapon) {
            self.shots.fire(g, &self.effects);
            self.tick(cx);
        }
    }

    pub fn set_auto(&mut self, on: bool, cx: &mut Context<Self>) {
        self.shots.auto = on && self.gun.is_some() && self.with_weapon;
        self.tick(cx);
        cx.notify();
    }

    /// Goes on while something plays.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(TICK).await;
                let now = Instant::now();
                let t = (now - last).as_secs_f32().min(0.1);
                last = now;
                if !matches!(this.update(cx, |this, cx| this.go_on(t, cx)), Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Time goes on by `t` seconds; whether it still does after.
    pub fn go_on(&mut self, t: f32, cx: &mut Context<Self>) -> bool {
        if self.runs {
            let long = self.seconds();
            self.time += t * self.speed;
            if self.time >= long {
                if self.looped && long > 0. {
                    self.time %= long;
                } else {
                    self.time = long;
                    self.runs = false;
                }
            }
            self.pose();
        }
        if let (Some(gun), Some(held)) = (&self.gun, motion::held(&self.bones)) {
            self.shots.step(t, gun, held, &self.effects);
        }
        self.redraw(cx);
        self.ticking = self.runs || !self.shots.is_still();
        self.ticking
    }

    // ── Bones ────────────────────────────────────────────────────────────────

    pub fn bones(&self) -> &[Posed] {
        &self.bones
    }

    fn pose(&mut self) {
        let Some(body) = &self.body else {
            return self.bones.clear();
        };
        let clip = self.playing.as_ref().map(|c| &c.clip);
        self.bones = motion::pose(&body.skeleton, clip, self.time);
        if let Some((bone, local)) = self.held
            && let Some(b) = self.bones.get_mut(bone)
        {
            b.local = local;
            motion::settle(&mut self.bones);
        }
    }

    pub fn picked(&self) -> Option<usize> {
        motion::bone_of(&self.bones, self.bone.as_ref()?)
    }

    pub fn pick(&mut self, bone: Option<String>, cx: &mut Context<Self>) {
        self.bone = bone;
        self.redraw(cx);
    }

    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        let own = self.playing.as_ref().is_some_and(|c| c.own);
        self.tool = tool;
        if tool != Tool::Select && !own {
            self.tool = Tool::Select;
            notifications::info(
                cx,
                "This clip is shared by all maps. Copy it into the package to change it.",
            );
        }
        self.hover = None;
        self.redraw(cx);
    }

    /// Sets where the picked bone is, or how it is turned, at this frame.
    pub fn set_key(
        &mut self,
        place: Option<Vec3>,
        turn: Option<[f32; 4]>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(bone) = self.picked().map(|b| self.bones[b].name.clone()) else {
            return false;
        };
        self.set_key_at(&bone, self.frame(), place, turn, cx)
    }

    /// The same for a bone and a frame that need not be those that are shown any more.
    pub fn set_key_at(
        &mut self,
        bone: &str,
        frame: usize,
        place: Option<Vec3>,
        turn: Option<[f32; 4]>,
        cx: &mut Context<Self>,
    ) -> bool {
        let bone = motion::bone_of(&self.bones, bone);
        let (Some(bone), Some(clip)) = (bone, &self.playing) else {
            return false;
        };
        let bone = &self.bones[bone];
        let Some(track) = bone.track.map(|t| &clip.clip.tracks[t]) else {
            notifications::info(cx, format!("This clip does not have {}.", bone.name));
            return false;
        };
        let mut op = json!({
            "op": "setAnimationKey", "name": clip.name, "bone": track.name(), "frame": frame,
        });
        if let Some(v) = place {
            op["position"] = json!(v);
        }
        if let Some(q) = turn {
            op["rotation"] = json!(q);
        }
        self.do_edit(&op, cx).is_some()
    }

    pub fn do_edit(&mut self, op: &Value, cx: &mut Context<Self>) -> Option<Value> {
        let made = self.map.clone().update(cx, |m, cx| m.edit(op, cx));
        self.follow_map(cx);
        match made {
            Ok(v) => Some(v),
            Err(e) => {
                self.held = None;
                self.pose();
                self.redraw(cx);
                notifications::error(cx, e, CHANNEL);
                None
            }
        }
    }

    fn joints(&self) -> impl Iterator<Item = (usize, Vec3)> {
        // The first is what all stand on.
        let own = self
            .bones
            .iter()
            .enumerate()
            .filter(|(_, b)| b.parent.is_some());
        own.map(|(i, b)| (i, position_of(&b.world)))
    }

    fn bone_at(&self, [x, y]: [f32; 2]) -> Option<usize> {
        if !self.with_bones {
            return None;
        }
        let size = self.screen.size();
        self.joints()
            .filter_map(|(i, p)| {
                let [px, py, _] = self.screen.camera.project(p, size)?;
                Some((i, (px - x).hypot(py - y)))
            })
            .filter(|b| b.1 < NEAR)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|b| b.0)
    }

    fn gizmo(&self) -> Option<(Gizmo, gizmo::Frame, usize)> {
        let bone = self.picked()?;
        let b = &self.bones[bone];
        let mut frame = gizmo::Frame::world(position_of(&b.world));
        if self.tool == Tool::Turn {
            frame.axes = axes_of(&b.world).map(|a| {
                let l = map_editor::scene::length(a).max(1e-6);
                a.map(|v| v / l)
            });
        }
        let (camera, size) = (&self.screen.camera, self.screen.size());
        let g = Gizmo::new(self.tool, camera, size, frame, gizmo::Kind::Free)?;
        Some((g, frame, bone))
    }

    /// Where the camera is about to be put from: its way round, in degrees.
    pub fn look_from(&mut self, yaw: f32, pitch: f32, cx: &mut Context<Self>) {
        (self.screen.camera.yaw, self.screen.camera.pitch) = (yaw, pitch);
        self.frame_all(cx);
    }

    pub fn frame_all(&mut self, cx: &mut Context<Self>) {
        if let Some(b) = &self.body {
            let [low, high] = stage::bounds([(&b.posed(&self.bones, None), &IDENTITY)]);
            let size = self.screen.size();
            self.screen.camera.frame_in(low, high, size);
        }
        self.redraw(cx);
    }

    fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let line = |from, to, color, width, on_top| Line {
            from,
            to,
            color,
            width,
            on_top,
        };
        for i in -10..=10 {
            let at = i as f32;
            let color = if i == 0 {
                [0x60; 3]
            } else {
                [0x3C, 0x42, 0x4C]
            };
            out.push(line([at, 0., -10.], [at, 0., 10.], color, 1., false));
            out.push(line([-10., 0., at], [10., 0., at], color, 1., false));
        }
        if !self.with_bones {
            return out;
        }
        for (i, at) in self.joints() {
            let b = &self.bones[i];
            if let Some(p) = b.parent.filter(|p| *p > 0) {
                let from = position_of(&self.bones[p].world);
                out.push(line(from, at, [0x7F, 0xD3, 0xFF], 1.5, true));
            }
        }
        let own = self.body.as_ref().map_or(0, |b| b.skeleton.bones.len());
        let tracks = self.playing.as_ref().map(|c| &c.clip.tracks);
        for (i, at) in self.joints() {
            let b = &self.bones[i];
            let moves = b.track.zip(tracks).is_some_and(|(t, all)| all[t].moves());
            let picked = self.picked() == Some(i);
            let color = match () {
                _ if picked => PICKED,
                _ if i >= own => [0xB4, 0x8C, 0xFF],
                _ if moves => [0x46, 0xD0, 0x7A],
                _ => [0xD8; 3],
            };
            let size = if picked || self.under == Some(i) {
                9.
            } else {
                6.
            };
            out.push(line(at, at, color, size, true));
        }
        out
    }

    fn hint(&self) -> String {
        if let Some(b) = self.under.and_then(|i| self.bones.get(i)) {
            return b.name.clone();
        }
        match self.tool {
            Tool::Turn => "Drag a ring to turn the bone at this frame. Q stops.".into(),
            Tool::Move => "Drag an arrow to move the bone at this frame. Q stops.".into(),
            _ => "Click a joint: select · Drag: go round · Middle: slide · Space: play · , and .: a frame".into(),
        }
    }
}

/// What the user attached to a clip.
fn attached_to(clip: &str) -> Vec<Worn> {
    let all = storage::get(ATTACHED);
    let list = all.as_ref().and_then(|a| a[clip].as_array());
    let vector = |v: &Value| -> Vec3 { [0, 1, 2].map(|k| v[k].as_f64().unwrap_or(0.) as f32) };
    let text = |v: &Value| v.as_str().map(str::to_owned);
    list.into_iter()
        .flatten()
        .filter_map(|v| {
            Some(Worn {
                name: text(&v["name"])?,
                model: [text(&v["model"][0])?, text(&v["model"][1])?],
                bone: text(&v["bone"])?,
                place: vector(&v["place"]),
                turn: vector(&v["turn"]),
                on: v["on"] != false,
                hidden: false,
            })
        })
        .collect()
}

impl Viewed for AnimView {
    fn screen(&mut self) -> &mut Screen {
        &mut self.screen
    }

    fn is_heavy(&self) -> bool {
        false
    }

    fn picture(&mut self, full: bool, _: &mut Context<Self>) -> Option<(Arc<Scene>, View)> {
        let scene = self.scene.as_ref()?;
        let body = self.body.as_ref()?;
        let held = motion::held(&self.bones);
        let armed = self.gun.as_ref().filter(|_| self.with_weapon).zip(held);
        let mut drawn: Vec<(Arc<Mesh>, Matrix)> = Vec::new();
        if self.with_mesh {
            let glow = armed.and_then(|(g, held)| self.shots.glow(g, held, &self.effects));
            let posed = body.posed(&self.bones, glow.as_ref());
            drawn.push((Arc::new(posed), IDENTITY));
        }
        for m in &self.mounts {
            let on = m.worn.on && self.is_shown(m) && (m.attached || self.with_gear);
            if let (true, Some(mesh), Some(at)) = (on, &m.mesh, m.worn.matrix(&self.bones)) {
                drawn.push((mesh.clone(), at));
            }
        }
        if let Some((gun, held)) = armed {
            drawn.push((gun.mesh.clone(), *held));
            drawn.extend(self.shots.models(gun, held, &self.effects));
        }
        let items = drawn.into_iter().map(|(mesh, matrix)| Item {
            mesh,
            matrix,
            layer: Layer::Props,
            target: Target::Solid,
        });
        let scene = Arc::new(scene.with(items.collect()));
        let handle = match &self.press {
            Some(Press {
                drag: Drag::Bone(t),
                ..
            }) => Some(t.handle),
            _ => self.hover,
        };
        let mut lines = self.lines();
        lines.extend(self.gizmo().map(|g| g.0.lines(handle)).unwrap_or_default());
        for l in &mut lines {
            l.width = (l.width * self.screen.line_scale(full)).max(1.);
        }
        let view = View {
            camera: self.screen.camera,
            size: self.screen.picture_size(full),
            background: self.screen.background(full),
            shading: self.shading,
            light: self.light,
            lines,
            ..View::default()
        };
        Some((scene, view))
    }

    fn ahead(&self) -> f32 {
        let hips = self.joints().next();
        hips.map_or(10., |(_, p)| self.screen.far(p))
    }

    fn speed(&self, _: &App) -> f32 {
        self.ahead() * 0.7
    }

    fn down(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let around = self.screen.around(at, self.ahead());
        let drag = match e.button {
            MouseButton::Left => {
                let (camera, size) = (&self.screen.camera, self.screen.size());
                let hit = self.gizmo().and_then(|(g, frame, bone)| {
                    Some((g.hit(camera, size, at[0], at[1])?, frame, bone))
                });
                match hit.filter(|_| !e.modifiers.alt) {
                    Some(_) => {
                        let b = hit.as_ref().map(|h| &self.bones[h.2]);
                        if let Some(b) = b.filter(|b| b.track.is_none()) {
                            let text = format!("This clip does not have {}.", b.name);
                            return notifications::info(cx, text);
                        }
                        // A key is at a sample: what is dragged is the bone as it is there.
                        self.set_frame(self.frame() as i64, cx);
                        let (handle, _, bone) = hit.expect("it was hit");
                        let Some((_, frame, _)) = self.gizmo() else {
                            return;
                        };
                        let b = &self.bones[bone];
                        let above = b.parent.map_or(IDENTITY, |p| self.bones[p].world);
                        Drag::Bone(Box::new(Turning {
                            handle,
                            frame,
                            bone,
                            world: b.world,
                            above,
                        }))
                    }
                    None => Drag::Glide(Glide::Orbit(around)),
                }
            }
            MouseButton::Right => Drag::Glide(Glide::Look),
            MouseButton::Middle => Drag::Glide(Glide::Pan(self.screen.far(around))),
            _ => return,
        };
        self.press = Some(Press {
            drag,
            from: at,
            last: at,
            moved: false,
        });
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let Some(mut press) = self.press.take() else {
            let (camera, size) = (&self.screen.camera, self.screen.size());
            let gizmo = self.gizmo();
            let hover = gizmo.and_then(|(g, ..)| g.hit(camera, size, at[0], at[1]));
            let under = if hover.is_some() {
                None
            } else {
                self.bone_at(at)
            };
            if hover != self.hover || under != self.under {
                (self.hover, self.under) = (hover, under);
                self.redraw(cx);
            }
            return;
        };
        // Let go outside the window.
        if e.pressed_button.is_none() {
            self.held = None;
            self.pose();
            return self.redraw(cx);
        }
        if !press.moved && (at[0] - press.from[0]).hypot(at[1] - press.from[1]) < CLICK {
            self.press = Some(press);
            return;
        }
        press.moved = true;
        let [dx, dy] = [at[0] - press.last[0], at[1] - press.last[1]];
        press.last = at;
        match &press.drag {
            Drag::Glide(how) => self.screen.glide(*how, dx, dy),
            Drag::Bone(t) => {
                let steps = if e.modifiers.control {
                    Steps {
                        grid: 0.25,
                        angle: 15.,
                        ..Steps::default()
                    }
                } else {
                    Steps::default()
                };
                let (camera, size) = (&self.screen.camera, self.screen.size());
                let by = gizmo::drag(t.handle, camera, size, &t.frame, press.from, at, steps);
                let world = multiply(&by, &t.world);
                if let Some(back) = inverse(&t.above) {
                    self.held = Some((t.bone, multiply(&back, &world)));
                    self.pose();
                }
            }
        }
        self.press = Some(press);
        self.redraw(cx);
    }

    fn up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        match (press.drag, self.held) {
            (Drag::Bone(t), Some((_, local))) => {
                let kept = match t.handle {
                    Handle::Turn(_) => self.set_key(None, Some(motion::turn_of(&local)), cx),
                    _ => self.set_key(Some(position_of(&local)), None, cx),
                };
                self.held = None;
                if !kept {
                    self.pose();
                }
            }
            _ if !press.moved && e.button == MouseButton::Left => {
                let bone = self.bone_at(press.from);
                self.bone = bone.map(|b| self.bones[b].name.clone());
            }
            _ => {}
        }
        self.redraw(cx);
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
            return;
        }
        self.screen.fast = k.modifiers.shift;
        let frame = self.frame() as i64;
        match k.key.as_str() {
            "space" => self.play(!self.runs, cx),
            "enter" => self.fire(cx),
            "," => self.set_frame(frame - 1, cx),
            "." => self.set_frame(frame + 1, cx),
            "home" => self.set_frame(0, cx),
            "end" => self.set_frame(i64::MAX, cx),
            "f" => self.frame_all(cx),
            "q" => self.set_tool(Tool::Select, cx),
            "r" => self.set_tool(Tool::Turn, cx),
            "g" => self.set_tool(Tool::Move, cx),
            "escape" => {
                self.press = None;
                self.held = None;
                self.pose();
                self.pick(None, cx);
            }
            key => {
                if !screen::hold(self, key, cx) {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }
}

impl Focusable for AnimView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.screen.focus.clone()
    }
}

impl Render for AnimView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = match (&self.tables, &self.body) {
            (None, _) => Some("Reading the clips…".to_owned()),
            (_, None) => {
                let none = || "Choose a character.".to_owned();
                Some(self.problem.clone().unwrap_or_else(none))
            }
            _ => None,
        };
        let hint = self.hint();
        screen::surface(self, "anim-view", "AnimView", window, cx)
            .when(empty.is_none(), |d| d.child(screen::hint(hint)))
            .children(empty.map(screen::note))
    }
}
