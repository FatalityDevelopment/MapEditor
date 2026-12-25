//! The map in 3D: the mouse selects, drags the handles on what is selected and moves the camera; the keys fly it.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgba,
};
use map_editor::{
    arrange::{self, Chance, Repeat},
    gizmo::{self, Gizmo, Handle, Steps, Tool},
    guest::Outline,
    matrix::{Matrix, Vec3, axes_of, compose, multiply, position_of},
    prefabs,
    radar::{Blip, Of},
    render::{Camera, Light, Line, Shading, View},
    scene::{Layer, Mesh, PIN, Scene, Target},
    stage::Piece,
};

use super::{
    maps::Map,
    screen::{self, CLICK, Glide, OUTLINE, Screen, Viewed},
    things::{Options, Pick, Pivot, Placing, Snap, Stroke, Varies, part_of},
};
use serde_json::json;

use crate::{
    base::storage,
    platform::{configuration, notifications},
    theme,
};

pub const CHANNEL: &str = "Map Editor";
const LABELS: usize = 150;
/// How the map is shown, as the user had it last.
const KEPT: &str = "mapEditor.view";
const SNAPS: [Snap; 4] = [Snap::Off, Snap::Grid, Snap::Surface, Snap::Corner];
/// How far off the names of points are still shown.
const NAMED: f32 = 1200.;
/// How tall the pins of points are at least, on the screen, and how many times their size that may make them.
const PIN_HEIGHT: f32 = 20.;
const PIN_GROWS: f32 = 80.;
/// Marks nearer to each other than this are one.
const APART: f32 = 13.;
/// How far beside a small thing a click still takes it.
const NEARBY: f32 = 4.;

enum Drag {
    Glide(Glide),
    /// A rectangle that selects.
    Box,
    Handle {
        handle: Handle,
        frame: gizmo::Frame,
        /// What is dragged, and where each was.
        things: Things,
        now: Vec<Matrix>,
    },
    Paint(String),
}

/// What the mouse does instead of selecting.
#[derive(Clone, PartialEq, Debug)]
pub enum Mode {
    Select,
    Place(Placing),
    Brush(String),
    /// The places measured between: up to two.
    Measure(Vec<Vec3>),
}

/// Meshes and where they stand.
type Stood = Vec<(Arc<Mesh>, Matrix)>;
/// Things with their items and where they stand.
type Things = Vec<(Pick, usize, Matrix)>;

/// How far ahead the camera turns about when it looks at the sky.
const AHEAD: f32 = 60.;
/// How high above the ground somebody's eyes are.
const EYES: f32 = 16.;

struct Press {
    drag: Drag,
    from: [f32; 2],
    last: [f32; 2],
    moved: bool,
}

pub struct Viewport {
    pub map: Entity<Map>,
    pub screen: Screen,
    /// The place of the package it was shown whole for.
    framed: Option<Option<String>>,
    /// The mark that was clicked last, for another click to go on to the next in the same place.
    marked: Option<Mark>,
    pub tool: Tool,
    pub hidden: Vec<Layer>,
    /// Layers the mouse passes over.
    pub locked: Vec<Layer>,
    pub selected: Vec<Pick>,
    /// What an edit made, by model or name and place, to select once the scene has it.
    pub wanted: Vec<(String, Vec3)>,
    /// What is not drawn.
    pub unseen: Vec<Pick>,
    pub mode: Mode,
    pub options: Options,
    /// How copies follow one another, and how much things are varied.
    pub copies: Repeat,
    pub varies: Varies,
    pub stroke: Option<Stroke>,
    pub chance: Chance,
    pub pivoting: Pivot,
    /// The handles go along the thing's own axes.
    pub local: bool,
    pub snap: Snap,
    pub grid: f32,
    pub angle: f32,
    pub shading: Shading,
    pub light: Light,
    /// On foot: the camera stays above the ground.
    pub walking: bool,
    /// The marks of actions and objectives.
    pub marks: bool,
    /// The lines of paths and regions.
    pub paths: bool,
    pub regions: bool,
    /// Whether the characters are drawn at their starts, with what they wear and hold.
    pub people: bool,
    pub gear: bool,
    pub weapons: bool,
    /// Where the mouse is over the map, and the way up there.
    under: Option<(Vec3, Vec3)>,
    /// The meshes of what is about to be placed, and where they stand in it.
    ghost: Option<(Placing, Stood)>,
    press: Option<Press>,
    pub hover: Option<Handle>,
    /// Where dragged things were let go, until the scene has them there.
    pub settling: HashMap<usize, Matrix>,
}

impl Viewport {
    pub fn new(map: Entity<Map>, cx: &mut Context<Self>) -> Self {
        cx.observe(&map, |this, map, cx| {
            if map.read(cx).is_current() {
                this.settling.clear();
            }
            this.frame_once(cx);
            // What is selected may be gone. A new thing is not in the scene yet.
            let m = map.read(cx);
            if let (true, Some(scene)) = (m.is_current(), &m.scene) {
                this.find_wanted(scene);
                this.selected.retain(|p| p.target(scene).is_some());
                this.unseen.retain(|p| p.target(scene).is_some());
            }
            this.redraw(cx);
        })
        .detach();
        screen::watch(cx);
        let mut this = Self {
            map,
            screen: Screen::new(cx),
            framed: None,
            marked: None,
            tool: Tool::Move,
            hidden: vec![Layer::Sky, Layer::Collision],
            locked: Vec::new(),
            selected: Vec::new(),
            wanted: Vec::new(),
            unseen: Vec::new(),
            mode: Mode::Select,
            options: Options::default(),
            copies: Repeat {
                count: 5,
                step: [8., 0., 0.],
                turn: 0.,
                ground: true,
            },
            varies: Varies {
                turn: 180.,
                scale: [0.9, 1.1],
            },
            stroke: None,
            chance: Chance(0x9E37_79B9_7F4A_7C15),
            pivoting: Pivot::Middle,
            local: false,
            snap: Snap::Off,
            grid: 4.,
            angle: 15.,
            shading: Shading::Textured,
            light: Light::Baked,
            walking: false,
            marks: true,
            paths: true,
            regions: true,
            people: true,
            gear: true,
            weapons: true,
            under: None,
            ghost: None,
            press: None,
            hover: None,
            settling: HashMap::new(),
        };
        this.recall();
        this.frame_once(cx);
        this
    }

    /// The first scene is shown whole, and so is each other place of the package that is gone to.
    fn frame_once(&mut self, cx: &App) {
        let m = self.map.read(cx);
        let Some(scene) = &m.scene else { return };
        let guest = m.session.package.guest.as_ref();
        let place = guest.and_then(|g| g.place()).map(str::to_owned);
        if self.framed.as_ref() == Some(&place) || (self.framed.is_some() && !m.is_current()) {
            return;
        }
        let fov = self.screen.camera.fov;
        self.screen.camera = Camera {
            fov,
            ..Camera::framing([0.; 3], [1.; 3])
        };
        let size = self.screen.size();
        self.screen.camera.frame_in(scene.min, scene.max, size);
        if self.framed.is_some() {
            // What was selected and hidden is in the other place.
            self.selected.clear();
            self.unseen.clear();
            self.wanted.clear();
            self.walking = false;
        }
        if m.is_current() {
            self.framed = Some(place);
        }
    }

    pub fn scene(&self, cx: &App) -> Option<Arc<Scene>> {
        self.map.read(cx).scene.clone()
    }

    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        self.set_mode(Mode::Select, cx);
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.stroke = None;
        }
        self.hover = None;
        self.redraw(cx);
    }

    pub fn toggle_layer(&mut self, layer: Layer, cx: &mut Context<Self>) {
        match self.hidden.iter().position(|l| *l == layer) {
            Some(i) => {
                self.hidden.remove(i);
            }
            None => self.hidden.push(layer),
        }
        self.redraw(cx);
    }

    /// Shows what is selected from near, or the whole map.
    pub fn frame_selected(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (_, i, _) in self.chosen(&scene) {
            let [low, high] = arrange::bounds(&scene, i);
            for k in 0..3 {
                min[k] = min[k].min(low[k] - 3.);
                max[k] = max[k].max(high[k] + 3.);
            }
        }
        if min[0] > max[0] {
            return self.frame_all(cx);
        }
        let size = self.screen.size();
        self.screen.camera.frame_in(min, max, size);
        self.redraw(cx);
    }

    pub fn frame_all(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let size = self.screen.size();
        self.screen.camera.frame_in(scene.min, scene.max, size);
        self.redraw(cx);
    }

    /// Looks at what it looks at from a side.
    pub fn look_from(&mut self, yaw: f32, pitch: f32, cx: &mut Context<Self>) {
        let [w, h] = self.screen.size().map(|v| v as f32 / 2.);
        let around = self.screen.around([w, h], AHEAD);
        let by = [
            yaw - self.screen.camera.yaw,
            pitch - self.screen.camera.pitch,
        ];
        self.screen.camera.orbit(around, by[0], by[1]);
        self.redraw(cx);
    }

    /// Shows a place from as high as the camera is, looking the way it does: in the middle when it looks down.
    pub fn go_to(&mut self, x: f32, z: f32, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let ground = scene.ground([x, 1e5, z], &HashSet::new());
        let ground = ground.map_or(scene.min[1], |g| g.y);
        self.show_place([x, ground, z], f32::MAX, cx);
    }

    /// Shows a place from no higher over it than `most`.
    fn show_place(&mut self, [x, y, z]: Vec3, most: f32, cx: &mut Context<Self>) {
        let c = &mut self.screen.camera;
        let high = match self.walking {
            true => EYES,
            false => (c.eye[1] - y).min(most).max(EYES),
        };
        let f = c.forward();
        // So far back that it is in the middle; one who looks ahead goes there.
        let back = match !self.walking && f[1] < -0.17 {
            true => high / -f[1],
            false => 0.,
        };
        c.eye = [x - f[0] * back, y + high, z - f[2] * back];
        if self.walking {
            self.stand(cx);
        }
        self.redraw(cx);
    }

    /// Goes to what is marked on the minimap, and selects or opens it.
    pub fn go_to_blip(&mut self, blip: &Blip, cx: &mut Context<Self>) {
        let mut at = None;
        match &blip.of {
            Of::Point(name) => {
                if self.mode == Mode::Select {
                    self.select(vec![Pick::Point(name.clone())], cx);
                }
                at = self.scene(cx).and_then(|s| {
                    let i = Pick::Point(name.clone()).item(&s)?;
                    Some(position_of(&s.items[i].matrix))
                });
            }
            Of::Objective(name) => cx.emit(Go::Mission(name.clone())),
            Of::Action(row) => {
                let notes = self.map.read(cx).notes.clone();
                let marks = notes.iter().flat_map(|n| &n.action_marks);
                at = marks.into_iter().find(|m| m.3 == *row).map(|m| m.2);
                cx.emit(Go::Action(*row));
            }
        }
        match at {
            Some(at) => self.show_place(at, 150., cx),
            None => self.go_to(blip.x, blip.z, cx),
        }
    }

    /// Whether a place is in the view.
    pub fn is_seen(&self, at: Vec3) -> bool {
        let size = self.screen.size();
        let [w, h] = size.map(|v| v as f32);
        let on = self.screen.camera.project(at, size);
        on.is_some_and(|[x, y, _]| x > 0. && y > 0. && x < w && y < h)
    }

    /// The place in the middle of the view.
    pub fn middle(&self) -> Vec3 {
        let [w, h] = self.screen.size().map(|v| v as f32 / 2.);
        self.screen.around([w, h], AHEAD)
    }

    /// Keeps how the map is shown and what drags keep to, for the next one that is opened.
    pub fn remember(&self) {
        let place = |on: bool, i: usize| on.then_some(i);
        let shading = Shading::ALL.iter().enumerate();
        let light = Light::ALL.iter().enumerate();
        let layers = Layer::ALL.iter().filter(|l| self.hidden.contains(l));
        let snap = SNAPS.iter().position(|s| *s == self.snap);
        let kept = json!({
            "hidden": layers.map(|l| l.name()).collect::<Vec<_>>(),
            "shading": shading.filter_map(|(i, s)| place(s.0 == self.shading, i)).next(),
            "light": light.filter_map(|(i, l)| place(l.0 == self.light, i)).next(),
            "snap": snap, "grid": self.grid, "angle": self.angle, "local": self.local,
            "marks": self.marks, "paths": self.paths, "regions": self.regions,
            "people": self.people, "gear": self.gear, "weapons": self.weapons,
        });
        storage::set(KEPT, kept);
    }

    fn recall(&mut self) {
        let Some(kept) = storage::get(KEPT) else {
            return;
        };
        let at = |key: &str| kept[key].as_u64().map(|i| i as usize);
        if let Some(hidden) = kept["hidden"].as_array() {
            let has = |l: &Layer| hidden.iter().any(|h| h == l.name());
            self.hidden = Layer::ALL.into_iter().filter(has).collect();
        }
        if let Some(s) = at("shading").and_then(|i| Shading::ALL.get(i)) {
            self.shading = s.0;
        }
        if let Some(l) = at("light").and_then(|i| Light::ALL.get(i)) {
            self.light = l.0;
        }
        if let Some(s) = at("snap").and_then(|i| SNAPS.get(i)) {
            self.snap = *s;
        }
        for (key, to) in [("grid", &mut self.grid), ("angle", &mut self.angle)] {
            if let Some(v) = kept[key].as_f64().filter(|v| *v > 0.) {
                *to = v as f32;
            }
        }
        for (key, to) in [
            ("local", &mut self.local),
            ("marks", &mut self.marks),
            ("paths", &mut self.paths),
            ("regions", &mut self.regions),
            ("people", &mut self.people),
            ("gear", &mut self.gear),
            ("weapons", &mut self.weapons),
        ] {
            *to = kept[key].as_bool().unwrap_or(*to);
        }
    }

    /// Whether a mouse button is held on it.
    pub fn is_pressed(&self) -> bool {
        self.press.is_some()
    }

    /// Where things stand that are dragged, or were let go and are not in the scene there yet.
    fn moving(&self) -> HashMap<usize, Matrix> {
        let mut moved = self.settling.clone();
        if let Some(Press {
            drag: Drag::Handle { things, now, .. },
            ..
        }) = &self.press
        {
            moved.extend(things.iter().zip(now).map(|(t, m)| (t.1, *m)));
        }
        moved
    }

    /// Where what is selected stands, from above.
    pub fn selected_places(&self, cx: &App) -> Vec<[f32; 2]> {
        let Some(scene) = self.scene(cx) else {
            return Vec::new();
        };
        let moved = self.moving();
        let items = self.selected.iter().filter_map(|p| p.item(&scene));
        items
            .map(|i| moved.get(&i).unwrap_or(&scene.items[i].matrix))
            .map(|m| [m[12], m[14]])
            .collect()
    }

    /// How many times its size the pin at a place is drawn, to be seen from the camera.
    fn pin_scale(&self, at: Vec3, camera: &Camera) -> f32 {
        let far = camera.project(at, self.screen.size()).map_or(0., |p| p[2]);
        (PIN_HEIGHT * self.screen.pixel(far) / PIN).clamp(1., PIN_GROWS)
    }

    pub fn walk(&mut self, on: bool, cx: &mut Context<Self>) {
        self.walking = on;
        if on {
            self.screen.camera.pitch = 0.;
            self.stand(cx);
        }
        self.redraw(cx);
    }

    /// Puts the camera at the height of eyes over the ground under it.
    fn stand(&mut self, cx: &App) {
        let Some(scene) = self.scene(cx) else { return };
        let mut from = self.screen.camera.eye;
        // A step up is taken, a wall is not.
        from[1] -= EYES - 8.;
        let below = scene.ground(from, &HashSet::new());
        let [x, _, z] = from;
        let ground = below.or_else(|| scene.ground([x, 1e5, z], &HashSet::new()));
        if let Some(g) = ground {
            self.screen.camera.eye[1] = g.y + EYES;
        }
    }

    /// Where a place in the world is in the window.
    #[cfg(test)]
    pub fn on_screen(&self, p: Vec3) -> [f32; 2] {
        let [x, y, _] = self
            .screen
            .camera
            .project(p, self.screen.size())
            .expect("in sight");
        let o = self.screen.bounds.get().expect("drawn").origin;
        [x + f32::from(o.x), y + f32::from(o.y)]
    }

    /// How long the arrows on a thing there are.
    #[cfg(test)]
    pub fn arrow(&self, at: Vec3) -> f32 {
        let frame = gizmo::Frame::world(at);
        let kind = gizmo::Kind::Free;
        let g = Gizmo::new(
            Tool::Move,
            &self.screen.camera,
            self.screen.size(),
            frame,
            kind,
        )
        .expect("in sight");
        g.length()
    }

    // ── The mouse and the keys ───────────────────────────────────────────────

    fn gizmo(&self, cx: &App) -> Option<(Gizmo, gizmo::Frame, Things)> {
        if self.mode != Mode::Select {
            return None;
        }
        let scene = self.scene(cx)?;
        let mut things = self.chosen(&scene);
        let is_fixed = |i: usize| match scene.items[i].target {
            Target::Instance(i) => scene.instances[i].fixed,
            _ => false,
        };
        if things.iter().any(|(_, i, _)| is_fixed(*i)) {
            return None;
        }
        if let Some(Press {
            drag: Drag::Handle { now, .. },
            ..
        }) = &self.press
        {
            for ((_, _, m), now) in things.iter_mut().zip(now) {
                *m = *now;
            }
        }
        let at = self.pivot(&things)?;
        let kind = Self::kind(&things);
        let mut frame = gizmo::Frame::world(at);
        // A stretch is along what is stretched.
        if things.len() == 1
            && kind == gizmo::Kind::Free
            && (self.local || self.tool == Tool::Scale)
        {
            frame.axes = axes_of(&things[0].2);
        }
        let g = Gizmo::new(
            self.tool,
            &self.screen.camera,
            self.screen.size(),
            frame,
            kind,
        )?;
        Some((g, frame, things))
    }

    /// Where the dragged things go for the mouse at `at`.
    #[allow(clippy::too_many_arguments)]
    fn dragged(
        &self,
        handle: Handle,
        frame: &gizmo::Frame,
        things: &[(Pick, usize, Matrix)],
        from: [f32; 2],
        at: [f32; 2],
        other: bool,
        cx: &App,
    ) -> Vec<Matrix> {
        let size = self.screen.size();
        // Ctrl turns the steps on, or off when they are on.
        let steps = match (self.snap == Snap::Grid) != other {
            true => Steps {
                grid: self.grid,
                angle: self.angle,
                scale: 0.1,
            },
            false => Steps::default(),
        };
        let mut by = gizmo::drag(handle, &self.screen.camera, size, frame, from, at, steps);
        let moves = matches!(handle, Handle::Axis(_) | Handle::Ground);
        let Some(scene) = self.scene(cx) else {
            return things.iter().map(|t| t.2).collect();
        };
        let skip: HashSet<usize> = things.iter().map(|t| t.1).collect();
        if moves && self.snap == Snap::Corner {
            let corner = scene
                .items
                .iter()
                .enumerate()
                .filter(|(i, item)| {
                    let hidden = self.hidden.contains(&item.layer) || item.layer == Layer::Points;
                    !hidden && !skip.contains(i)
                })
                .filter_map(|(i, _)| {
                    arrange::corner_at(&scene, i, &self.screen.camera, size, at, 24.)
                })
                .min_by(|a, b| self.screen.far(*a).total_cmp(&self.screen.far(*b)));
            if let Some(corner) = corner {
                let to = std::array::from_fn(|k| corner[k] - frame.at[k]);
                by = compose(to, 0., 1.);
                if let Handle::Axis(i) = handle {
                    let far = map_editor::scene::dot(to, frame.axes[i]);
                    by = compose(frame.axes[i].map(|v| v * far), 0., 1.);
                }
            }
        }
        let mut now: Vec<Matrix> = things
            .iter()
            .map(|(_, _, m)| self.changed_by(&by, frame.at, m))
            .collect();
        if moves && self.snap == Snap::Surface && handle != Handle::Axis(1) {
            for ((pick, i, start), m) in things.iter().zip(&mut now) {
                if matches!(pick, Pick::Point(_)) {
                    continue;
                }
                let [low, high] = arrange::bounds(&scene, *i);
                let top = high[1].max(low[1] + 1.) + 40.;
                if let Some(g) = scene.ground([m[12], top, m[14]], &skip) {
                    m[13] = g.y + start[13] - low[1];
                }
            }
        }
        now
    }

    /// The place under the mouse and the way up there.
    fn under_mouse(&self, at: [f32; 2], cx: &App) -> Option<(Vec3, Vec3)> {
        let (frame, [x, y]) = self.screen.in_frame(at)?;
        let place = frame.place_at(x, y)?;
        let from = [place[0], place[1] + 0.5, place[2]];
        let ground = self.scene(cx)?.ground(from, &HashSet::new());
        let near = ground.filter(|g| (g.y - place[1]).abs() < 1.);
        Some((place, near.map_or([0., 1., 0.], |g| g.normal)))
    }

    fn brush(&mut self, model: &str, at: [f32; 2], other: bool, cx: &mut Context<Self>) {
        self.under = self.under_mouse(at, cx);
        if let Some((place, _)) = self.under {
            let erase = self.options.erase != other;
            self.paint(model, place, erase, cx);
        }
    }

    fn click(&mut self, at: [f32; 2], more: bool, cx: &mut Context<Self>) {
        let Some((frame, [x, y])) = self.screen.in_frame(at) else {
            return;
        };
        let place = frame.place_at(x, y);
        match self.mode.clone() {
            Mode::Select => {}
            Mode::Brush(_) => return,
            Mode::Place(what) => {
                match self.under_mouse(at, cx) {
                    Some((place, normal)) => self.place(what, place, normal, cx),
                    None => notifications::info(cx, "Click on the map to place it there."),
                }
                return;
            }
            Mode::Measure(mut places) => {
                if let Some(place) = place {
                    if places.len() > 1 {
                        places.clear();
                    }
                    places.push(place);
                    self.mode = Mode::Measure(places);
                }
                return;
            }
        }
        let Some(scene) = self.scene(cx) else { return };
        let wanted = |i: usize| scene.items.get(i).is_some_and(|i| self.can_pick(i.layer));
        let near = NEARBY * frame.size[0] as f32 / self.screen.size()[0] as f32;
        let item = frame.item_near(x, y, near, wanted);
        let pick = item.and_then(|i| Pick::of(&scene, scene.items[i].target));
        match (pick, more) {
            (Some(pick), true) => self.toggle(pick, cx),
            (None, true) => {}
            (pick, false) => self.select(pick.into_iter().collect(), cx),
        }
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    fn view(&self, full: bool, cx: &App) -> View {
        let mut moved = self.moving();
        let active = match &self.press {
            Some(Press {
                drag: Drag::Handle { handle, .. },
                ..
            }) => Some(*handle),
            _ => self.hover,
        };
        let mut lines = self
            .gizmo(cx)
            .map(|(g, ..)| g.lines(active))
            .unwrap_or_default();
        lines.extend(self.mode_lines());
        lines.extend(self.outlines(cx));
        for l in &mut lines {
            l.width = (l.width * self.screen.line_scale(full)).max(1.);
        }
        let scene = self.scene(cx);
        let targets = |s: &Arc<Scene>| -> Vec<Target> {
            self.selected.iter().filter_map(|p| p.target(s)).collect()
        };
        let people = self.crowd(&moved, cx);
        // The pins grow with the distance; the characters at them do not.
        if let Some(scene) = &scene {
            for (i, item) in scene.items.iter().enumerate() {
                if item.layer == Layer::Points {
                    let m = moved.entry(i).or_insert(item.matrix);
                    let by = self.pin_scale(position_of(m), &self.screen.camera);
                    m[..12].iter_mut().for_each(|v| *v *= by);
                }
            }
        }
        View {
            camera: self.screen.camera,
            size: self.screen.picture_size(full),
            background: self.screen.background(full),
            hidden: self.hidden.clone(),
            unseen: scene
                .as_ref()
                .map(|s| self.unseen_items(s))
                .unwrap_or_default(),
            shading: self.shading,
            light: self.light,
            edges: false,
            selected: scene.as_ref().map(targets).unwrap_or_default(),
            outline: OUTLINE,
            people,
            moved,
            lines,
            extra: self.ghosts(),
        }
    }

    /// The brush's ring and the measured line.
    fn mode_lines(&self) -> Vec<Line> {
        let line = |from, to, color| Line {
            from,
            to,
            color,
            width: 2.,
            on_top: true,
        };
        match (&self.mode, self.under) {
            (Mode::Brush(_), Some((at, _))) => {
                let on = |i: usize| {
                    let a = i as f32 / 40. * std::f32::consts::TAU;
                    let r = self.options.brush.radius;
                    [at[0] + r * a.cos(), at[1] + 0.5, at[2] + r * a.sin()]
                };
                let color = if self.options.erase {
                    [0xE5, 0x4B, 0x4B]
                } else {
                    [0x6C, 0xC2, 0x4A]
                };
                (0..40).map(|i| line(on(i), on(i + 1), color)).collect()
            }
            (Mode::Measure(places), under) => {
                let to = places.get(1).copied().or(under.map(|u| u.0));
                match (places.first(), to) {
                    (Some(from), Some(to)) => vec![line(*from, to, OUTLINE)],
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn outlines(&self, cx: &App) -> Vec<Line> {
        let Some(notes) = &self.map.read(cx).notes else {
            return Vec::new();
        };
        let shown = |o: &&Outline| {
            if o.is_region {
                self.regions
            } else {
                self.paths
            }
        };
        let mut out = Vec::new();
        for o in notes.outlines.iter().filter(shown) {
            for line in &o.lines {
                out.extend(line.windows(2).map(|w| Line {
                    from: w[0],
                    to: w[1],
                    color: o.color,
                    width: 1.5,
                    on_top: false,
                }));
            }
        }
        out
    }

    /// The characters at the points, which go along when their point is dragged.
    fn crowd(&self, moved: &HashMap<usize, Matrix>, cx: &App) -> Vec<(usize, Arc<Mesh>, Matrix)> {
        let map = self.map.read(cx);
        let (Some(scene), Some(notes), true) = (&map.scene, &map.notes, self.people) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for f in &notes.crowd.figures {
            let Some(i) = scene.item(&Target::Point(f.point)) else {
                continue;
            };
            if self
                .unseen
                .contains(&Pick::Point(scene.points[f.point].name.clone()))
            {
                continue;
            }
            let from = moved.get(&i).unwrap_or(&scene.items[i].matrix);
            let at = multiply(from, &f.place);
            for (piece, mesh, own) in f.pieces.iter() {
                let shown = match piece {
                    Piece::Body => true,
                    Piece::Gear => self.gear,
                    Piece::Weapon => self.weapons,
                };
                if shown {
                    out.push((i, mesh.clone(), multiply(&at, own)));
                }
            }
        }
        out
    }

    /// What a click or the brush places now.
    fn placing(&self) -> Option<Placing> {
        match &self.mode {
            Mode::Place(what) => Some(what.clone()),
            Mode::Brush(model) => Some(Placing::Model(model.clone())),
            _ => None,
        }
    }

    /// What is about to be placed, and what the brush has painted.
    fn ghosts(&self) -> Stood {
        let Some(what) = self.placing() else {
            return Vec::new();
        };
        let Some((_, parts)) = self.ghost.as_ref().filter(|(w, _)| *w == what) else {
            return Vec::new();
        };
        let mut at: Vec<Matrix> = self.stroke.iter().flat_map(|s| s.new.clone()).collect();
        if let (Mode::Place(_), Some((place, normal)), None) = (&self.mode, self.under, &self.press)
        {
            let o = self.options;
            let mut m = match what {
                Placing::Model(_) => compose([0.; 3], o.yaw, o.scale[0]),
                Placing::Prefab(_) => compose([0.; 3], o.yaw, 1.),
            };
            if o.lean && matches!(what, Placing::Model(_)) {
                m = multiply(&arrange::lean(normal), &m);
            }
            m[12..15].copy_from_slice(&place);
            at.push(m);
        }
        let one = |m: &Matrix| {
            let m = *m;
            parts
                .iter()
                .map(move |(mesh, own)| (mesh.clone(), multiply(&m, own)))
        };
        at.iter().flat_map(one).collect()
    }

    /// Has the meshes of what is about to be placed ready.
    fn ready_ghost(&mut self, cx: &App) {
        let Some(what) = self.placing() else { return };
        if self.ghost.as_ref().is_some_and(|(w, _)| *w == what) {
            return;
        }
        let map = self.map.read(cx);
        let p = &map.session.package;
        let Some(scene) = &map.scene else { return };
        let parts = match &what {
            Placing::Model(model) => vec![(model.clone(), compose([0.; 3], 0., 1.))],
            Placing::Prefab(name) => {
                let dir = map.session.prefabs.as_ref();
                let ops = dir.and_then(|d| prefabs::edits(d, name, [0.; 3], 0.).ok());
                ops.iter().flatten().filter_map(part_of).collect()
            }
        };
        let mesh = |(model, m): (String, Matrix)| Some((scene.mesh(p, p.resolve(&model)?)?, m));
        self.ghost = Some((what, parts.into_iter().filter_map(mesh).collect()));
    }

    /// The names of the points in sight, the nearest first, none over another.
    fn labels(&self, cx: &App) -> Vec<(String, [f32; 2], bool)> {
        let Some(scene) = self.scene(cx) else {
            return Vec::new();
        };
        if self.hidden.contains(&Layer::Points) {
            return Vec::new();
        }
        let (size, camera) = (self.screen.size(), self.screen.seen());
        let (moved, unseen) = (self.moving(), self.unseen_items(&scene));
        let mut all: Vec<_> = scene
            .items
            .iter()
            .enumerate()
            .filter_map(|(n, i)| {
                let Target::Point(p) = i.target else {
                    return None;
                };
                if unseen.contains(&n) {
                    return None;
                }
                let mut at = position_of(moved.get(&n).unwrap_or(&i.matrix));
                // Beside the pin's head.
                at[1] += PIN * 0.75 * self.pin_scale(at, &camera);
                let [x, y, far] = camera.project(at, size)?;
                let seen = x > 0. && y > 0. && x < size[0] as f32 && y < size[1] as f32;
                let name = &scene.points[p].name;
                let on = self
                    .selected
                    .iter()
                    .any(|s| matches!(s, Pick::Point(n) if n == name));
                (seen && (on || (far < NAMED && !self.screen.hides(at))))
                    .then(|| (far, name.clone(), [x, y], on))
            })
            .collect();
        // What is selected keeps its name.
        all.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.total_cmp(&b.0)));
        let mut out: Vec<(String, [f32; 2], bool)> = Vec::new();
        for (_, name, at, on) in all {
            let wide = |n: &str| n.chars().count() as f32 * 6. + 8.;
            let over = out.iter().any(|(n, [x, y], _)| {
                (at[1] - y).abs() < 14. && at[0] < x + wide(n) && *x < at[0] + wide(&name)
            });
            if on || !over {
                out.push((name, at, on));
            }
            if out.len() == LABELS {
                break;
            }
        }
        out
    }
}

impl Viewed for Viewport {
    fn screen(&mut self) -> &mut Screen {
        &mut self.screen
    }

    fn picture(&mut self, full: bool, cx: &mut Context<Self>) -> Option<(Arc<Scene>, View)> {
        let scene = self.scene(cx)?;
        self.ready_ghost(cx);
        Some((scene, self.view(full, cx)))
    }

    fn ahead(&self) -> f32 {
        AHEAD
    }

    fn speed(&self, cx: &App) -> f32 {
        match configuration::get_f64(cx, "mapEditor.moveSpeed") as f32 {
            _ if self.walking => 45.,
            s if s > 0. => s,
            _ => 40.,
        }
    }

    fn go(&mut self, right: f32, up: f32, forward: f32, cx: &mut Context<Self>) {
        if !self.walking {
            return self.screen.camera.go(right, up, forward);
        }
        let mut next = Camera {
            pitch: 0.,
            ..self.screen.camera
        };
        next.go(right, 0., forward);
        self.screen.camera.eye = next.eye;
        self.stand(cx);
    }

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.click_count == 2 && e.button == MouseButton::Left && self.open_model(window, cx) {
            return;
        }
        let at = self.screen.at(e.position);
        let drag = match e.button {
            MouseButton::Left if e.modifiers.alt => {
                Drag::Glide(Glide::Orbit(self.screen.around(at, AHEAD)))
            }
            MouseButton::Left if let Mode::Brush(model) = &self.mode => {
                let model = model.clone();
                self.start_stroke(&model, cx);
                self.brush(&model, at, e.modifiers.control, cx);
                Drag::Paint(model)
            }
            MouseButton::Left => {
                let hit = self.gizmo(cx).and_then(|(g, frame, things)| {
                    let handle = g.hit(&self.screen.camera, self.screen.size(), at[0], at[1])?;
                    let now = things.iter().map(|t| t.2).collect();
                    Some(Drag::Handle {
                        handle,
                        frame,
                        things,
                        now,
                    })
                });
                hit.unwrap_or_else(|| match e.modifiers.shift && self.mode == Mode::Select {
                    true => Drag::Box,
                    false => Drag::Glide(Glide::Orbit(self.screen.around(at, AHEAD))),
                })
            }
            MouseButton::Right => Drag::Glide(Glide::Look),
            MouseButton::Middle => {
                Drag::Glide(Glide::Pan(self.screen.far(self.screen.around(at, AHEAD))))
            }
            _ => return,
        };
        self.press = Some(Press {
            drag,
            from: at,
            last: at,
            moved: false,
        });
        self.redraw(cx);
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let size = self.screen.size();
        let Some(mut press) = self.press.take() else {
            let hover = self
                .gizmo(cx)
                .and_then(|(g, ..)| g.hit(&self.screen.camera, size, at[0], at[1]));
            let under = match self.mode {
                Mode::Select => None,
                _ => self.under_mouse(at, cx),
            };
            if hover != self.hover || under != self.under {
                self.hover = hover;
                self.under = under;
                self.redraw(cx);
            }
            return;
        };
        // Let go outside the window.
        if e.pressed_button.is_none() {
            return self.redraw(cx);
        }
        if !press.moved && (at[0] - press.from[0]).hypot(at[1] - press.from[1]) < CLICK {
            self.press = Some(press);
            return;
        }
        press.moved = true;
        let [dx, dy] = [at[0] - press.last[0], at[1] - press.last[1]];
        match &mut press.drag {
            Drag::Glide(how) => self.screen.glide(*how, dx, dy),
            Drag::Box => {}
            Drag::Paint(model) => {
                let model = model.clone();
                self.brush(&model, at, e.modifiers.control, cx);
            }
            Drag::Handle {
                handle,
                frame,
                things,
                now,
            } => {
                *now = self.dragged(
                    *handle,
                    frame,
                    things,
                    press.from,
                    at,
                    e.modifiers.control,
                    cx,
                );
            }
        }
        press.last = at;
        self.press = Some(press);
        self.redraw(cx);
    }

    fn up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        match press.drag {
            Drag::Handle { things, now, .. } => {
                if press.moved {
                    let things = things.into_iter().zip(now).map(|((p, i, _), m)| (p, i, m));
                    self.put("Move", things.collect(), cx);
                }
            }
            Drag::Box if press.moved => self.select_in(press.from, press.last, cx),
            Drag::Paint(model) => self.end_stroke(&model, cx),
            _ if !press.moved && e.button == MouseButton::Left => {
                self.click(press.from, e.modifiers.shift || e.modifiers.control, cx)
            }
            _ => {}
        }
        self.redraw(cx);
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        if m.alt && key == "h" {
            self.show_all(cx);
            return cx.stop_propagation();
        }
        if m.alt || m.platform {
            return;
        }
        if m.control {
            let map = self.map.clone();
            let done = match key {
                "z" if !m.shift => map.update(cx, |m, cx| m.undo(cx)),
                "y" | "z" => map.update(cx, |m, cx| m.redo(cx)),
                "d" => {
                    self.duplicate(cx);
                    Ok(String::new())
                }
                "c" => {
                    self.copy(cx);
                    Ok(String::new())
                }
                "v" => {
                    self.paste(cx);
                    Ok(String::new())
                }
                "a" => {
                    match m.shift {
                        true => self.select_same(cx),
                        false => self.select_all(cx),
                    }
                    Ok(String::new())
                }
                "left" | "right" | "up" | "down" | "pageup" | "pagedown" => {
                    let on = |more: &str, less: &str| (key == more) as i32 - (key == less) as i32;
                    let [right, ahead, up] = [
                        on("right", "left"),
                        on("up", "down"),
                        on("pageup", "pagedown"),
                    ];
                    self.nudge(right as f32, ahead as f32, up as f32, cx);
                    Ok(String::new())
                }
                _ => return,
            };
            if let Err(e) = done {
                notifications::info(cx, e);
            }
            return cx.stop_propagation();
        }
        self.screen.fast = m.shift;
        match key {
            "1" | "v" => self.set_tool(Tool::Select, cx),
            "2" | "g" => self.set_tool(Tool::Move, cx),
            "3" | "r" => self.set_tool(Tool::Turn, cx),
            "4" | "t" => self.set_tool(Tool::Scale, cx),
            "m" => self.set_mode(Mode::Measure(Vec::new()), cx),
            "f" if m.shift => self.walk(!self.walking, cx),
            "f" => self.frame_selected(cx),
            "home" => self.frame_all(cx),
            "end" => self.drop_down(cx),
            "h" if m.shift => self.isolate(cx),
            "h" => self.hide(cx),
            "z" => {
                let all = Shading::ALL.map(|s| s.0);
                let i = all.iter().position(|s| *s == self.shading).unwrap_or(0);
                self.shading = all[(i + 1) % all.len()];
                self.remember();
                self.redraw(cx);
            }
            "delete" | "x" => self.delete(cx),
            "escape" => {
                // A drag is taken back first, then the walk, then what the mouse does, then the selection.
                if self.press.take().is_some() {
                    self.stroke = None;
                } else if self.walking {
                    self.walking = false;
                } else if self.mode != Mode::Select {
                    self.mode = Mode::Select;
                } else {
                    self.selected.clear();
                }
                self.redraw(cx);
            }
            _ if screen::hold(self, key, cx) => {}
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// What a mark stands for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Action(usize),
    /// By its place among those of the notes.
    Objective(usize),
}

/// The marks of actions and objectives that are in one place of the view.
pub struct Marks {
    pub at: [f32; 2],
    color: u32,
    /// What each says and stands for, the most important first.
    pub all: Vec<(String, Mark)>,
    /// Something stands before it.
    behind: bool,
}

impl Marks {
    fn is_objective(&self) -> bool {
        matches!(self.all[0].1, Mark::Objective(_))
    }

    /// The one a click goes to: the one after that of the click before.
    fn next(&self, before: Option<Mark>) -> Mark {
        let at = self.all.iter().position(|m| Some(m.1) == before);
        self.all[at.map_or(0, |i| (i + 1) % self.all.len())].1
    }

    fn about(&self) -> String {
        let mut lines: Vec<_> = self.all.iter().take(8).map(|m| m.0.clone()).collect();
        if self.all.len() > lines.len() {
            lines.push(format!("and {} more", self.all.len() - lines.len()));
        }
        if self.all.len() > 1 {
            lines.push("Click again for the next".into());
        }
        lines.join("\n")
    }
}

/// A mark was clicked: the page shows what it is of.
pub enum Go {
    Action(usize),
    /// To the objective of this name.
    Mission(String),
}

impl gpui_kit::EventEmitter<Go> for Viewport {}

impl Viewport {
    /// What is under the mouse's keys now.
    fn hint(&self) -> String {
        let moved = match &self.press {
            Some(Press {
                drag:
                    Drag::Handle {
                        handle,
                        things,
                        now,
                        ..
                    },
                moved: true,
                ..
            }) => things
                .first()
                .zip(now.first())
                .map(|(t, m)| (handle, t.2, *m)),
            _ => None,
        };
        if let Some((handle, a, b)) = moved {
            let ([ax, ay, az, aw, sa], [bx, by, bz, bw, sb]) =
                (Self::numbers(&a), Self::numbers(&b));
            return match handle {
                Handle::Turn(1) => format!(
                    "Turned by {:.1} degrees",
                    (bw - aw + 540.).rem_euclid(360.) - 180.
                ),
                Handle::Turn(_) => "Turned".into(),
                Handle::Scale => format!("{:.2} times as large", sb / sa.max(1e-6)),
                Handle::Stretch(_) => "Stretched".into(),
                _ => format!("Moved by {:.1}, {:.1}, {:.1}", bx - ax, by - ay, bz - az),
            };
        }
        match &self.mode {
            Mode::Place(Placing::Model(what) | Placing::Prefab(what)) => {
                format!("Click on the map to place {what}. Esc stops.")
            }
            Mode::Brush(what) => format!("Drag to paint {what}; Ctrl erases. Esc stops."),
            Mode::Measure(places) => {
                let to = places.get(1).copied().or(self.under.map(|u| u.0));
                match (places.first(), to) {
                    (Some(a), Some(b)) => {
                        let (units, metres) = arrange::distance(*a, b);
                        format!("{units:.1} units, about {metres:.1} m")
                    }
                    _ => "Click two places to measure between them. Esc stops.".into(),
                }
            }
            Mode::Select if self.walking => {
                "W A S D: walk · Shift: run · Right drag: look · Esc: stop".into()
            }
            Mode::Select => {
                "Drag: go round · Shift+drag: select · Right: look · Middle: slide · W A S D Q E: fly".into()
            }
        }
    }

    /// The marks of actions and objectives in sight. Those that would cover each other are one.
    pub fn marks_in_sight(&self, cx: &App) -> Vec<Marks> {
        let map = self.map.read(cx);
        let (Some(notes), true) = (&map.notes, self.marks) else {
            return Vec::new();
        };
        let (size, camera) = (self.screen.size(), self.screen.seen());
        let objectives = notes.objectives.iter().enumerate().map(|(i, (o, y))| {
            let at = [o.x, y + 12., o.z];
            (Mark::Objective(i), o.color, o.label.clone(), at)
        });
        let actions = notes.action_marks.iter();
        let actions = actions
            .map(|(kind, label, at, row)| (Mark::Action(*row), kind.color(), label.clone(), *at));
        let mut all: Vec<_> = objectives
            .chain(actions)
            .filter_map(|(mark, color, label, place)| {
                let [x, y, far] = camera.project(place, size)?;
                let seen = x > 0. && y > 0. && x < size[0] as f32 && y < size[1] as f32;
                seen.then_some((far, mark, color, label, place, [x, y]))
            })
            .collect();
        let after = |m: &Mark| matches!(m, Mark::Action(_));
        all.sort_by(|a, b| after(&a.1).cmp(&after(&b.1)).then(a.0.total_cmp(&b.0)));
        let mut out: Vec<Marks> = Vec::new();
        for (_, mark, color, label, place, at) in all {
            let near = |m: &Marks| (m.at[0] - at[0]).hypot(m.at[1] - at[1]) < APART;
            match out.iter().position(near) {
                Some(i) => out[i].all.push((label, mark)),
                None if out.len() < LABELS => out.push(Marks {
                    at,
                    color,
                    all: vec![(label, mark)],
                    behind: self.screen.hides(place),
                }),
                None => {}
            }
        }
        out
    }

    fn mark(&self, m: Marks, cx: &Context<Self>) -> impl IntoElement + use<> {
        let [x, y] = m.at;
        let (is_objective, behind) = (m.is_objective(), m.behind);
        let side = if is_objective { 18. } else { 14. };
        let (first, count) = (m.all[0].1, m.all.len());
        let id = match first {
            Mark::Action(row) => ("map-action", row),
            Mark::Objective(i) => ("map-objective", i),
        };
        // Beside an objective is what it says.
        let name = (is_objective && !m.behind).then(|| {
            div()
                .absolute()
                .left(px(side))
                .top(px(0.))
                .px(px(3.))
                .rounded(px(2.))
                .text_size(px(10.))
                .whitespace_nowrap()
                .bg(rgba(0x00000090))
                .text_color(gpui_kit::rgb(m.color))
                .child(m.all[0].0.clone())
        });
        let mark = div()
            .id(id)
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(rgba(0x000000b0))
            .bg(gpui_kit::rgb(m.color))
            .text_size(px(9.))
            .text_color(rgba(0x000000ff))
            .when(count > 1, |d| d.child(count.to_string()));
        // Only when a click selects: what is placed, painted, measured or dragged goes on under them.
        let free = self.mode == Mode::Select && self.press.is_none();
        let mark = mark.when(free, |d| {
            let about = m.about();
            d.cursor_pointer()
                .block_mouse_except_scroll()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(about.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.screen.focus.clone().focus(window, cx);
                    let mark = m.next(this.marked);
                    this.marked = Some(mark);
                    match mark {
                        Mark::Action(row) => cx.emit(Go::Action(row)),
                        Mark::Objective(i) => {
                            let notes = this.map.read(cx).notes.clone();
                            if let Some(Of::Objective(name)) =
                                notes.and_then(|n| Some(n.objectives.get(i)?.0.of.clone()))
                            {
                                cx.emit(Go::Mission(name));
                            }
                        }
                    }
                }))
        });
        div()
            .absolute()
            .left(px(x - side / 2.))
            .top(px(y - side))
            .size(px(side))
            // One behind a wall is there, but not in the way.
            .when(behind, |d| d.opacity(0.35))
            .child(mark)
            .children(name)
    }
}

impl Focusable for Viewport {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.screen.focus.clone()
    }
}

impl Render for Viewport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = screen::surface(self, "map-view", "MapEditor", window, cx);
        let map = self.map.read(cx);
        let note = match (&map.problem, &map.scene) {
            (Some(p), _) => Some(p.clone()),
            (None, None) => Some("Reading the map…".into()),
            _ => None,
        };
        let labels = self.labels(cx);
        let marks = self.marks_in_sight(cx).into_iter();
        let marks: Vec<_> = marks.map(|m| self.mark(m, cx)).collect();
        surface
            .when(self.mode != Mode::Select, |d| d.cursor_crosshair())
            .children(labels.into_iter().map(|(name, [x, y], on)| {
                div()
                    .absolute()
                    .left(px(x + 6.))
                    .top(px(y - 8.))
                    .px(px(3.))
                    .rounded(px(2.))
                    .text_size(px(10.))
                    .bg(rgba(0x00000090))
                    .text_color(if on {
                        gpui_kit::rgb(0xffb030)
                    } else {
                        theme::foreground()
                    })
                    .child(name)
            }))
            .child(screen::hint(self.hint()))
            .children(match &self.press {
                Some(Press {
                    drag: Drag::Box,
                    from,
                    last,
                    moved: true,
                }) => Some(screen::band(*from, *last)),
                _ => None,
            })
            .children(marks)
            .children(note.map(screen::note))
    }
}
