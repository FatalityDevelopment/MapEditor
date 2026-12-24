//! The radar over the 3D view: the map from above, turning with the camera or with north up. The wheel goes nearer
//! and farther, a click goes to a place or to what is marked there, and a drag takes the camera along.

use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui_kit::{
    App, Bounds, Context, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription,
    WeakEntity, Window, canvas, component::tooltip::Tooltip, div, prelude::FluentBuilder, px, rgba,
};
use map_editor::{
    arrange,
    radar::{self, Dial, Plan, Shown},
    render::Camera,
};

use super::{
    maps::{Map, Notes},
    screen,
    viewport::Viewport,
};
use crate::{base::storage, theme};

const KEY: &str = "mapEditor.minimap";
const NORTH_KEY: &str = "mapEditor.minimapNorthUp";
const SIDE: f32 = 200.;
const RADIUS: f32 = SIDE / 2.;
/// How far from a blip the mouse still takes it.
const REACH: f32 = 7.;
/// How many names are shown at once.
const NAMES: usize = 6;

/// What the picture is of.
struct Drawn {
    camera: Camera,
    dial: Dial,
    plan: Arc<Plan>,
    notes: Arc<Notes>,
    selected: Vec<[f32; 2]>,
    hover: Option<usize>,
    sight: f32,
    side: usize,
}

impl PartialEq for Drawn {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.plan, &o.plan)
            && Arc::ptr_eq(&self.notes, &o.notes)
            && (self.camera, self.dial, self.hover) == (o.camera, o.dial, o.hover)
            && (self.sight, self.side) == (o.sight, o.side)
            && self.selected == o.selected
    }
}

pub struct Minimap {
    of: Option<(WeakEntity<Map>, WeakEntity<Viewport>)>,
    pub on: bool,
    pub north_up: bool,
    /// How far it reaches, once that was chosen; all of the map until then.
    range: Option<f32>,
    /// It stays as it is while the camera is dragged over it.
    held: Option<Dial>,
    /// Where the mouse is on it, from its middle.
    mouse: Option<[f32; 2]>,
    image: Option<Arc<RenderImage>>,
    drawn: Option<Drawn>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    watching: Vec<Subscription>,
}

impl Minimap {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            of: None,
            on: storage::get_bool(KEY, true),
            north_up: storage::get_bool(NORTH_KEY, false),
            range: None,
            held: None,
            mouse: None,
            image: None,
            drawn: None,
            bounds: Rc::default(),
            watching: Vec::new(),
        }
    }

    pub fn watch(&mut self, map: &Entity<Map>, view: &Entity<Viewport>, cx: &mut Context<Self>) {
        self.of = Some((map.downgrade(), view.downgrade()));
        self.watching = vec![
            cx.observe(map, |this, map, cx| {
                // Another map of the package is looked at whole again.
                if map.read(cx).plan.is_none() {
                    (this.range, this.held) = (None, None);
                }
                cx.notify()
            }),
            cx.observe(view, |_, _, cx| cx.notify()),
        ];
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.on = !self.on;
        (self.held, self.mouse) = (None, None);
        storage::set(KEY, self.on);
        cx.notify();
    }

    pub fn turn_north_up(&mut self, cx: &mut Context<Self>) {
        self.north_up = !self.north_up;
        storage::set(NORTH_KEY, self.north_up);
        cx.notify();
    }

    fn view(&self) -> Option<Entity<Viewport>> {
        self.of.as_ref()?.1.upgrade()
    }

    fn shown(&self, cx: &App) -> Option<(Arc<Plan>, Arc<Notes>)> {
        let map = self.of.as_ref()?.0.upgrade()?;
        let map = map.read(cx);
        Some((map.plan.clone()?, map.notes.clone()?))
    }

    /// What it shows now.
    pub fn dial(&self, cx: &App) -> Option<Dial> {
        if self.held.is_some() {
            return self.held;
        }
        let (plan, _) = self.shown(cx)?;
        let camera = self.view()?.read(cx).screen.camera;
        let range = self.range.unwrap_or_else(|| Dial::whole(&plan));
        Some(Dial::new(&plan, &camera, range, self.north_up))
    }

    /// The blips under the mouse, the nearest first.
    fn under(&self, dial: &Dial, notes: &Notes) -> Vec<usize> {
        self.mouse
            .map_or(Vec::new(), |at| dial.near(&notes.blips, at, RADIUS, REACH))
    }

    fn draw(&mut self, dial: Dial, window: &mut Window, cx: &mut Context<Self>) -> Option<()> {
        let (plan, notes) = self.shown(cx)?;
        let view = self.view()?;
        let v = view.read(cx);
        let camera = v.screen.camera;
        let [w, h] = v.screen.size().map(|v| v as f32);
        let sight = (camera.fov.to_radians() / 2.).tan() * w / h;
        let now = Drawn {
            camera,
            dial,
            selected: v.selected_places(cx),
            hover: self.under(&dial, &notes).first().copied(),
            sight: sight.atan().to_degrees(),
            side: (SIDE * window.scale_factor()) as usize,
            plan,
            notes,
        };
        if self.drawn.as_ref() == Some(&now) {
            return Some(());
        }
        let shown = Shown {
            blips: &now.notes.blips,
            hover: now.hover,
            selected: &now.selected,
            camera: &camera,
            sight: now.sight,
        };
        let bgra = radar::draw(&now.plan, &dial, &shown, now.side);
        let image = screen::image_of([now.side; 2], bgra)?;
        if let Some(old) = self.image.replace(image) {
            cx.drop_image(old, Some(window));
        }
        self.drawn = Some(now);
        Some(())
    }

    /// Where the mouse is from the middle, when that is on the round of it.
    fn on_it(&self, p: Point<Pixels>) -> Option<[f32; 2]> {
        let middle = self.bounds.get()?.center();
        let at = [p.x - middle.x, p.y - middle.y].map(f32::from);
        (at[0].hypot(at[1]) <= RADIUS).then_some(at)
    }

    fn go(&self, dial: &Dial, at: [f32; 2], cx: &mut Context<Self>) {
        let [x, z] = dial.to_world(at, RADIUS);
        if let Some(view) = self.view() {
            view.update(cx, |v, cx| v.go_to(x, z, cx));
        }
    }

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(view) = self.view() else { return };
        // The keys go on working on the map.
        let focus = view.read(cx).screen.focus.clone();
        focus.focus(window, cx);
        self.mouse = self.on_it(e.position);
        let (Some(at), Some(dial), Some((_, notes))) = (self.mouse, self.dial(cx), self.shown(cx))
        else {
            return;
        };
        match self.under(&dial, &notes).first() {
            Some(i) => {
                let blip = notes.blips[*i].clone();
                view.update(cx, |v, cx| v.go_to_blip(&blip, cx));
            }
            None => {
                self.held = Some(dial);
                self.go(&dial, at, cx);
            }
        }
        cx.notify();
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if e.pressed_button != Some(MouseButton::Left) {
            self.held = None;
        }
        let at = self.on_it(e.position);
        if at != self.mouse {
            self.mouse = at;
            if let (Some(dial), Some(at)) = (self.held, at) {
                self.go(&dial, at, cx);
            }
            cx.notify();
        }
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            cx.notify();
        }
    }

    /// Reaches so many times as far.
    pub fn zoom(&mut self, by: f32, cx: &mut Context<Self>) {
        let (Some((plan, _)), None) = (self.shown(cx), self.held) else {
            return;
        };
        let now = self.range.unwrap_or_else(|| Dial::whole(&plan));
        self.range = Some(Dial::fit(&plan, now * by));
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.zoom(0.85f32.powf(screen::lines_of(e)), cx);
    }

    /// What is under the mouse, or how far the radar reaches.
    fn about(&self, dial: &Dial, cx: &App) -> Vec<SharedString> {
        let Some((_, notes)) = self.shown(cx).filter(|_| self.mouse.is_some()) else {
            return Vec::new();
        };
        let under = self.under(dial, &notes);
        if under.is_empty() || self.held.is_some() {
            let (_, metres) = arrange::distance([0.; 3], [dial.range * 2., 0., 0.]);
            return vec![format!("{metres:.0} m across").into()];
        }
        let name = |i: &usize| SharedString::from(notes.blips[*i].label.clone());
        let mut out: Vec<_> = under.iter().take(NAMES).map(name).collect();
        if under.len() > NAMES {
            out.push(format!("and {} more", under.len() - NAMES).into());
        }
        out
    }
}

/// A small round button at a corner.
fn button(id: &'static str, text: &'static str, tip: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_size(px(12.))
        .bg(rgba(0x101814d0))
        .border_1()
        .border_color(if on {
            theme::focus_border()
        } else {
            rgba(0x5a8264ff)
        })
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0x2a3a30ff)))
        .child(text)
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

impl Render for Minimap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dial = self.dial(cx).filter(|_| self.on);
        let Some(dial) = dial.filter(|d| self.draw(*d, window, cx).is_some()) else {
            return div().into_any_element();
        };
        let bounds = self.bounds.clone();
        // A drag that began on the map goes on under it.
        let busy = self.view().is_some_and(|v| v.read(cx).is_pressed());
        let about = if busy {
            Vec::new()
        } else {
            self.about(&dial, cx)
        };
        let [x, y] = dial.north(RADIUS - 9.);
        let north = div()
            .absolute()
            .left(px(RADIUS + x - 7.))
            .top(px(RADIUS + y - 7.))
            .size(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.))
            .text_color(rgba(0xffffffff))
            .bg(rgba(0x101814b0))
            .rounded_full()
            .child("N");
        div()
            .id("map-minimap")
            .debug_selector(|| "map-minimap".into())
            .absolute()
            .right(px(10.))
            .bottom(px(10.))
            .size(px(SIDE))
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(self.image.clone().map(|i| {
                gpui_kit::img(i)
                    .size_full()
                    .object_fit(gpui_kit::ObjectFit::Fill)
            }))
            .child(north)
            .when(!busy, |d| {
                d.occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e, window, cx| this.down(e, window, cx)),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.let_go(cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.let_go(cx)),
                    )
                    .on_mouse_move(cx.listener(|this, e, _, cx| this.moved(e, cx)))
                    .on_hover(cx.listener(|this, on: &bool, _, cx| {
                        if !on && this.mouse.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .on_scroll(cx.listener(|this, e, _, cx| this.wheel(e, cx)))
                    .child(
                        button(
                            "map-minimap-north",
                            "N",
                            "Keep north up, or turn with the view",
                            self.north_up,
                        )
                        .top_0()
                        .right_0()
                        .on_click(cx.listener(|this, _, _, cx| this.turn_north_up(cx))),
                    )
                    .child(
                        button("map-minimap-far", "−", "Show more of the map", false)
                            .bottom_0()
                            .left_0()
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(1.4, cx))),
                    )
                    .child(
                        button("map-minimap-near", "+", "Show less, nearer", false)
                            .bottom_0()
                            .right_0()
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(1. / 1.4, cx))),
                    )
            })
            .when(!about.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom(px(SIDE + 4.))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(3.))
                        .text_size(px(11.))
                        .whitespace_nowrap()
                        .bg(rgba(0x000000c0))
                        .children(about.into_iter().map(|t| div().child(t))),
                )
            })
            .into_any_element()
    }
}
