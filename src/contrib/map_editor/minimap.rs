//! The radar over the 3D view: the map from above, turning with the camera. The wheel goes nearer and farther, a
//! click goes there.

use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui_kit::{
    Bounds, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Render, RenderImage, ScrollDelta, ScrollEvent, Styled, StyledImage,
    Subscription, WeakEntity, Window, canvas, div, img, px,
};
use map_editor::{
    radar::{self, RANGES},
    render::Camera,
};

use super::{maps::Map, viewport::Viewport};
use crate::base::storage;

const KEY: &str = "mapEditor.minimap";
const SIDE: f32 = 190.;

pub struct Minimap {
    of: Option<(WeakEntity<Map>, WeakEntity<Viewport>)>,
    pub on: bool,
    /// Its place in the ranges.
    range: Option<usize>,
    image: Option<Arc<RenderImage>>,
    /// What the picture is of.
    drawn: Option<(Camera, usize, usize)>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    watching: Vec<Subscription>,
}

impl Default for Minimap {
    fn default() -> Self {
        Self {
            of: None,
            on: storage::get_bool(KEY, true),
            range: None,
            image: None,
            drawn: None,
            bounds: Rc::default(),
            watching: Vec::new(),
        }
    }
}

impl Minimap {
    pub fn watch(&mut self, map: &Entity<Map>, view: &Entity<Viewport>, cx: &mut Context<Self>) {
        self.of = Some((map.downgrade(), view.downgrade()));
        self.watching = vec![
            cx.observe(map, |_, _, cx| cx.notify()),
            cx.observe(view, |_, _, cx| cx.notify()),
        ];
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.on = !self.on;
        storage::set(KEY, self.on);
        cx.notify();
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<()> {
        let (map, view) = self.of.as_ref()?;
        let camera = view.upgrade()?.read(cx).screen.camera;
        let notes = map.upgrade()?.read(cx).notes.clone()?;
        let nearest = || RANGES.iter().position(|r| *r >= notes.plan.reach());
        let i = *self
            .range
            .get_or_insert_with(|| nearest().unwrap_or(RANGES.len() - 1).min(3));
        let of = (camera, i, Arc::as_ptr(&notes) as usize);
        if self.drawn == Some(of) {
            return Some(());
        }
        let side = (SIDE * window.scale_factor()) as usize;
        let range = RANGES[i];
        let bgra = radar::draw(&notes.plan, &notes.blips, &camera, range, side);
        let picture = image::RgbaImage::from_raw(side as u32, side as u32, bgra)?;
        let frames = smallvec::smallvec![image::Frame::new(picture)];
        if let Some(old) = self.image.replace(Arc::new(RenderImage::new(frames))) {
            cx.drop_image(old, Some(window));
        }
        self.drawn = Some(of);
        Some(())
    }

    fn click(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let (Some(b), Some((_, view))) = (self.bounds.get(), &self.of) else {
            return;
        };
        let Some(view) = view.upgrade() else { return };
        let middle = b.center();
        let at = [e.position.x - middle.x, e.position.y - middle.y].map(f32::from);
        view.update(cx, |v, cx| {
            let center = [v.screen.camera.eye[0], v.screen.camera.eye[2]];
            let scale = SIDE / 2. / RANGES[self.range.unwrap_or(0)];
            let [x, z] = radar::to_world(at, center, v.screen.camera.yaw, scale);
            v.go_to(x, z, cx);
        });
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let up = match e.delta {
            ScrollDelta::Lines(d) => d.y > 0.,
            ScrollDelta::Pixels(d) => d.y > px(0.),
        };
        let i = self.range.unwrap_or(0);
        self.range = Some(match up {
            true => i.saturating_sub(1),
            false => (i + 1).min(RANGES.len() - 1),
        });
        cx.notify();
    }
}

impl Render for Minimap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.on || self.draw(window, cx).is_none() {
            return div().into_any_element();
        }
        let bounds = self.bounds.clone();
        div()
            .id("map-minimap")
            .absolute()
            .right(px(10.))
            .bottom(px(10.))
            .size(px(SIDE))
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(
                self.image
                    .clone()
                    .map(|i| img(i).size_full().object_fit(gpui_kit::ObjectFit::Fill)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e, _, cx| this.click(e, cx)),
            )
            .on_scroll(cx.listener(|this, e, _, cx| this.wheel(e, cx)))
            .into_any_element()
    }
}
