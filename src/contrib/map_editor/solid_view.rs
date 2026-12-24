//! A scene to look at in 3D and nothing more: the mouse and the keys move the camera.

use std::sync::Arc;

use gpui_kit::{
    App, Context, FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Render, Window,
};
use map_editor::{
    render::{Light, Shading, View},
    scene::{self, Scene},
};

use super::screen::{self, Glide, Screen, Viewed};

pub struct SolidView {
    screen: Screen,
    scene: Arc<Scene>,
    /// The way the mouse moves the camera, and where it was.
    press: Option<(Glide, [f32; 2])>,
}

impl SolidView {
    pub fn new(scene: Scene, yaw: f32, cx: &mut Context<Self>) -> Self {
        screen::watch(cx);
        let mut screen = Screen::new(cx);
        (screen.camera.yaw, screen.camera.pitch) = (yaw, -12.);
        screen.camera.frame(scene.min, scene.max);
        Self {
            screen,
            scene: Arc::new(scene),
            press: None,
        }
    }

    /// Shows another scene from where the camera is.
    pub fn set_scene(&mut self, scene: Scene, cx: &mut Context<Self>) {
        self.scene = Arc::new(scene);
        self.redraw(cx);
    }
}

impl Focusable for SolidView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.screen.focus.clone()
    }
}

impl Viewed for SolidView {
    fn screen(&mut self) -> &mut Screen {
        &mut self.screen
    }

    fn picture(&mut self, full: bool, _: &mut Context<Self>) -> Option<(Arc<Scene>, View)> {
        let view = View {
            camera: self.screen.camera,
            size: self.screen.picture_size(full),
            background: self.screen.background(full),
            shading: Shading::Textured,
            light: Light::Baked,
            ..View::default()
        };
        Some((self.scene.clone(), view))
    }

    fn ahead(&self) -> f32 {
        let middle = std::array::from_fn(|k| (self.scene.min[k] + self.scene.max[k]) / 2.);
        self.screen.far(middle)
    }

    fn speed(&self, _: &App) -> f32 {
        scene::length(scene::sub(self.scene.max, self.scene.min)).max(0.5)
    }

    fn down(&mut self, e: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let around = self.screen.around(at, self.ahead());
        let glide = match e.button {
            MouseButton::Left => Glide::Orbit(around),
            MouseButton::Right => Glide::Look,
            MouseButton::Middle => Glide::Pan(self.screen.far(around)),
            _ => return,
        };
        self.press = Some((glide, at));
    }

    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = self.screen.at(e.position);
        let Some((glide, last)) = self.press.take() else {
            return;
        };
        // Let go outside the window.
        if e.pressed_button.is_none() {
            return;
        }
        self.screen.glide(glide, at[0] - last[0], at[1] - last[1]);
        self.press = Some((glide, at));
        self.redraw(cx);
    }

    fn up(&mut self, _: &MouseUpEvent, _: &mut Context<Self>) {
        self.press = None;
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        self.screen.fast = m.shift;
        if e.keystroke.key == "f" {
            let size = self.screen.size();
            let (low, high) = (self.scene.min, self.scene.max);
            self.screen.camera.frame_in(low, high, size);
            self.redraw(cx);
        } else if !screen::hold(self, &e.keystroke.key, cx) {
            return;
        }
        cx.stop_propagation();
    }
}

impl Render for SolidView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = "Drag to turn, right-drag to look, middle-drag to move, wheel to go nearer, F to see it whole";
        screen::surface(self, "solid-view", "SolidView", window, cx)
            .child(screen::hint(text.into()))
    }
}
