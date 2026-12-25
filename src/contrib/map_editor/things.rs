//! What is selected in the 3D view, and the edits made on it: moved, lined up, copied, deleted, placed, painted.

use std::collections::HashSet;

use gpui_kit::{ClipboardItem, Context, Window};
use map_editor::{
    arrange::{self, Align, Brush, Chance},
    gizmo::Kind,
    matrix::{Matrix, Vec3, about, compose, multiply, position_of, scale_of, turn, yaw_of},
    prefabs,
    scene::{Layer, Scene, Target},
    zipper::geo::At,
};
use serde_json::{Value, json};

use super::{
    model_view::Named,
    screen::Viewed,
    viewport::{CHANNEL, Viewport},
};
use crate::platform::notifications;

/// What is selected, known again after an edit has moved everything along.
#[derive(Clone, PartialEq, Debug)]
pub enum Pick {
    Placed { at: At, model: String },
    Point(String),
}

impl Pick {
    pub fn of(scene: &Scene, target: Target) -> Option<Self> {
        Some(match target {
            Target::Instance(i) => Self::Placed {
                at: scene.instances[i].at,
                model: scene.instances[i].model.clone(),
            },
            Target::Point(i) => Self::Point(scene.points[i].name.clone()),
            Target::Solid => return None,
        })
    }

    pub fn target(&self, scene: &Scene) -> Option<Target> {
        match self {
            Self::Placed { at, model } => scene
                .instance(*at)
                .filter(|i| scene.instances[*i].model == *model)
                .map(Target::Instance),
            Self::Point(name) => scene
                .points
                .iter()
                .position(|p| p.name == *name)
                .map(Target::Point),
        }
    }

    pub fn item(&self, scene: &Scene) -> Option<usize> {
        scene.item(&self.target(scene)?)
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Placed {
                at: At::Clutter(_), ..
            } => Kind::Even,
            Self::Placed { .. } => Kind::Free,
            Self::Point(_) => Kind::Flat,
        }
    }
}

/// The edit that puts a thing where `m` says.
pub fn move_op(pick: &Pick, m: &Matrix) -> Value {
    match pick {
        Pick::Point(name) => {
            json!({ "op": "movePoint", "name": name, "position": position_of(m) })
        }
        Pick::Placed { at, .. } => {
            let op = match at {
                At::Clutter(_) => "moveClutter",
                _ => "moveInstance",
            };
            let (key, index) = at.key();
            json!({ "op": op, key: index, "matrix": m })
        }
    }
}

/// The model and the place of an edit that places something.
pub fn part_of(op: &Value) -> Option<(String, Matrix)> {
    let m = serde_json::from_value(op["matrix"].clone()).ok()?;
    Some((op["model"].as_str()?.to_owned(), m))
}

/// A name like this one that no point has.
fn free_name(name: &str, names: &[String]) -> String {
    let taken = |n: &str| names.iter().any(|p| p.eq_ignore_ascii_case(n));
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let mut all = (1..10_000).map(|n| format!("{stem}{n}"));
    all.find(|n| !taken(n)).unwrap_or_default()
}

/// What to call several edits at once.
fn of_many(what: &str, count: usize) -> String {
    match count {
        1 => format!("{what} a thing"),
        n => format!("{what} {n} things"),
    }
}

/// What things turn and grow about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pivot {
    Middle,
    /// Each about itself.
    Own,
    First,
}

/// What a dragged thing keeps to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Snap {
    Off,
    Grid,
    /// It stays on what is under it.
    Surface,
    /// The nearest corner to the mouse.
    Corner,
}

/// What a click puts on the map.
#[derive(Clone, PartialEq, Debug)]
pub enum Placing {
    Model(String),
    Prefab(String),
}

/// How new things are placed and painted.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Options {
    /// As clutter or as a prop; as the map has the model already unless said.
    pub clutter: Option<bool>,
    pub yaw: f32,
    pub random_yaw: bool,
    /// The same twice for one size.
    pub scale: [f32; 2],
    /// Stands along the slope.
    pub lean: bool,
    pub brush: Brush,
    pub erase: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            clutter: None,
            yaw: 0.,
            random_yaw: false,
            scale: [1.; 2],
            lean: false,
            brush: Brush {
                radius: 40.,
                spacing: 12.,
                density: 0.7,
                slope: 35.,
            },
            erase: false,
        }
    }
}

/// How much things differ from one another once they are varied.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Varies {
    /// Degrees to either side.
    pub turn: f32,
    /// From this many times the size they have to this many.
    pub scale: [f32; 2],
}

/// The most things one step copies.
const MOST: usize = 2000;

/// What a stroke of the brush has done until now.
pub struct Stroke {
    pub taken: Vec<Vec3>,
    pub new: Vec<Matrix>,
    pub gone: HashSet<usize>,
}

impl Viewport {
    // ── Selection ────────────────────────────────────────────────────────────

    pub fn select(&mut self, picks: Vec<Pick>, cx: &mut Context<Self>) {
        self.selected = picks;
        self.hover = None;
        self.redraw(cx);
    }

    /// Adds to the selection, or takes from it.
    pub fn toggle(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match self.selected.iter().position(|p| *p == pick) {
            Some(i) => {
                self.selected.remove(i);
            }
            None => self.selected.push(pick),
        }
        self.hover = None;
        self.redraw(cx);
    }

    /// Does something to these things instead of what is selected: a panel's field is left, and what was typed in it
    /// taken, only after something else was selected.
    pub fn with_picks(
        &mut self,
        picks: &[Pick],
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let selected = std::mem::replace(&mut self.selected, picks.to_vec());
        f(self, cx);
        self.selected = selected;
    }

    /// The selected things of the scene: their items with where they stand.
    pub fn chosen(&self, scene: &Scene) -> Vec<(Pick, usize, Matrix)> {
        self.selected
            .iter()
            .filter_map(|p| {
                let i = p.item(scene)?;
                let m = *self.settling.get(&i).unwrap_or(&scene.items[i].matrix);
                Some((p.clone(), i, m))
            })
            .collect()
    }

    /// Everything placed that is drawn with the models of what is selected.
    pub fn select_same(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let models: HashSet<&str> = self
            .selected
            .iter()
            .filter_map(|p| match p {
                Pick::Placed { model, .. } => Some(model.as_str()),
                Pick::Point(_) => None,
            })
            .collect();
        let all = (0..scene.instances.len())
            .filter(|i| models.contains(scene.instances[*i].model.as_str()))
            .filter_map(|i| Pick::of(&scene, Target::Instance(i)))
            .collect();
        self.select(all, cx);
    }

    /// Everything placed that the mouse can take.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let unseen = self.unseen_items(&scene);
        let is_fixed = |t: Target| matches!(t, Target::Instance(i) if scene.instances[i].fixed);
        let all = scene.items.iter().enumerate();
        let all = all
            .filter(|(n, i)| self.can_pick(i.layer) && !unseen.contains(n) && !is_fixed(i.target))
            .filter_map(|(_, i)| Pick::of(&scene, i.target))
            .collect();
        self.select(all, cx);
    }

    /// Adds what stands inside a rectangle of the view.
    pub fn select_in(&mut self, a: [f32; 2], b: [f32; 2], cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let size = self.screen.size();
        let inside = |k: usize, v: f32| (a[k].min(b[k])..=a[k].max(b[k])).contains(&v);
        let mut picks = self.selected.clone();
        let had: HashSet<usize> = picks.iter().filter_map(|p| p.item(&scene)).collect();
        let unseen = self.unseen_items(&scene);
        for (n, item) in scene.items.iter().enumerate() {
            if !self.can_pick(item.layer) || unseen.contains(&n) || had.contains(&n) {
                continue;
            }
            let [low, high] = arrange::bounds(&scene, n);
            let middle = std::array::from_fn(|k| (low[k] + high[k]) / 2.);
            let on = self
                .screen
                .camera
                .project(middle, size)
                .is_some_and(|[x, y, _]| inside(0, x) && inside(1, y));
            picks.extend(on.then(|| Pick::of(&scene, item.target)).flatten());
        }
        self.select(picks, cx);
    }

    /// Opens the Model Editor on what is selected, when it is one prop.
    pub fn open_model(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let map = self.map.read(cx);
        let [Pick::Placed { model, .. }] = &self.selected[..] else {
            return false;
        };
        let Some(model) = map.session.package.resolve(model) else {
            return false;
        };
        let (named, path) = (Named::of(model), map.session.path().to_owned());
        cx.defer_in(window, move |_, window, cx| {
            super::show_models(&path, Some(named), window, cx);
        });
        true
    }

    /// Whether the mouse takes things of a layer: it is drawn, not locked, and not the map itself.
    pub fn can_pick(&self, layer: Layer) -> bool {
        !matches!(layer, Layer::World | Layer::Sky | Layer::Collision)
            && !self.hidden.contains(&layer)
            && !self.locked.contains(&layer)
    }

    pub fn unseen_items(&self, scene: &Scene) -> HashSet<usize> {
        self.unseen.iter().filter_map(|p| p.item(scene)).collect()
    }

    /// Does not draw what is selected.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.unseen.append(&mut self.selected);
        self.redraw(cx);
    }

    /// Draws only what is selected of what the map places.
    pub fn isolate(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        if self.selected.is_empty() {
            return;
        }
        let placed = scene.items.iter();
        self.unseen = placed
            .filter(|i| matches!(i.layer, Layer::Props | Layer::Clutter))
            .filter_map(|i| Pick::of(&scene, i.target))
            .filter(|p| !self.selected.contains(p))
            .collect();
        self.redraw(cx);
    }

    pub fn show_all(&mut self, cx: &mut Context<Self>) {
        self.unseen.clear();
        self.redraw(cx);
    }

    // ── Edits ────────────────────────────────────────────────────────────────

    /// Makes an edit; what goes wrong is said in a notification.
    pub fn edit(&mut self, op: &Value, cx: &mut Context<Self>) -> Option<Value> {
        match self.map.update(cx, |m, cx| m.edit(op, cx)) {
            Ok(answer) => Some(answer),
            Err(e) => {
                self.settling.clear();
                notifications::error(cx, e, CHANNEL);
                None
            }
        }
    }

    /// Makes several edits as one.
    pub fn edit_all(&mut self, label: String, ops: Vec<Value>, cx: &mut Context<Self>) -> bool {
        match ops.len() {
            0 => false,
            _ => {
                let op = json!({ "op": "batch", "label": label, "ops": ops });
                self.edit(&op, cx).is_some()
            }
        }
    }

    /// Puts things where they are now, as one edit. They are drawn there until the scene has them there.
    pub fn put(&mut self, what: &str, things: Vec<(Pick, usize, Matrix)>, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let moved: Vec<_> = things
            .into_iter()
            // From where they are now, which the scene may not know yet.
            .filter(|(_, i, m)| self.settling.get(i).unwrap_or(&scene.items[*i].matrix) != m)
            .collect();
        let ops: Vec<_> = moved.iter().map(|(p, _, m)| move_op(p, m)).collect();
        self.settling.extend(moved.iter().map(|(_, i, m)| (*i, *m)));
        match &ops[..] {
            [] => {}
            [one] => {
                self.edit(one, cx);
            }
            _ => {
                self.edit_all(of_many(what, ops.len()), ops, cx);
            }
        }
        self.redraw(cx);
    }

    fn each(&mut self, what: &str, f: impl Fn(&Pick, &Matrix) -> Matrix, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let mut things = self.chosen(&scene);
        for (p, _, m) in &mut things {
            *m = f(p, m);
        }
        self.put(what, things, cx);
    }

    /// Where the selection turns about.
    pub fn pivot(&self, things: &[(Pick, usize, Matrix)]) -> Option<Vec3> {
        let (_, _, first) = things.first()?;
        if self.pivoting == Pivot::First || things.len() == 1 {
            return Some(position_of(first));
        }
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (_, _, m) in things {
            for (k, v) in position_of(m).into_iter().enumerate() {
                min[k] = min[k].min(v);
                max[k] = max[k].max(v);
            }
        }
        Some(std::array::from_fn(|k| (min[k] + max[k]) / 2.))
    }

    /// What all of the selection can do.
    pub fn kind(things: &[(Pick, usize, Matrix)]) -> Kind {
        let has = |k: Kind| things.iter().any(|(p, ..)| p.kind() == k);
        if has(Kind::Flat) {
            Kind::Flat
        } else if has(Kind::Even) || things.len() > 1 {
            Kind::Even
        } else {
            Kind::Free
        }
    }

    /// Where a thing is after a change of the whole selection about `pivot`.
    pub fn changed_by(&self, by: &Matrix, pivot: Vec3, m: &Matrix) -> Matrix {
        if self.pivoting != Pivot::Own {
            return multiply(by, m);
        }
        // The same change about its own place: what `by` does at the pivot, without moving it there.
        let mut own = *by;
        own[12..15].fill(0.);
        let moved = map_editor::matrix::apply(by, pivot);
        let mut out = multiply(&about(position_of(m), &own), m);
        for k in 0..3 {
            out[12 + k] += moved[k] - pivot[k];
        }
        out
    }

    pub fn move_by(&mut self, by: Vec3, cx: &mut Context<Self>) {
        self.each("Move", |_, m| multiply(&compose(by, 0., 1.), m), cx);
    }

    /// Moves what is selected a step of the grid: to the right, away from the camera, or up.
    pub fn nudge(&mut self, right: f32, ahead: f32, up: f32, cx: &mut Context<Self>) {
        let is_flat = self.selected.iter().any(|p| p.kind() == Kind::Flat);
        if self.selected.is_empty() || (up != 0. && is_flat) {
            return;
        }
        // Along the axis of the world that is nearest to where the camera looks.
        let yaw = ((self.screen.camera.yaw / 90.).round() * 90.).to_radians();
        let (s, c) = (yaw.sin().round(), yaw.cos().round());
        let g = self.grid;
        let by = [
            (right * c - ahead * s) * g,
            up * g,
            (-right * s - ahead * c) * g,
        ];
        self.move_by(by, cx);
    }

    pub fn turn_by(&mut self, degrees: f32, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let Some(pivot) = self.pivot(&self.chosen(&scene)) else {
            return;
        };
        let by = about(pivot, &turn([0., 1., 0.], degrees));
        let things = self
            .chosen(&scene)
            .into_iter()
            .map(|(p, i, m)| {
                let m = self.changed_by(&by, pivot, &m);
                (p, i, m)
            })
            .collect();
        self.put("Turn", things, cx);
    }

    /// Gives everything selected the same size.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let f = |p: &Pick, m: &Matrix| {
            let mut m = *m;
            if p.kind() != Kind::Flat {
                let by = scale / scale_of(&m).max(1e-6);
                for axis in [0, 4, 8] {
                    for v in &mut m[axis..axis + 3] {
                        *v *= by;
                    }
                }
            }
            m
        };
        self.each("Scale", f, cx);
    }

    /// Stands what is selected on the ground under it.
    pub fn drop_down(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let mut things = self.chosen(&scene);
        things.retain(|(p, ..)| p.kind() != Kind::Flat);
        let skip: HashSet<usize> = things.iter().map(|(_, i, _)| *i).collect();
        let count = things.len();
        things = things
            .into_iter()
            .filter_map(|(p, i, _)| Some((p, i, arrange::dropped(&scene, i, &skip)?)))
            .collect();
        if things.len() < count {
            notifications::info(cx, "There is no ground under some of what is selected.");
        }
        self.put("Drop", things, cx);
    }

    pub fn align(&mut self, axis: usize, how: Align, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let mut things = self.chosen(&scene);
        let boxes: Vec<_> = things
            .iter()
            .map(|(_, i, _)| arrange::bounds(&scene, *i))
            .collect();
        for ((_, _, m), by) in things.iter_mut().zip(arrange::align(&boxes, axis, how)) {
            m[12 + axis] += by;
        }
        self.put("Line up", things, cx);
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        // From the last, so that the others' places stay true.
        let mut picks = self.selected.clone();
        picks.sort_by_key(|p| match p {
            Pick::Placed { at, .. } => {
                let group = matches!(at, At::Clutter(_)) as u8;
                (group, std::cmp::Reverse(at.key().1))
            }
            Pick::Point(_) => (2, std::cmp::Reverse(0)),
        });
        let ops: Vec<Value> = picks
            .iter()
            .map(|p| match p {
                Pick::Placed { at, .. } => {
                    let op = match at {
                        At::Clutter(_) => "deleteClutter",
                        _ => "deleteInstance",
                    };
                    let (key, index) = at.key();
                    json!({ "op": op, key: index })
                }
                Pick::Point(name) => json!({ "op": "removePoint", "name": name }),
            })
            .collect();
        let done = match &ops[..] {
            [one] => self.edit(one, cx).is_some(),
            _ => {
                let label = of_many("Delete", ops.len());
                self.edit_all(label, ops, cx)
            }
        };
        if done {
            // What was hidden may now be known by another number.
            self.unseen.clear();
            self.select(Vec::new(), cx);
        }
    }

    /// Copies what is selected to beside it, and selects the copies.
    pub fn duplicate(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let beside = |(p, _, mut m): (Pick, usize, Matrix)| {
            m[12] += 2.;
            (p, m)
        };
        let copies = self.chosen(&scene).into_iter().map(beside).collect();
        if let Some(wanted) = self.copy_to(&scene, copies, cx) {
            self.wanted = wanted;
        }
    }

    /// Makes copies of what is selected, each a step on from the one before, and selects them all with it.
    pub fn repeat(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let (by, things) = (self.copies, self.chosen(&scene));
        let Some(pivot) = self.pivot(&things) else {
            return;
        };
        if by.count == 0 || (by.step == [0.; 3] && by.turn == 0.) {
            let text = "The copies would be in one place: give them a step or a turn.";
            return notifications::info(cx, text);
        }
        let skip: HashSet<usize> = things.iter().map(|(_, i, _)| *i).collect();
        let steps = arrange::repeat(&by, pivot);
        let mut copies = Vec::new();
        for (pick, _, m) in &things {
            let mut all: Vec<Matrix> = steps.iter().map(|s| multiply(s, m)).collect();
            if by.ground && pick.kind() != Kind::Flat {
                let places: Vec<Vec3> = all.iter().map(position_of).collect();
                let rises = arrange::rises(&scene, position_of(m), &places, &skip);
                for (m, up) in all.iter_mut().zip(rises) {
                    m[13] += up;
                }
            }
            copies.extend(all.into_iter().map(|m| (pick.clone(), m)));
        }
        if copies.len() > MOST {
            let text = format!(
                "That is {} things at once, and {MOST} is the most: make fewer copies.",
                copies.len()
            );
            return notifications::info(cx, text);
        }
        if let Some(mut wanted) = self.copy_to(&scene, copies, cx) {
            // With the first of each, so that undoing it leaves those selected for another try.
            wanted.extend(things.into_iter().map(|(p, _, m)| match p {
                Pick::Placed { model, .. } => (model, position_of(&m)),
                Pick::Point(name) => (name, position_of(&m)),
            }));
            self.wanted = wanted;
        }
    }

    /// Copies things to where the matrices say, as one edit. Answers what to select, by name and place.
    fn copy_to(
        &mut self,
        scene: &Scene,
        mut copies: Vec<(Pick, Matrix)>,
        cx: &mut Context<Self>,
    ) -> Option<Vec<(String, Vec3)>> {
        // From the last, as each copy moves what is after it along.
        copies.sort_by_key(|(p, _)| match p {
            Pick::Placed {
                at: At::Geo(i) | At::Placed(i),
                ..
            } => std::cmp::Reverse(*i),
            _ => std::cmp::Reverse(0),
        });
        let (mut ops, mut wanted) = (Vec::new(), Vec::new());
        let mut names: Vec<String> = scene.points.iter().map(|p| p.name.clone()).collect();
        for (pick, to) in &copies {
            match pick {
                Pick::Placed {
                    at: at @ (At::Geo(_) | At::Placed(_)),
                    model,
                } => {
                    let (key, index) = at.key();
                    ops.push(json!({ "op": "duplicateInstance", key: index, "matrix": to }));
                    wanted.push((model.clone(), position_of(to)));
                }
                Pick::Placed { model, .. } => {
                    ops.push(json!({ "op": "addClutter", "model": model, "matrix": to }));
                    wanted.push((model.clone(), position_of(to)));
                }
                Pick::Point(name) => {
                    let Some(p) = scene.points.iter().find(|p| p.name == *name) else {
                        continue;
                    };
                    let new = free_name(name, &names);
                    ops.push(
                        json!({ "op": "addPoint", "name": new, "kind": p.kind.name(),
                        "team": p.team, "position": position_of(to) }),
                    );
                    names.push(new.clone());
                    wanted.push((new, position_of(to)));
                }
            }
        }
        let label = of_many("Copy", ops.len());
        self.edit_all(label, ops, cx).then_some(wanted)
    }

    /// Turns and sizes what is selected by chance, each about itself, so that copies do not look alike.
    pub fn vary(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let by = self.varies;
        let mut things = self.chosen(&scene);
        things.retain(|(p, ..)| p.kind() != Kind::Flat);
        for (_, _, m) in &mut things {
            let degrees = self.chance.between(-by.turn, by.turn);
            let size = self.chance.between(by.scale[0], by.scale[1]).max(0.01);
            let own = multiply(&turn([0., 1., 0.], degrees), &compose([0.; 3], 0., size));
            let at = position_of(m);
            *m = multiply(&own, m);
            m[12..15].copy_from_slice(&at);
        }
        self.put("Vary", things, cx);
    }

    /// Puts another model where what is selected is.
    pub fn replace_model(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let things = self.chosen(&scene);
        let placed = |(p, _, m): &(Pick, usize, Matrix)| match p {
            Pick::Placed { at, .. } => Some((*at, position_of(m))),
            Pick::Point(_) => None,
        };
        let placed: Vec<_> = things.iter().filter_map(placed).collect();
        let keys: Vec<Value> = placed
            .iter()
            .map(|(at, _)| json!({ at.key().0: at.key().1 }))
            .collect();
        let op = json!({ "op": "replaceModel", "model": model, "things": keys });
        if self
            .edit(&op, cx)
            .is_some_and(|answer| answer["replaced"] != 0)
        {
            // What was hidden may now be known by another number.
            self.unseen.clear();
            let new = placed.into_iter().map(|(_, at)| (model.to_owned(), at));
            self.wanted = new.collect();
        }
    }

    /// Selects what an edit made, once the scene has it.
    pub fn find_wanted(&mut self, scene: &Scene) {
        if self.wanted.is_empty() {
            return;
        }
        let near = |a: Vec3, b: Vec3| (0..3).all(|k| (a[k] - b[k]).abs() < 0.01);
        self.selected = std::mem::take(&mut self.wanted)
            .into_iter()
            .filter_map(|(name, at)| {
                // The newest, when several stand there.
                let i = scene.instances.iter().rposition(|i| {
                    i.model.eq_ignore_ascii_case(&name) && near(position_of(&i.matrix), at)
                });
                let point = || scene.points.iter().position(|p| p.name == name);
                let target = i
                    .map(Target::Instance)
                    .or_else(|| point().map(Target::Point))?;
                Pick::of(scene, target)
            })
            .collect();
    }

    /// Puts what is selected on the clipboard, for this map or another.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let things: Vec<Value> = self
            .chosen(&scene)
            .iter()
            .filter_map(|(p, _, m)| match p {
                Pick::Placed { at, model } => Some(json!({
                    "op": if matches!(at, At::Clutter(_)) { "addClutter" } else { "placeInstance" },
                    "model": model, "matrix": m,
                })),
                Pick::Point(name) => {
                    let p = scene.points.iter().find(|p| p.name == *name)?;
                    Some(json!({
                        "op": "addPoint", "name": name, "kind": p.kind.name(), "team": p.team,
                        "position": position_of(m),
                    }))
                }
            })
            .collect();
        if !things.is_empty() {
            let text = json!({ "mapEditor": things }).to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        let v: Value = text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let Some(mut ops) = v["mapEditor"].as_array().cloned() else {
            return notifications::info(cx, "Copy something of a map first.");
        };
        let place = |o: &Value| -> Option<Vec3> {
            let (of, from) = match o["op"].as_str()? {
                "placeInstance" | "addClutter" => (&o["matrix"], 12),
                "addPoint" => (&o["position"], 0),
                _ => return None,
            };
            let [x, y, z] = [0, 1, 2].map(|k| of[from + k].as_f64().map(|v| v as f32));
            Some([x?, y?, z?])
        };
        ops.retain(|o| place(o).is_some());
        let Some(scene) = self.scene(cx).filter(|_| !ops.is_empty()) else {
            return;
        };
        // Beside where they were when that is seen, else in the middle of the view: another map may have nothing there.
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in ops.iter().filter_map(place) {
            for k in 0..3 {
                (low[k], high[k]) = (low[k].min(p[k]), high[k].max(p[k]));
            }
        }
        let from = [(low[0] + high[0]) / 2., low[1], (low[2] + high[2]) / 2.];
        let by = match self.is_seen(from) {
            true => [2., 0., 0.],
            false => {
                let to = self.middle();
                std::array::from_fn(|k| to[k] - from[k])
            }
        };
        let mut names: Vec<String> = scene.points.iter().map(|p| p.name.clone()).collect();
        let mut wanted = Vec::new();
        for o in &mut ops {
            let Some(at) = place(o) else { continue };
            let to: Vec3 = std::array::from_fn(|k| at[k] + by[k]);
            if o["op"] == "addPoint" {
                let name = free_name(o["name"].as_str().unwrap_or("Point"), &names);
                (o["name"], o["position"]) = (json!(name), json!(to));
                names.push(name.clone());
                wanted.push((name, to));
            } else {
                for (k, v) in to.iter().enumerate() {
                    o["matrix"][12 + k] = json!(v);
                }
                wanted.push((o["model"].as_str().unwrap_or_default().to_owned(), to));
            }
        }
        let label = of_many("Paste", ops.len());
        if self.edit_all(label, ops, cx) {
            self.wanted = wanted;
        }
    }

    // ── New things ───────────────────────────────────────────────────────────

    /// Whether a new one of a model goes with the clutter: what the map scatters already is scattered.
    pub fn is_clutter(&self, scene: &Scene, model: &str) -> bool {
        self.options.clutter.unwrap_or_else(|| {
            scene
                .instances
                .iter()
                .any(|i| matches!(i.at, At::Clutter(_)) && i.model.eq_ignore_ascii_case(model))
        })
    }

    /// The matrix for a new thing on the ground.
    pub fn new_matrix(&mut self, at: Vec3, normal: Vec3) -> Matrix {
        let o = self.options;
        let yaw = match o.random_yaw {
            true => self.chance.between(0., 360.),
            false => o.yaw,
        };
        let scale = self.chance.between(o.scale[0], o.scale[1]).max(0.01);
        let mut m = compose([0.; 3], yaw, scale);
        if o.lean {
            m = multiply(&arrange::lean(normal), &m);
        }
        m[12..15].copy_from_slice(&at);
        m
    }

    pub fn place(&mut self, what: Placing, at: Vec3, normal: Vec3, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        match what {
            Placing::Model(model) => {
                let op = match self.is_clutter(&scene, &model) {
                    true => "addClutter",
                    false => "placeInstance",
                };
                let m = self.new_matrix(at, normal);
                let op = json!({ "op": op, "model": model, "matrix": m });
                if self.edit(&op, cx).is_some() {
                    self.wanted = vec![(model, at)];
                }
            }
            Placing::Prefab(name) => {
                let yaw = match self.options.random_yaw {
                    true => self.chance.between(0., 360.),
                    false => self.options.yaw,
                };
                let op = json!({ "op": "placePrefab", "prefab": name, "position": at, "yaw": yaw });
                let parts = self.map.read(cx).session.prefabs.clone();
                let parts = parts.and_then(|d| prefabs::edits(&d, &name, at, yaw).ok());
                if self.edit(&op, cx).is_some() {
                    let parts = parts.iter().flatten().filter_map(part_of);
                    self.wanted = parts.map(|(model, m)| (model, position_of(&m))).collect();
                }
            }
        }
    }

    pub fn start_stroke(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(scene) = self.scene(cx) else { return };
        let taken = scene.instances.iter();
        let taken = taken
            .filter(|i| matches!(i.at, At::Clutter(_)) && i.model.eq_ignore_ascii_case(model))
            .map(|i| position_of(&i.matrix))
            .collect();
        self.stroke = Some(Stroke {
            taken,
            new: Vec::new(),
            gone: HashSet::new(),
        });
    }

    /// Paints with the brush at a place, or takes away there.
    pub fn paint(&mut self, model: &str, at: Vec3, erase: bool, cx: &mut Context<Self>) {
        let (Some(scene), Some(mut stroke)) = (self.scene(cx), self.stroke.take()) else {
            return;
        };
        let brush = self.options.brush;
        if erase {
            let near = |m: &Matrix| {
                let p = position_of(m);
                (p[0] - at[0]).hypot(p[2] - at[2]) <= brush.radius
            };
            for i in &scene.instances {
                if let At::Clutter(n) = i.at
                    && i.model.eq_ignore_ascii_case(model)
                    && near(&i.matrix)
                {
                    stroke.gone.insert(n);
                }
            }
        } else {
            let mut chance = Chance(self.chance.0);
            let new = arrange::scatter(&scene, at, &brush, &mut stroke.taken, &mut chance);
            self.chance = chance;
            for (place, normal) in new {
                let m = self.new_matrix(place, normal);
                stroke.new.push(m);
            }
        }
        self.stroke = Some(stroke);
    }

    /// Makes what the brush did, as one edit.
    pub fn end_stroke(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        let mut gone: Vec<_> = stroke.gone.into_iter().collect();
        gone.sort_unstable_by(|a, b| b.cmp(a));
        let mut ops: Vec<Value> = gone
            .iter()
            .map(|i| json!({ "op": "deleteClutter", "clutterIndex": i }))
            .collect();
        ops.extend(
            stroke
                .new
                .iter()
                .map(|m| json!({ "op": "addClutter", "model": model, "matrix": m })),
        );
        let what = if gone.is_empty() { "Paint" } else { "Erase" };
        let label = format!("{what} {} {model}", ops.len());
        self.edit_all(label, ops, cx);
    }

    /// A number of what is selected, for the panel: the place, the turn and the size.
    pub fn numbers(m: &Matrix) -> [f32; 5] {
        let [x, y, z] = position_of(m);
        [x, y, z, yaw_of(m), scale_of(m)]
    }
}
