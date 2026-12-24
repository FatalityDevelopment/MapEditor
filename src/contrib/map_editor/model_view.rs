//! A model in 3D: the mouse selects the whole of it, a drawing, a batch, vertices or faces, drags the handles on
//! them, and paints the model's colours and textures.

use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
};

use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, Window,
    prelude::FluentBuilder,
};
use map_editor::{
    gizmo::{self, Gizmo, Handle, Steps, Tool},
    matrix::{IDENTITY, Matrix, Vec3},
    picture,
    render::{Camera, Light, Line, Shading, View},
    scene::{self, Picture, Scene, Target},
    sculpt::{self, Brush, Follow, Level, Of, Paint, Selection, Stroke, Work},
    weights::{self, Way},
    zipper::{
        model::Chunk,
        package::{Model, Package},
        pictures,
    },
};
use serde_json::{Value, json};

use super::{
    maps::Map,
    screen::{self, CLICK, Glide, OUTLINE, Screen, Viewed},
    viewport::CHANNEL,
};
use crate::platform::notifications;

/// A model by its file and name.
#[derive(Clone, PartialEq, Debug)]
pub struct Named {
    pub archive: String,
    pub name: String,
}

impl Named {
    pub fn of(m: &Model) -> Self {
        Self {
            archive: m.archive.clone(),
            name: m.name.clone(),
        }
    }

    pub fn find<'a>(&self, p: &'a Package) -> Option<&'a Model> {
        p.model(&self.archive, &self.name)
    }
}

/// What the mouse does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Does {
    Change(Tool),
    /// Paints the model's own colours.
    Colors,
    /// Paints the texture under it.
    Texture,
    /// Paints how much a character's skin follows a bone.
    Weights,
}

enum Drag {
    Glide(Glide),
    Box(bool),
    Handle(Handle, gizmo::Frame, Follow),
    Colors,
    Texture(Stroke),
    Weights,
}

struct Press {
    drag: Drag,
    from: [f32; 2],
    last: [f32; 2],
    moved: bool,
    /// What the handle has done so far.
    by: Matrix,
    /// Where the brush touched last.
    dabbed: [f32; 2],
}

pub struct ModelView {
    pub map: Entity<Map>,
    pub model: Option<Named>,
    pub screen: Screen,
    pub work: Option<Arc<Work>>,
    /// The model as a drag has it now.
    live: Option<Vec<Chunk>>,
    /// The texture that is painted, as it is now.
    painted: Option<(String, Arc<Picture>)>,
    scene: Option<Arc<Scene>>,
    /// What `scene` shows has changed.
    old: bool,
    /// Goes up with every change of what the model looks like.
    pub version: u64,
    /// The revision `work` is of.
    built: Option<u64>,
    pub problem: Option<String>,
    pub level: Level,
    pub does: Does,
    pub selected: Selection,
    pub hidden: HashSet<usize>,
    pub shading: Shading,
    pub light: Light,
    pub edges: bool,
    pub normals: bool,
    pub floor: bool,
    pub snap: bool,
    pub grid: f32,
    pub soft: f32,
    pub mirror: bool,
    pub brush: Brush,
    pub lit: f32,
    pub paint: Paint,
    /// The bone whose weights are shown and painted.
    pub bone: usize,
    pub way: Way,
    /// The weight that [`Way::To`] brings.
    pub weight: f32,
    press: Option<Press>,
    hover: Option<Handle>,
    /// The place under a brush.
    under: Option<Vec3>,
    /// An edit is to be followed by selecting the faces it added; those that were selected, moved by this, when it says.
    adding: Option<Option<Matrix>>,
}

impl ModelView {
    pub fn new(map: Entity<Map>, cx: &mut Context<Self>) -> Self {
        cx.observe(&map, |this, _, cx| this.follow_map(cx)).detach();
        screen::watch(cx);
        Self {
            map,
            model: None,
            screen: Screen::new(cx),
            work: None,
            live: None,
            painted: None,
            scene: None,
            old: true,
            version: 0,
            built: None,
            problem: None,
            level: Level::Object,
            does: Does::Change(Tool::Move),
            selected: Selection::default(),
            hidden: HashSet::new(),
            shading: Shading::Textured,
            light: Light::Baked,
            edges: false,
            normals: false,
            floor: true,
            snap: false,
            grid: 1.,
            soft: 0.,
            mirror: false,
            brush: Brush {
                color: [200, 60, 50],
                radius: 2.,
                strength: 0.6,
            },
            lit: 1.,
            paint: Paint::Color,
            bone: 0,
            way: Way::More,
            weight: 1.,
            press: None,
            hover: None,
            under: None,
            adding: None,
        }
    }

    pub fn show(&mut self, model: Named, cx: &mut Context<Self>) {
        if self.model.as_ref() == Some(&model) {
            return;
        }
        self.model = Some(model);
        self.built = None;
        self.work = None;
        self.scene = None;
        self.live = None;
        self.press = None;
        (self.hover, self.under, self.adding) = (None, None, None);
        self.selected = Selection::default();
        self.hidden.clear();
        self.follow_map(cx);
        if self.does == Does::Weights {
            // The bones are others, if it has any.
            let bones = self.skin_bones();
            match bones.first() {
                Some(b) if !bones.iter().any(|b| b.0 == self.bone) => self.bone = b.0,
                Some(_) => {}
                None => self.does = Does::Change(Tool::Select),
            }
        }
        if let Some(work) = &self.work {
            let all = work.all(Level::Object, &HashSet::new());
            if let Some([low, high]) = work.bounds(&work.vertices(&all)) {
                let (fov, size) = (self.screen.camera.fov, self.screen.size());
                self.screen.camera = Camera::framing(low, high);
                self.screen.camera.fov = fov;
                self.screen.camera.frame_in(low, high, size);
                // A brush that suits the model.
                let size = scene::length(scene::sub(high, low));
                self.brush.radius = (size / 12. * 10.).round().max(1.) / 10.;
                self.grid = if size > 20. { 1. } else { 0.25 };
            }
        }
        self.redraw(cx);
    }

    /// Reads the model again when the package changed.
    fn follow_map(&mut self, cx: &mut Context<Self>) {
        let map = self.map.read(cx);
        let revision = map.session.revision;
        if self.built == Some(revision) {
            return;
        }
        let Some(model) = self.model.clone() else {
            return;
        };
        self.built = Some(revision);
        self.live = None;
        self.painted = None;
        self.touch();
        let p = &map.session.package;
        let read = model
            .find(p)
            .ok_or_else(|| format!("{} is no longer there.", model.name))
            .and_then(|m| p.mesh(m));
        match read {
            Ok(chunks) => {
                let work = Work::new(chunks);
                self.keep_selection(&work);
                self.work = Some(Arc::new(work));
                self.problem = None;
            }
            Err(e) => {
                self.work = None;
                self.scene = None;
                self.problem = Some(e);
            }
        }
        self.adding = None;
        self.redraw(cx);
    }

    fn touch(&mut self) {
        self.old = true;
        self.version += 1;
    }

    fn keep_selection(&mut self, work: &Work) {
        let Some(old) = &self.work else { return };
        if let Some(by) = self.adding.take() {
            let mut faces = work.new_faces(old);
            if let Some(by) = by {
                let middle = |[a, b, c]: [Vec3; 3]| -> Vec3 {
                    std::array::from_fn(|k| (a[k] + b[k] + c[k]) / 3.)
                };
                let to: Vec<Vec3> = old
                    .picked(&self.selected)
                    .map(|of| map_editor::matrix::apply(&by, middle(old.corners(of))))
                    .collect();
                let near = |of: &Of| {
                    let at = middle(work.corners(*of));
                    to.iter().any(|t| scene::length(scene::sub(*t, at)) < 0.02)
                };
                // Batches that were pulled out different ways are not found like this: then all of it is.
                if faces.iter().any(near) {
                    faces.retain(near);
                }
            }
            if !faces.is_empty() {
                self.level = Level::Face;
                self.selected = Selection {
                    faces,
                    ..Selection::default()
                };
                return;
            }
        }
        let size = |w: &Work| -> Vec<_> {
            let all = w.chunks.iter();
            all.map(|c| (c.positions.len(), c.triangles.len()))
                .collect()
        };
        if size(old) != size(work) {
            // The numbers mean others now; whole batches are found by where they are drawn.
            let count = work.chunks.len();
            let same = old.chunks.len() == count;
            self.selected.vertices.clear();
            self.selected.faces.clear();
            self.selected.chunks.retain(|_| same);
            self.hidden.retain(|c| same && *c < count);
        }
    }

    pub fn package<'a>(&self, cx: &'a App) -> &'a Package {
        &self.map.read(cx).session.package
    }

    /// Makes an edit of the model, with its name given.
    pub fn edit(&mut self, mut op: Value, cx: &mut Context<Self>) -> Option<Value> {
        let model = self.model.clone()?;
        let ops: &mut dyn Iterator<Item = &mut Value> = match op["ops"].as_array_mut() {
            Some(list) => &mut list.iter_mut(),
            None => &mut std::iter::once(&mut op),
        };
        for op in ops {
            op["model"] = model.name.clone().into();
            if op["op"] != "setPalette" {
                op["archive"] = model.archive.clone().into();
            }
        }
        self.do_edit(&op, cx)
    }

    pub fn do_edit(&mut self, op: &Value, cx: &mut Context<Self>) -> Option<Value> {
        let made = self.map.clone().update(cx, |m, cx| m.edit(op, cx));
        // The map tells of its change later, and until then the drag's end would be drawn as its start.
        self.follow_map(cx);
        match made {
            Ok(v) => Some(v),
            Err(e) => {
                self.adding = None;
                self.live = None;
                self.painted = None;
                self.touch();
                self.redraw(cx);
                notifications::error(cx, e, CHANNEL);
                None
            }
        }
    }

    /// Makes the edit that keeps some changed batches.
    pub fn keep(&mut self, now: &[Chunk], label: &str, cx: &mut Context<Self>) {
        let op = self.work.as_ref().and_then(|w| w.difference(now));
        match (op, &self.model) {
            (Some(mut op), Some(model)) => {
                op["label"] = format!("{label} {}", model.name).into();
                self.edit(op, cx);
            }
            _ => {
                self.live = None;
                self.touch();
                self.redraw(cx);
            }
        }
    }

    /// Shows changed batches without keeping them.
    pub fn try_on(&mut self, now: Vec<Chunk>, cx: &mut Context<Self>) {
        self.live = Some(now);
        self.touch();
        self.redraw(cx);
    }

    /// Shows the model as it is again.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        (self.live, self.painted) = (None, None);
        self.touch();
        self.redraw(cx);
    }

    pub fn select(&mut self, s: Selection, cx: &mut Context<Self>) {
        self.selected = s;
        self.redraw(cx);
    }

    pub fn set_level(&mut self, level: Level, cx: &mut Context<Self>) {
        // What was selected stays, as far as the other way can say it.
        if let Some(work) = self.work.clone() {
            let s = &self.selected;
            let chunks = || -> BTreeSet<usize> {
                let own = work.vertices(s).into_iter().map(|v| v.0);
                own.chain(s.chunks.iter().copied()).collect()
            };
            self.selected = match level {
                _ if s.is_empty() => Selection::default(),
                Level::Object => work.all(level, &self.hidden),
                Level::Visual => {
                    let mut out = Selection::default();
                    for c in chunks() {
                        out.chunks
                            .extend(work.visual(&work.chunks[c].visual).chunks);
                    }
                    out
                }
                Level::Batch => Selection {
                    chunks: chunks(),
                    ..Selection::default()
                },
                Level::Vertex => Selection {
                    vertices: work.vertices(s),
                    ..Selection::default()
                },
                Level::Face => Selection {
                    faces: work.picked(s).collect(),
                    ..Selection::default()
                },
            };
        }
        self.level = level;
        self.redraw(cx);
    }

    /// The bones of a character, by their places, that its skin follows.
    pub fn skin_bones(&self) -> Vec<(usize, String)> {
        let skin = self.work.iter().flat_map(|w| &w.chunks);
        let Some(skin) = skin.filter_map(|c| c.skin.as_ref()).next() else {
            return Vec::new();
        };
        let all = skin.skeleton.bones.iter().enumerate();
        all.filter(|(_, b)| b.id.is_some())
            .map(|(i, b)| (i, b.name.clone()))
            .collect()
    }

    pub fn set_does(&mut self, does: Does, cx: &mut Context<Self>) {
        if does == Does::Weights {
            let bones = self.skin_bones();
            let Some(first) = bones.first() else {
                return notifications::info(cx, "Only characters with bones have weights.");
            };
            if !bones.iter().any(|b| b.0 == self.bone) {
                self.bone = first.0;
            }
        }
        // The view is by weights, or no longer is.
        self.touch();
        self.does = does;
        self.hover = None;
        self.under = None;
        self.redraw(cx);
    }

    /// The middle of what is selected.
    pub fn middle(&self) -> Option<Vec3> {
        let work = self.work.as_ref()?;
        let [low, high] = work.bounds(&work.vertices(&self.selected))?;
        Some(std::array::from_fn(|k| (low[k] + high[k]) / 2.))
    }

    pub fn frame_selected(&mut self, cx: &mut Context<Self>) {
        let Some(work) = &self.work else { return };
        let all = || work.vertices(&work.all(Level::Object, &self.hidden));
        let own = work.bounds(&work.vertices(&self.selected));
        if let Some([low, high]) = own.or_else(|| work.bounds(&all())) {
            let size = self.screen.size();
            self.screen.camera.frame_in(low, high, size);
        }
        self.redraw(cx);
    }

    /// Moves, turns or scales what is selected by a matrix.
    pub fn change(&mut self, m: &Matrix, label: &str, cx: &mut Context<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        let follow = work.follow(&work.vertices(&self.selected), self.soft, self.mirror);
        self.keep(&work.moved(&follow, m), label, cx);
    }

    /// The batches an edit of whole batches is on: those of the selection, or none for all.
    pub fn batches(&self) -> Vec<usize> {
        let Some(work) = &self.work else {
            return Vec::new();
        };
        let own: BTreeSet<usize> = work.vertices(&self.selected).iter().map(|v| v.0).collect();
        let mut out: Vec<usize> = own.iter().map(|c| work.chunks[*c].offset).collect();
        out.dedup();
        out
    }

    /// The faces that are selected, as edits take them.
    fn faces(&self) -> Option<Value> {
        let faces = self.work.as_ref()?.faces(&self.selected);
        let all = faces.iter();
        let list: Vec<Value> = all
            .map(|(offset, t)| json!({ "offset": offset, "triangles": t }))
            .collect();
        (!list.is_empty()).then(|| list.into())
    }

    pub fn face_edit(&mut self, op: &str, distance: Option<f32>, cx: &mut Context<Self>) {
        let (Some(faces), Some(work)) = (self.faces(), &self.work) else {
            return notifications::info(cx, "Select some faces, or batches, first.");
        };
        self.adding = match op {
            "duplicateFaces" => Some(None),
            "extrudeFaces" => {
                let of: Vec<Of> = work.picked(&self.selected).collect();
                let way = work.facing(&of);
                let mut by = IDENTITY;
                for k in 0..3 {
                    by[12 + k] = way[k] * distance.unwrap_or(0.);
                }
                Some(Some(by))
            }
            _ => None,
        };
        let before = self.selected.clone();
        if op == "deleteFaces" {
            self.selected = Selection::default();
        }
        let op = json!({ "op": op, "faces": faces, "distance": distance });
        if self.edit(op, cx).is_none() {
            self.selected = before;
        }
    }

    /// Smaller faces inside the selected ones.
    pub fn inset(&mut self, to: f32, cx: &mut Context<Self>) {
        let (Some(at), Some(faces)) = (self.middle(), self.faces()) else {
            return notifications::info(cx, "Select some faces, or batches, first.");
        };
        let m = super::model_side::scaled(at, [to; 3]);
        self.adding = Some(Some(m));
        self.edit(
            json!({ "op": "extrudeFaces", "faces": faces, "distance": 0, "matrix": m }),
            cx,
        );
    }

    /// Adds a mesh to the drawing that is selected, or to the first, and selects it.
    pub fn add_mesh(&mut self, mut op: Value, cx: &mut Context<Self>) {
        let Some(work) = &self.work else { return };
        let own = work.vertices(&self.selected).first().map_or(0, |v| v.0);
        if let Some(c) = work.chunks.get(own) {
            op["visual"] = c.visual.clone().into();
        }
        self.adding = Some(None);
        self.edit(op, cx);
    }

    pub fn snap_to_grid(&mut self, cx: &mut Context<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        let grid = self.grid;
        let mut now = work.chunks.clone();
        for (c, v) in work.vertices(&self.selected) {
            for x in &mut now[c].positions[v] {
                *x = (*x / grid).round() * grid;
            }
        }
        self.keep(&now, "Snap", cx);
    }

    /// Gives the selection, or all, the brush's colour, or full brightness.
    pub fn fill(&mut self, plain: bool, cx: &mut Context<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        let mut of = work.vertices(&self.selected);
        if of.is_empty() {
            of = work.vertices(&work.all(Level::Object, &self.hidden));
        }
        let lit = self.lit;
        let color = match plain {
            true => [0x80; 3],
            false => self
                .brush
                .color
                .map(|c| (f32::from(c) / 255. * 128. * lit).min(255.) as u8),
        };
        let mut now = work.chunks.clone();
        let mut any = false;
        for (c, v) in of {
            if let Some(colors) = &mut now[c].colors {
                colors[v][..3].copy_from_slice(&color);
                any = true;
            }
        }
        if !any {
            return notifications::info(cx, "It has no colours of its own.");
        }
        self.keep(&now, "Fill", cx);
    }

    pub fn batches_or_all(&self) -> Option<Vec<usize>> {
        Some(self.batches()).filter(|b| !b.is_empty())
    }

    pub fn hide_selected(&mut self, others: bool, cx: &mut Context<Self>) {
        let Some(work) = &self.work else { return };
        let own: HashSet<usize> = work.vertices(&self.selected).iter().map(|v| v.0).collect();
        if own.is_empty() {
            return;
        }
        for c in 0..work.chunks.len() {
            if own.contains(&c) != others {
                self.hidden.insert(c);
            }
        }
        if !others {
            self.selected = Selection::default();
        }
        self.redraw(cx);
    }

    pub fn show_all(&mut self, cx: &mut Context<Self>) {
        self.hidden.clear();
        self.redraw(cx);
    }

    /// The batches as they are drawn now.
    pub fn now(&self) -> &[Chunk] {
        match (&self.live, &self.work) {
            (Some(l), _) => l,
            (_, Some(w)) => &w.chunks,
            _ => &[],
        }
    }

    // ── The mouse ────────────────────────────────────────────────────────────

    fn gizmo(&self) -> Option<(Gizmo, gizmo::Frame)> {
        let Does::Change(tool) = self.does else {
            return None;
        };
        let mut at = self.middle()?;
        if let Some(Press {
            drag: Drag::Handle(_, frame, _),
            by,
            moved: true,
            ..
        }) = &self.press
        {
            at = map_editor::matrix::apply(by, frame.at);
        }
        let frame = gizmo::Frame::world(at);
        let (camera, size) = (&self.screen.camera, self.screen.size());
        let g = Gizmo::new(tool, camera, size, frame, gizmo::Kind::Free)?;
        Some((g, frame))
    }

    fn by(
        &self,
        handle: Handle,
        frame: &gizmo::Frame,
        from: [f32; 2],
        to: [f32; 2],
        other: bool,
    ) -> Matrix {
        let steps = if self.snap != other {
            Steps {
                grid: self.grid,
                angle: 15.,
                scale: 0.1,
            }
        } else {
            Steps::default()
        };
        let (camera, size) = (&self.screen.camera, self.screen.size());
        gizmo::drag(handle, camera, size, frame, from, to, steps)
    }

    fn hit(&self, at: [f32; 2]) -> Option<sculpt::Hit> {
        let work = self.work.as_ref()?;
        work.hit(&self.screen.camera, self.screen.size(), at, &self.hidden)
    }

    fn click(&mut self, at: [f32; 2], more: bool, cx: &mut Context<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        let through = self.shading != Shading::Textured && self.shading != Shading::Solid;
        let of = match self.level {
            Level::Vertex => {
                let (camera, size) = (&self.screen.camera, self.screen.size());
                work.vertex_at(camera, size, at, &self.hidden, through)
            }
            _ => self.hit(at).map(|h| (h.chunk, h.triangle)),
        };
        if of.is_none() && more {
            return;
        }
        self.select(work.click(&self.selected, self.level, of, more), cx);
    }

    /// Paints from where the brush touched last to where the mouse is, evenly however fast it went.
    fn brush_to(&mut self, at: [f32; 2], press: &mut Press, cx: &mut Context<Self>) {
        let place = self.under.or_else(|| self.hit(at).map(|h| h.at));
        let far = place.map_or(self.ahead(), |p| self.screen.far(p));
        let step = (self.brush.radius / 4. / self.screen.pixel(far)).max(2.);
        let from = press.dabbed;
        let [dx, dy] = [at[0] - from[0], at[1] - from[1]];
        let count = (dx.hypot(dy) / step).floor();
        // A small brush that is far behind leaves gaps rather than have the view wait.
        let (count, part) = match count > 32. {
            true => (32., 1. / 32.),
            false => (count, step / dx.hypot(dy).max(1e-6)),
        };
        for i in 1..=count as usize {
            let t = i as f32 * part;
            press.dabbed = [from[0] + dx * t, from[1] + dy * t];
            self.dab(press.dabbed, press);
        }
        self.under = self.hit(at).map(|h| h.at);
        if count > 0. {
            self.show_stroke(press);
        }
        cx.notify();
    }

    /// Shows what a stroke has done to a texture.
    fn show_stroke(&mut self, press: &Press) {
        if let Drag::Texture(stroke) = &press.drag {
            let [w, h] = stroke.size();
            let rgba = stroke.picture(self.paint, self.brush.color);
            let picture = Picture::plain(w, h, &rgba);
            self.painted = Some((stroke.texture.clone(), Arc::new(picture)));
            self.touch();
        }
    }

    /// Why a brush did nothing to what it began on.
    fn unpainted(&self, from: [f32; 2]) -> Option<String> {
        let c = &self.work.as_ref()?.chunks[self.hit(from)?.chunk];
        match self.does {
            Does::Colors if c.colors.is_none() => {
                Some("This part has no colours of its own to paint.".into())
            }
            Does::Weights => {
                let mut parts = c.skin.iter().flat_map(|s| s.vertices.iter().flatten());
                let bone = self.skin_bones().into_iter().find(|b| b.0 == self.bone)?;
                let has = parts.any(|f| f.bone == bone.0);
                (!has).then(|| format!("This part has no place for {} to move it.", bone.1))
            }
            _ => None,
        }
    }

    /// The colour under the mouse, of the texture or the model's own, as the brush would paint it.
    fn color_at(&self, at: [f32; 2], cx: &App) -> Option<[u8; 3]> {
        let hit = self.hit(at)?;
        let c = &self.work.as_ref()?.chunks[hit.chunk];
        let corners = c.triangles[hit.triangle].map(|v| v as usize);
        let mix = |of: [f32; 3]| (0..3).map(|i| of[i] * hit.parts[i]).sum::<f32>();
        if self.does == Does::Colors {
            let colors = c.colors.as_ref()?;
            let lit = self.lit.max(0.01);
            return Some([0, 1, 2].map(|k| {
                let v = mix(corners.map(|v| f32::from(colors[v][k])));
                (v / 128. / lit * 255.).round().clamp(0., 255.) as u8
            }));
        }
        let p = self.package(cx);
        let m = self.model.as_ref()?.find(p)?;
        let space = p.texture_namespace(&m.namespace);
        let (t, _) = p.texture(c.texture.as_ref()?, space).ok()?;
        let [u, v] = [0, 1].map(|k| mix(corners.map(|v| c.uvs[v][k])));
        let on = |v: f32, size: usize| ((v.rem_euclid(1.) * size as f32) as usize).min(size - 1);
        let (w, h) = (t.header.width, t.header.height);
        let i = (on(1. - v, h) * w + on(u, w)) * 4;
        t.rgba.get(i..i + 3)?.try_into().ok()
    }

    /// Paints at one place.
    fn dab(&mut self, at: [f32; 2], press: &mut Press) {
        self.under = self.hit(at).map(|h| h.at);
        let (Some(at), Some(work)) = (self.under, self.work.clone()) else {
            return;
        };
        match &mut press.drag {
            Drag::Colors => {
                let mut now = self.live.take().unwrap_or_else(|| work.chunks.clone());
                sculpt::paint_colors(&mut now, at, &self.brush, self.lit, &self.hidden);
                self.live = Some(now);
                self.touch();
            }
            Drag::Weights => {
                let goal = match self.way {
                    Way::More => 1.,
                    Way::Less => 0.,
                    Way::To => self.weight,
                };
                let (radius, strength) = (self.brush.radius, self.brush.strength);
                let mut now = self.live.take().unwrap_or_else(|| work.chunks.clone());
                weights::dab(
                    &mut now,
                    at,
                    radius,
                    strength,
                    self.bone,
                    goal,
                    &self.hidden,
                );
                self.live = Some(now);
                self.touch();
            }
            Drag::Texture(stroke) => {
                stroke.dab(&work.chunks, at, &self.brush, &self.hidden);
            }
            _ => {}
        }
    }

    /// The texture under the mouse, ready to be painted.
    fn stroke_at(&self, at: [f32; 2], cx: &App) -> Option<Stroke> {
        let hit = self.hit(at)?;
        let name = self.work.as_ref()?.chunks[hit.chunk].texture.clone()?;
        let p = self.package(cx);
        let m = self.model.as_ref()?.find(p)?;
        let (t, _) = p.texture(&name, p.texture_namespace(&m.namespace)).ok()?;
        let size = [t.header.width, t.header.height];
        Some(Stroke::new(name, size, t.rgba))
    }

    fn end_stroke(&mut self, stroke: &Stroke, cx: &mut Context<Self>) {
        let [w, h] = stroke.size();
        let rgba = stroke.picture(self.paint, self.brush.color);
        let made = picture::Picture::new(w, h, rgba);
        self.replace_texture(&stroke.texture, &made, "Paint", cx);
    }

    /// Another picture for a texture, as one step.
    pub fn replace_texture(
        &mut self,
        name: &str,
        picture: &picture::Picture,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let p = self.package(cx);
        let space = self
            .model
            .as_ref()
            .and_then(|m| m.find(p))
            .and_then(|m| p.texture_namespace(&m.namespace));
        let changed = pictures::replace(p, name, space, picture);
        let made = self.map.clone().update(cx, |m, cx| {
            changed.and_then(|c| m.change(format!("{label} {name}"), c, cx))
        });
        self.follow_map(cx);
        if let Err(e) = made {
            self.painted = None;
            self.touch();
            self.redraw(cx);
            notifications::error(cx, e, CHANNEL);
        }
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let Some(work) = &self.work else { return out };
        let line = |from, to, color, width, on_top| Line {
            from,
            to,
            color,
            width,
            on_top,
        };
        let eye = self.screen.camera.eye;
        // A little nearer than the surface they are on.
        let lift = |p: Vec3| -> Vec3 { std::array::from_fn(|k| p[k] + (eye[k] - p[k]) * 0.004) };
        if self.floor {
            let step = if self.grid < 1. { 1. } else { 5. };
            for i in -10..=10 {
                let (at, far) = (i as f32 * step, 10. * step);
                let color = if i == 0 {
                    [0x60; 3]
                } else {
                    [0x3C, 0x42, 0x4C]
                };
                out.push(line([at, 0., -far], [at, 0., far], color, 1., false));
                out.push(line([-far, 0., at], [far, 0., at], color, 1., false));
            }
        }
        let dragging = matches!(
            self.press,
            Some(Press {
                drag: Drag::Handle(..),
                moved: true,
                ..
            })
        );
        // Only these are drawn from it.
        let needed = matches!(self.level, Level::Face | Level::Vertex) || self.normals;
        let live = self.live.as_ref().filter(|_| dragging && needed);
        let live = live.map(|l| Work::new(l.clone()));
        let shown = live.as_ref().unwrap_or(work);
        if self.level == Level::Face {
            for [a, b] in shown.edges(&self.selected) {
                out.push(line(lift(a), lift(b), OUTLINE, 2., true));
            }
        }
        if self.level == Level::Vertex {
            for (p, on) in shown.dots(&self.selected, &self.hidden) {
                let color = if on { OUTLINE } else { [0x7F, 0xB8, 0xE8] };
                let p = lift(p);
                out.push(line(p, p, color, if on { 5. } else { 3. }, on));
            }
        }
        if self.normals {
            for (_, c) in shown
                .chunks
                .iter()
                .enumerate()
                .filter(|(i, _)| !self.hidden.contains(i))
            {
                for (p, n) in c.positions.iter().zip(&c.normals) {
                    let far = self.screen.pixel(self.screen.far(*p)) * 14.;
                    let to = std::array::from_fn(|k| p[k] + n[k] * far);
                    out.push(line(*p, to, [0x5A, 0xD0, 0xC0], 1., false));
                }
            }
        }
        if let (Some(at), Does::Colors | Does::Texture | Does::Weights) = (self.under, self.does) {
            let c = &self.screen.camera;
            let (right, up) = (c.right(), c.up());
            let on = |i: usize| -> Vec3 {
                let (sin, cos) = (i as f32 / 40. * std::f32::consts::TAU).sin_cos();
                let r = self.brush.radius;
                std::array::from_fn(|k| at[k] + (right[k] * cos + up[k] * sin) * r)
            };
            let color = self.brush.color;
            out.extend((0..40).map(|i| line(on(i), on(i + 1), color, 2., true)));
        }
        out
    }

    fn hint(&self) -> String {
        if let Some(Press {
            drag: Drag::Handle(handle, frame, _),
            moved: true,
            by: m,
            ..
        }) = &self.press
        {
            let to = map_editor::matrix::apply(m, frame.at);
            let [x, y, z] = [0, 1, 2].map(|k| to[k] - frame.at[k]);
            return match handle {
                Handle::Turn(_) => {
                    let cos = (m[0] + m[5] + m[10] - 1.) / 2.;
                    let angle = cos.clamp(-1., 1.).acos().to_degrees();
                    format!("Turned by {angle:.1}°")
                }
                Handle::Scale => format!("{:.2} times as large", m[0]),
                Handle::Stretch(i) => format!("{:.2} times as long", m[i * 5]),
                _ => format!("Moved by {x:.2}, {y:.2}, {z:.2}"),
            };
        }
        match self.does {
            Does::Colors => "Drag over the model to paint its colours · Ctrl+click: take a colour · [ and ]: size · Q stops".into(),
            Does::Weights => "Drag over the character to paint how much it follows the bone · [ and ]: size · Q stops".into(),
            Does::Texture => "Drag over the model to paint its texture · Ctrl+click: take a colour · [ and ]: size · Q stops".into(),
            _ => "Click: select · Shift+drag: several · Drag: go round · Middle: slide · 1 to 5: what is selected"
                .into(),
        }
    }
}

impl Viewed for ModelView {
    fn screen(&mut self) -> &mut Screen {
        &mut self.screen
    }

    fn picture(&mut self, full: bool, cx: &mut Context<Self>) -> Option<(Arc<Scene>, View)> {
        if self.old || self.scene.is_none() {
            let map = self.map.read(cx);
            let p = &map.session.package;
            let m = self.model.as_ref()?.find(p)?;
            self.work.as_ref()?;
            let before = self.scene.as_deref().or(map.scene.as_deref());
            let painted = self.painted.as_ref().map(|(n, p)| (n.as_str(), p));
            let made = match self.does {
                Does::Weights => {
                    let now = weights::shown(self.now(), self.bone);
                    Scene::of_chunks(p, m, &now, before, None)
                }
                _ => Scene::of_chunks(p, m, self.now(), before, painted),
            };
            self.scene = Some(Arc::new(made));
            self.old = false;
        }
        let handle = match &self.press {
            Some(Press {
                drag: Drag::Handle(h, ..),
                ..
            }) => Some(*h),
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
            unseen: self.hidden.clone(),
            shading: self.shading,
            light: self.light,
            edges: self.edges,
            selected: self
                .selected
                .chunks
                .iter()
                .map(|c| Target::Instance(*c))
                .collect(),
            outline: OUTLINE,
            lines,
            ..View::default()
        };
        Some((self.scene.clone()?, view))
    }

    fn ahead(&self) -> f32 {
        // Its middle, where the model is.
        let middle = self.scene.as_ref().map(|s| {
            let at: Vec3 = std::array::from_fn(|k| (s.min[k] + s.max[k]) / 2.);
            self.screen.far(at)
        });
        middle.unwrap_or(10.)
    }

    fn speed(&self, _: &App) -> f32 {
        self.ahead() * 0.7
    }

    fn down(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let around = |this: &Self| this.screen.around(at, this.ahead());
        let drag = match e.button {
            MouseButton::Left if e.modifiers.alt => Drag::Glide(Glide::Orbit(around(self))),
            MouseButton::Left => {
                let brush = self.hit(at).is_some();
                if e.modifiers.control && matches!(self.does, Does::Colors | Does::Texture) {
                    if let Some(c) = self.color_at(at, cx) {
                        self.brush.color = c;
                    }
                    return self.redraw(cx);
                }
                let handle = self.gizmo().and_then(|(g, frame)| {
                    let (camera, size) = (&self.screen.camera, self.screen.size());
                    Some((g.hit(camera, size, at[0], at[1])?, frame))
                });
                match (self.does, handle) {
                    (Does::Colors, _) if brush => Drag::Colors,
                    (Does::Weights, _) if brush => Drag::Weights,
                    (Does::Texture, _) if brush => match self.stroke_at(at, cx) {
                        Some(s) => Drag::Texture(s),
                        None => {
                            return notifications::info(cx, "There is no texture there to paint.");
                        }
                    },
                    (_, Some((handle, frame))) => {
                        let Some(work) = &self.work else { return };
                        let own = work.vertices(&self.selected);
                        Drag::Handle(handle, frame, work.follow(&own, self.soft, self.mirror))
                    }
                    _ if e.modifiers.shift => Drag::Box(e.modifiers.control),
                    _ => Drag::Glide(Glide::Orbit(around(self))),
                }
            }
            MouseButton::Right => Drag::Glide(Glide::Look),
            MouseButton::Middle => Drag::Glide(Glide::Pan(self.screen.far(around(self)))),
            _ => return,
        };
        let mut press = Press {
            drag,
            from: at,
            last: at,
            moved: false,
            by: IDENTITY,
            dabbed: at,
        };
        self.dab(at, &mut press);
        self.show_stroke(&press);
        self.press = Some(press);
        self.redraw(cx);
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let Some(mut press) = self.press.take() else {
            let (camera, size) = (&self.screen.camera, self.screen.size());
            let hover = self
                .gizmo()
                .and_then(|(g, _)| g.hit(camera, size, at[0], at[1]));
            let under = match self.does {
                Does::Change(_) => None,
                _ => self.hit(at).map(|h| h.at),
            };
            if hover != self.hover || under != self.under {
                (self.hover, self.under) = (hover, under);
                self.redraw(cx);
            }
            return;
        };
        // Let go outside the window.
        if e.pressed_button.is_none() {
            return self.leave(cx);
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
            Drag::Handle(handle, frame, follow) => {
                if let Some(work) = &self.work {
                    let m = self.by(*handle, frame, press.from, at, e.modifiers.control);
                    self.live = Some(work.moved(follow, &m));
                    press.by = m;
                    self.touch();
                }
            }
            Drag::Box(_) => {}
            Drag::Colors | Drag::Texture(_) | Drag::Weights => self.brush_to(at, &mut press, cx),
        }
        self.press = Some(press);
        self.redraw(cx);
    }

    fn up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(press) = self.press.take() else {
            return;
        };
        match press.drag {
            Drag::Handle(handle, ..) => {
                if let Some(now) = self.live.clone() {
                    let what = match handle {
                        Handle::Turn(_) => "Turn",
                        Handle::Scale | Handle::Stretch(_) => "Scale",
                        _ => "Move",
                    };
                    self.keep(&now, what, cx);
                }
            }
            Drag::Colors => {
                if let Some(now) = self.live.clone() {
                    let same = self
                        .work
                        .as_ref()
                        .is_some_and(|w| w.difference(&now).is_none());
                    if let Some(why) = self.unpainted(press.from).filter(|_| same) {
                        notifications::info(cx, why);
                    }
                    self.keep(&now, "Paint", cx);
                }
            }
            Drag::Weights => {
                let was = self.work.as_ref().zip(self.live.as_ref());
                if let Some(op) = was.and_then(|(w, now)| weights::difference(&w.chunks, now)) {
                    self.edit(op, cx);
                } else if let Some(why) = self.unpainted(press.from) {
                    notifications::info(cx, why);
                }
                self.live = None;
                self.touch();
            }
            Drag::Texture(stroke) => self.end_stroke(&stroke, cx),
            Drag::Box(through) if press.moved => {
                if let Some(work) = &self.work {
                    let mut s = work.in_box(
                        self.level,
                        &self.screen.camera,
                        self.screen.size(),
                        press.from,
                        press.last,
                        &self.hidden,
                        through || self.shading == Shading::Wire || self.shading == Shading::Xray,
                    );
                    s.chunks.extend(&self.selected.chunks);
                    s.vertices.extend(&self.selected.vertices);
                    s.faces.extend(&self.selected.faces);
                    self.selected = s;
                }
            }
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
        if m.platform {
            return;
        }
        if m.control {
            let map = self.map.clone();
            let done = match key {
                "z" if !m.shift => map.update(cx, |m, cx| m.undo(cx)),
                "y" | "z" => map.update(cx, |m, cx| m.redo(cx)),
                "d" => {
                    self.face_edit("duplicateFaces", None, cx);
                    Ok(String::new())
                }
                "a" => {
                    if let Some(work) = &self.work {
                        self.selected = work.all(self.level, &self.hidden);
                    }
                    self.redraw(cx);
                    Ok(String::new())
                }
                "i" => {
                    if let Some(work) = &self.work {
                        self.selected = work.inverted(&self.selected, self.level, &self.hidden);
                    }
                    self.redraw(cx);
                    Ok(String::new())
                }
                _ => return,
            };
            if let Err(e) = done {
                notifications::info(cx, e);
            }
            return cx.stop_propagation();
        }
        match key {
            "h" if m.alt => self.show_all(cx),
            _ if m.alt => return,
            "1" => self.set_level(Level::Object, cx),
            "2" => self.set_level(Level::Visual, cx),
            "3" => self.set_level(Level::Batch, cx),
            "4" => self.set_level(Level::Vertex, cx),
            "5" => self.set_level(Level::Face, cx),
            "q" | "v" => self.set_does(Does::Change(Tool::Select), cx),
            "g" => self.set_does(Does::Change(Tool::Move), cx),
            "r" => self.set_does(Does::Change(Tool::Turn), cx),
            "s" => self.set_does(Does::Change(Tool::Scale), cx),
            "p" => self.set_does(Does::Colors, cx),
            "b" => self.set_does(Does::Weights, cx),
            "t" => self.set_does(Does::Texture, cx),
            "a" => {
                if let Some(work) = &self.work {
                    self.selected = work.all(self.level, &self.hidden);
                }
                self.redraw(cx);
            }
            "[" | "]" if !matches!(self.does, Does::Change(_)) => {
                let by = if key == "[" { 0.8 } else { 1.25 };
                self.brush.radius = (self.brush.radius * by).clamp(0.01, 1000.);
                self.redraw(cx);
            }
            "h" => self.hide_selected(m.shift, cx),
            "i" => self.inset(0.8, cx),
            "f" => self.frame_selected(cx),
            "z" => {
                let all = Shading::ALL.map(|s| s.0);
                let i = all.iter().position(|s| *s == self.shading).unwrap_or(0);
                self.shading = all[(i + 1) % all.len()];
                self.redraw(cx);
            }
            "delete" | "x" => self.face_edit("deleteFaces", None, cx),
            "escape" => {
                if self.press.take().is_some() {
                    self.live = None;
                    self.painted = None;
                    self.touch();
                } else {
                    self.selected = Selection::default();
                }
                self.redraw(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Focusable for ModelView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.screen.focus.clone()
    }
}

impl Render for ModelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = match (&self.problem, &self.model) {
            (Some(p), _) => Some(p.clone()),
            (_, None) => Some("Click a model in the list to work on it.".into()),
            _ => None,
        };
        screen::surface(self, "model-view", "ModelEditor", window, cx)
            .when(!matches!(self.does, Does::Change(_)), |d| {
                gpui_kit::Styled::cursor_crosshair(d)
            })
            .child(screen::hint(self.hint()))
            .children(match &self.press {
                Some(Press {
                    drag: Drag::Box(_),
                    from,
                    last,
                    moved: true,
                    ..
                }) => Some(screen::band(*from, *last)),
                _ => None,
            })
            .children(note.map(screen::note))
    }
}
