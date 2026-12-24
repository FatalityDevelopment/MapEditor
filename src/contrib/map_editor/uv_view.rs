//! The UV editor: where the selected parts of a model are on their texture, moved, turned and scaled there.

use std::{cell::Cell, collections::BTreeSet, rc::Rc, sync::Arc};

use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, RenderImage,
    ScrollEvent, StatefulInteractiveElement, Styled, Window, canvas, div, img,
};
use map_editor::{
    render::Shading,
    scene::Picture,
    sculpt::Of,
    uvs::{self, Sheet, Turn},
    zipper::model::Chunk,
};

use super::{
    fields::tip,
    model_view::{ModelView, Named},
    screen::{self, CLICK},
};
use crate::{
    base::icons,
    workbench::{page, page::separator},
};

/// How a drag changes what is selected.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Move,
    Turn,
    Scale,
}

enum Drag {
    Slide,
    Band,
    Change(Vec<Chunk>),
}

pub struct UvView {
    model: Entity<ModelView>,
    sheet: Sheet,
    pub selected: BTreeSet<Of>,
    way: Way,
    /// The texture that is shown, and which it is.
    picture: Option<(String, Arc<Picture>)>,
    /// What it was read from.
    read: Option<(u64, String)>,
    drag: Option<(Drag, [f32; 2], [f32; 2])>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    image: Option<Arc<RenderImage>>,
    /// The model that the selection is of, with the sizes of its batches.
    of: Option<(Named, Vec<usize>)>,
    /// What the picture is of.
    drawn: Option<Drawn>,
}

type Drawn = (u64, Sheet, Vec<usize>, BTreeSet<Of>);

impl UvView {
    pub fn new(model: Entity<ModelView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            model,
            sheet: Sheet::default(),
            selected: BTreeSet::new(),
            way: Way::Move,
            picture: None,
            read: None,
            drag: None,
            bounds: Rc::default(),
            image: None,
            of: None,
            drawn: None,
        }
    }

    /// The texture of what is selected in the model, or of its first part, and the batches there drawn with it.
    fn shown(&self, cx: &App) -> Option<(String, Vec<usize>)> {
        let m = self.model.read(cx);
        let work = m.work.as_ref()?;
        let on: BTreeSet<usize> = work
            .vertices(&m.selected)
            .into_iter()
            .map(|v| v.0)
            .collect();
        let first = on.first().copied().unwrap_or(0);
        let texture = work.chunks.get(first)?.texture.clone()?;
        let all = 0..work.chunks.len();
        let of = all
            .filter(|c| on.is_empty() || on.contains(c))
            .filter(|c| work.chunks[*c].texture.as_ref() == Some(&texture))
            .collect();
        Some((texture, of))
    }

    /// Drags turn what is selected from now on.
    #[cfg(test)]
    pub fn set_turning(&mut self, cx: &mut Context<Self>) {
        self.way = Way::Turn;
        cx.notify();
    }

    fn read_picture(&mut self, texture: &str, cx: &App) {
        let m = self.model.read(cx);
        let of = (m.map.read(cx).session.revision, texture.to_owned());
        if self.read.as_ref() == Some(&of) {
            return;
        }
        let p = m.package(cx);
        let space = m
            .model
            .as_ref()
            .and_then(|m| m.find(p))
            .and_then(|m| p.texture_namespace(&m.namespace));
        let made = p.texture(texture, space).ok();
        self.picture = made
            .and_then(|(t, _)| Picture::new(t))
            .map(|p| (texture.to_owned(), Arc::new(p)));
        self.read = Some(of);
    }

    fn at(&self, p: gpui_kit::Point<Pixels>) -> [f32; 2] {
        let o = self
            .bounds
            .get()
            .map_or_else(Default::default, |b| b.origin);
        [f32::from(p.x - o.x), f32::from(p.y - o.y)]
    }

    /// The middle of the selected corners.
    fn middle(&self, chunks: &[Chunk]) -> Option<[f32; 2]> {
        let [low, high] = uvs::bounds(chunks, &self.selected)?;
        Some([0, 1].map(|k| (low[k] + high[k]) / 2.))
    }

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keys go to the model, as undo does.
        let focus = self.model.read(cx).screen.focus.clone();
        focus.focus(window, cx);
        // Or the page would take them.
        window.prevent_default();
        let at = self.at(e.position);
        let Some((_, of)) = self.shown(cx) else {
            return;
        };
        let now = self.model.read(cx).now().to_vec();
        let drag = if e.button != MouseButton::Left {
            Drag::Slide
        } else {
            let shown: Vec<_> = of.iter().map(|c| (*c, &now[*c])).collect();
            let more = e.modifiers.shift || e.modifiers.control;
            match self.sheet.pick(&shown, at) {
                Some(p) if more => {
                    if p.is_subset(&self.selected) {
                        self.selected = &self.selected - &p;
                    } else {
                        self.selected.extend(p);
                    }
                    return cx.notify();
                }
                Some(p) => {
                    if !p.is_subset(&self.selected) {
                        self.selected = p;
                    }
                    Drag::Change(now)
                }
                // Inside what is selected it is taken as a whole; turning and scaling take hold anywhere.
                None => {
                    let uv = self.sheet.to_uv(at);
                    let within = uvs::bounds(&now, &self.selected)
                        .is_some_and(|[l, h]| (0..2).all(|k| uv[k] >= l[k] && uv[k] <= h[k]));
                    match !more && (within || self.way != Way::Move) && !self.selected.is_empty() {
                        true => Drag::Change(now),
                        false => {
                            if !more {
                                self.selected.clear();
                            }
                            Drag::Band
                        }
                    }
                }
            }
        };
        self.drag = Some((drag, at, at));
        cx.notify();
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.at(e.position);
        let Some((drag, from, last)) = &mut self.drag else {
            return;
        };
        if e.pressed_button.is_none() {
            // Let go outside the window.
            if let Some((Drag::Change(_), ..)) = self.drag.take() {
                self.model.update(cx, |m, cx| m.leave(cx));
            }
            return cx.notify();
        }
        let before = std::mem::replace(last, at);
        match drag {
            Drag::Slide => {
                for (k, sign) in [(0, -1.), (1, 1.)] {
                    self.sheet.center[k] += sign * (at[k] - before[k]) / self.sheet.zoom;
                }
            }
            Drag::Band => {}
            Drag::Change(start) => {
                let (from, mut now) = (*from, start.clone());
                let Some(middle) = self.middle(&now) else {
                    return;
                };
                let [ax, ay] = self.sheet.to_screen(middle);
                let turn = match self.way {
                    Way::Move => {
                        let (a, b) = (self.sheet.to_uv(from), self.sheet.to_uv(at));
                        Turn::Move([b[0] - a[0], b[1] - a[1]])
                    }
                    Way::Turn => {
                        let angle = |p: [f32; 2]| (ay - p[1]).atan2(p[0] - ax).to_degrees();
                        let by = angle(at) - angle(from);
                        let step = if e.modifiers.control { 15. } else { 0.1 };
                        Turn::Rotate((by / step).round() * step, middle)
                    }
                    Way::Scale => {
                        let far = |p: [f32; 2]| (p[0] - ax).hypot(p[1] - ay).max(4.);
                        Turn::Scale([far(at) / far(from); 2], middle)
                    }
                };
                uvs::change(&mut now, &self.selected, turn);
                self.model.update(cx, |m, cx| m.try_on(now, cx));
            }
        }
        cx.notify();
    }

    fn up(&mut self, _: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some((drag, from, last)) = self.drag.take() else {
            return;
        };
        let far = (last[0] - from[0]).hypot(last[1] - from[1]);
        match drag {
            Drag::Band if far > CLICK => {
                if let Some((_, of)) = self.shown(cx) {
                    let now = self.model.read(cx).now();
                    let shown: Vec<_> = of.iter().map(|c| (*c, &now[*c])).collect();
                    self.selected.extend(self.sheet.in_box(&shown, from, last));
                }
            }
            Drag::Change(_) => self.model.update(cx, |m, cx| {
                let now = m.now().to_vec();
                m.keep(&now, "Move the texture on", cx);
            }),
            _ => {}
        }
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        let at = self.at(e.position);
        self.sheet.zoom_at(at, 1.15f32.powf(screen::lines_of(e)));
        cx.stop_propagation();
        cx.notify();
    }

    /// Changes what is selected here, or all that is shown.
    pub fn turn(&mut self, by: impl Fn([f32; 2], [usize; 2]) -> Turn, cx: &mut Context<Self>) {
        let mut now = self.model.read(cx).now().to_vec();
        let all = self.or_all(&now, cx);
        let Some([low, high]) = uvs::bounds(&now, &all) else {
            return;
        };
        let size = self
            .picture
            .as_ref()
            .map_or([64; 2], |(_, p)| [p.levels[0].width, p.levels[0].height]);
        let middle = [0, 1].map(|k| (low[k] + high[k]) / 2.);
        uvs::change(&mut now, &all, by(middle, size));
        self.model
            .update(cx, |m, cx| m.keep(&now, "Move the texture on", cx));
    }

    fn or_all(&self, now: &[Chunk], cx: &App) -> BTreeSet<Of> {
        if !self.selected.is_empty() {
            return self.selected.clone();
        }
        let of = self.shown(cx).map(|s| s.1).unwrap_or_default();
        of.into_iter()
            .flat_map(|c| (0..now[c].uvs.len()).map(move |v| (c, v)))
            .collect()
    }

    fn frame(&mut self, cx: &mut Context<Self>) {
        let now = self.model.read(cx).now().to_vec();
        if let Some([low, high]) = uvs::bounds(&now, &self.or_all(&now, cx)) {
            self.sheet.frame(low, high);
        }
        cx.notify();
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.bounds.get() else { return };
        let size = [b.size.width, b.size.height].map(|v| (f32::from(v) as usize).clamp(1, 4096));
        if self.sheet.size == [1; 2] {
            self.sheet.size = size;
            self.sheet.frame([0.; 2], [1.; 2]);
        }
        self.sheet.size = size;
        let m = self.model.read(cx);
        let sizes = m.work.iter().flat_map(|w| &w.chunks);
        let sizes = sizes.map(|c| c.uvs.len()).collect();
        let of = m.model.clone().map(|m| (m, sizes));
        if self.of != of {
            // The numbers mean other corners now.
            self.of = of;
            self.selected.clear();
            self.drag = None;
        }
        let shown = self.shown(cx);
        if let Some((texture, _)) = &shown {
            self.read_picture(texture, cx);
        }
        let now = self.model.read(cx).now();
        let of = shown.map(|s| s.1).unwrap_or_default();
        let chunks: Vec<_> = of.iter().filter_map(|c| Some((*c, now.get(*c)?))).collect();
        self.selected
            .retain(|(c, v)| chunks.iter().any(|(i, k)| i == c && *v < k.uvs.len()));
        let of = (
            self.model.read(cx).version,
            self.sheet,
            of.clone(),
            self.selected.clone(),
        );
        if self.drawn.as_ref() == Some(&of) {
            return;
        }
        let picture = self.picture.as_ref().map(|p| &*p.1);
        let drawn = self
            .sheet
            .draw(picture, &chunks, &self.selected, Shading::Textured);
        self.drawn = Some(of);
        if let Some(old) = std::mem::replace(&mut self.image, screen::image_of(size, drawn)) {
            cx.drop_image(old, Some(window));
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = page::toolbar();
        for (way, name, about) in [
            (Way::Move, "Move", "Drag the selected corners"),
            (Way::Turn, "Rotate", "Drag round their middle. Ctrl: steps"),
            (Way::Scale, "Scale", "Drag away from their middle"),
        ] {
            let glyph = match way {
                Way::Move => icons::GRIPPER,
                Way::Turn => icons::REFRESH,
                Way::Scale => icons::SCREEN_FULL,
            };
            let on = self.way == way;
            let button = page::tool(format!("uv-{name}"), glyph, Some(name.into()), true, on);
            bar = bar.child(
                tip(button, about).on_click(cx.listener(move |this, _, _, cx| {
                    this.way = way;
                    cx.notify();
                })),
            );
        }
        type By = fn([f32; 2], [usize; 2]) -> Turn;
        let turns: [(&str, &str, By); 4] = [
            ("Flip U", "Left to right", |m, _| Turn::Scale([-1., 1.], m)),
            ("Flip V", "Upside down", |m, _| Turn::Scale([1., -1.], m)),
            ("90°", "Turn a quarter", |m, _| Turn::Rotate(90., m)),
            ("Snap", "To the texture's pixels", |_, s| Turn::Snap(s)),
        ];
        bar = bar.child(separator());
        for (name, about, by) in turns {
            let button = page::tool(
                format!("uv-{name}"),
                icons::WAND,
                Some(name.into()),
                true,
                false,
            );
            bar = bar.child(
                tip(button, about).on_click(cx.listener(move |this, _, _, cx| this.turn(by, cx))),
            );
        }
        let frame = page::tool("uv-frame", icons::SEARCH, None, true, false);
        let texture = self.shown(cx).map(|s| s.0).unwrap_or_default();
        bar.child(separator())
            .child(
                tip(frame, "Show all of it").on_click(cx.listener(|this, _, _, cx| this.frame(cx))),
            )
            .child(page::muted(texture))
            .into_any_element()
    }
}

impl Render for UvView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draw(window, cx);
        let (bounds, weak) = (self.bounds.clone(), cx.entity().downgrade());
        let mut sheet = div()
            .id("uv-sheet")
            .debug_selector(|| "uv-sheet".into())
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .on_any_mouse_down(cx.listener(|this, e, window, cx| this.down(e, window, cx)))
            .on_mouse_move(cx.listener(|this, e, _, cx| this.moved(e, cx)))
            .on_scroll(cx.listener(|this, e, _, cx| this.wheel(e, cx)));
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            sheet = sheet
                .on_mouse_up(button, cx.listener(|this, e, _, cx| this.up(e, cx)))
                .on_mouse_up_out(button, cx.listener(|this, e, _, cx| this.up(e, cx)));
        }
        let band = match &self.drag {
            Some((Drag::Band, from, last)) => Some(screen::band(*from, *last)),
            _ => None,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            .child(
                sheet
                    .child(
                        canvas(
                            move |b, _, cx| {
                                if bounds.replace(Some(b)) != Some(b) {
                                    cx.defer(move |cx| {
                                        let _ = weak.update(cx, |_, cx| cx.notify());
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(
                        self.image
                            .clone()
                            .map(|i| img(i).absolute().top_0().left_0().size_full()),
                    )
                    .children(band)
                    .child(screen::hint(
                        "Click or drag round corners: select · Right drag: slide · Wheel: nearer"
                            .into(),
                    )),
            )
    }
}
