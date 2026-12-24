//! A 3D view: a scene drawn off the UI thread, at half its size while something moves and in full once it rests, with
//! a camera that the mouse and the keys move. What the mouse does besides is its owner's.

use std::{
    cell::Cell,
    collections::HashSet,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Bounds, Context, Div, FocusHandle, Focusable, InteractiveElement, KeyDownEvent,
    KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement, Pixels, Point, RenderImage, ScrollDelta, ScrollEvent, Stateful, Styled,
    StyledImage, Window, canvas, div, img, px,
};
use map_editor::{
    matrix::Vec3,
    render::{self, Background, Camera, Frame, PAPER, View},
    scene::{self, Scene},
};

use crate::{platform::configuration, workbench::page};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

/// The dark background.
pub const BACKGROUND: [u8; 3] = [0x21; 3];
/// The setting for what is behind every 3D view: `dark` or `blueprint`.
const BACKDROP: &str = "mapEditor.background";
pub const OUTLINE: [u8; 3] = [0xFF, 0xB0, 0x30];
/// After this long without a change it is drawn in full.
const REST: Duration = Duration::from_millis(140);
const TICK: Duration = Duration::from_millis(16);
/// A press that moves less than this is a click.
pub const CLICK: f32 = 4.;

/// A picture for the window from its pixels, as blue, green, red and alpha.
pub fn image_of([w, h]: [usize; 2], bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    image::RgbaImage::from_raw(w as u32, h as u32, bgra)
        .map(|i| Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(i)])))
}

pub fn is_blueprint(cx: &App) -> bool {
    configuration::get_string(cx, BACKDROP) == "blueprint"
}

pub fn set_blueprint(on: bool, cx: &mut App) {
    let to = if on { "blueprint" } else { "dark" };
    configuration::update(cx, BACKDROP, to.into());
}

/// The two backgrounds, for a View menu.
pub fn background_items(menu: PopupMenu, cx: &App) -> PopupMenu {
    let now = is_blueprint(cx);
    [("Dark Background", false), ("Blueprint Background", true)]
        .into_iter()
        .fold(menu.separator(), |menu, (name, on)| {
            menu.item(
                PopupMenuItem::new(name)
                    .checked(now == on)
                    .on_click(move |_, _, cx| set_blueprint(on, cx)),
            )
        })
}

pub struct Screen {
    pub camera: Camera,
    blueprint: bool,
    pub focus: FocusHandle,
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The window's pixels to a point.
    pub scale: f32,
    pub frame: Option<Frame>,
    image: Option<Arc<RenderImage>>,
    drawing: bool,
    stale: bool,
    changed: Instant,
    /// The last picture was a full one.
    full: bool,
    keys: HashSet<String>,
    pub fast: bool,
    flying: bool,
}

/// What a drag does to the camera.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Glide {
    Orbit(Vec3),
    Look,
    Pan(f32),
}

impl Screen {
    pub fn new(cx: &mut App) -> Self {
        Self {
            camera: Camera::framing([-50.; 3], [50.; 3]),
            blueprint: is_blueprint(cx),
            focus: cx.focus_handle(),
            bounds: Rc::default(),
            scale: 1.,
            frame: None,
            image: None,
            drawing: false,
            stale: true,
            changed: Instant::now(),
            full: false,
            keys: HashSet::new(),
            fast: false,
            flying: false,
        }
    }

    /// The view's size in points: what the mouse and the handles are measured in.
    pub fn size(&self) -> [usize; 2] {
        self.bounds.get().map_or([1, 1], |b| {
            [b.size.width, b.size.height].map(|v| f32::from(v).max(1.) as usize)
        })
    }

    pub fn at(&self, p: Point<Pixels>) -> [f32; 2] {
        let o = self
            .bounds
            .get()
            .map_or_else(Default::default, |b| b.origin);
        [f32::from(p.x - o.x), f32::from(p.y - o.y)]
    }

    /// The size of the picture to draw.
    pub fn picture_size(&self, full: bool) -> [usize; 2] {
        let part = if full { 1. } else { 0.5 };
        self.size()
            .map(|v| ((v as f32 * self.scale * part) as usize).clamp(1, 4096))
    }

    /// How wide a line of 1 is in it.
    pub fn line_scale(&self, full: bool) -> f32 {
        self.scale * if full { 1. } else { 0.5 }
    }

    pub fn background(&self, full: bool) -> Background {
        match self.blueprint {
            true => Background::Blueprint(self.line_scale(full)),
            false => BACKGROUND.into(),
        }
    }

    /// A place in the view as one in the last picture.
    pub fn in_frame(&self, [x, y]: [f32; 2]) -> Option<(&Frame, [f32; 2])> {
        let frame = self.frame.as_ref()?;
        let [w, h] = self.size();
        let [fw, fh] = frame.size;
        Some((frame, [x * fw as f32 / w as f32, y * fh as f32 / h as f32]))
    }

    /// The camera of the picture that is seen, which is a moment behind: what is laid over the picture goes with it.
    pub fn seen(&self) -> Camera {
        self.frame.as_ref().map_or(self.camera, |f| f.camera())
    }

    /// Whether something in the picture stands before a place.
    pub fn hides(&self, p: Vec3) -> bool {
        self.frame.as_ref().is_some_and(|f| f.hides(p))
    }

    /// What the camera goes round: what is under the mouse, else a place `ahead`.
    pub fn around(&self, at: [f32; 2], ahead: f32) -> Vec3 {
        self.in_frame(at)
            .and_then(|(f, [x, y])| f.place_at(x, y))
            .unwrap_or_else(|| {
                let f = self.camera.forward();
                std::array::from_fn(|k| self.camera.eye[k] + f[k] * ahead)
            })
    }

    pub fn far(&self, p: Vec3) -> f32 {
        scene::length(scene::sub(p, self.camera.eye)).max(0.1)
    }

    /// How large a pixel is so far away.
    pub fn pixel(&self, far: f32) -> f32 {
        2. * far * (self.camera.fov.to_radians() / 2.).tan() / self.size()[1] as f32
    }

    pub fn glide(&mut self, how: Glide, dx: f32, dy: f32) {
        match how {
            Glide::Orbit(around) => self.camera.orbit(around, -dx * 0.3, -dy * 0.3),
            Glide::Look => self.camera.turn(-dx * 0.2, -dy * 0.2),
            Glide::Pan(far) => {
                let pixel = self.pixel(far);
                let up = self.camera.up();
                self.camera.go(-dx * pixel, 0., 0.);
                for (eye, up) in self.camera.eye.iter_mut().zip(up) {
                    *eye += up * dy * pixel;
                }
            }
        }
    }
}

pub fn lines_of(e: &ScrollEvent) -> f32 {
    match e.delta {
        ScrollDelta::Lines(d) => d.y,
        ScrollDelta::Pixels(d) => f32::from(d.y) / 40.,
    }
}

/// Something with a 3D view.
pub trait Viewed: Focusable + Sized + 'static {
    fn screen(&mut self) -> &mut Screen;

    /// What to draw now; nothing when it is not there yet. `full` is false for a quick picture.
    fn picture(&mut self, full: bool, cx: &mut Context<Self>) -> Option<(Arc<Scene>, View)>;

    /// Whether it is drawn small while something moves. What plays by itself never rests.
    fn is_heavy(&self) -> bool {
        true
    }

    /// How far ahead the camera turns about when it looks at nothing.
    fn ahead(&self) -> f32;

    /// Units a second for the keys.
    fn speed(&self, cx: &App) -> f32;

    fn down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>);
    fn moved(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>);
    fn up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>);
    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>);

    /// The keys move the camera by so much right, up and forward.
    fn go(&mut self, right: f32, up: f32, forward: f32, _: &mut Context<Self>) {
        self.screen().camera.go(right, up, forward);
    }

    /// Something it shows changed.
    fn redraw(&mut self, cx: &mut Context<Self>) {
        let s = self.screen();
        s.stale = true;
        s.changed = Instant::now();
        draw(self, cx);
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        let ahead = self.ahead();
        let s = self.screen();
        let to = s.around(s.at(e.position), ahead);
        // Nearer to what is under the mouse, never through it.
        let part = 1. - 0.88f32.powf(lines_of(e));
        for (eye, to) in s.camera.eye.iter_mut().zip(to) {
            *eye += (to - *eye) * part;
        }
        cx.stop_propagation();
        self.redraw(cx);
    }
}

/// Whether a key moves the camera; it does until it is let go.
pub fn hold<T: Viewed>(this: &mut T, key: &str, cx: &mut Context<T>) -> bool {
    const KEYS: [&str; 10] = ["w", "a", "s", "d", "q", "e", "up", "down", "left", "right"];
    if !KEYS.contains(&key) {
        return false;
    }
    let s = this.screen();
    s.keys.insert(key.to_owned());
    if std::mem::replace(&mut s.flying, true) {
        return true;
    }
    cx.spawn(async move |this, cx| {
        let mut last = Instant::now();
        loop {
            cx.background_executor().timer(TICK).await;
            let now = Instant::now();
            let t = (now - last).as_secs_f32().min(0.1);
            last = now;
            let go = this.update(cx, |this, cx| fly(this, t, cx));
            if !matches!(go, Ok(true)) {
                break;
            }
        }
    })
    .detach();
    true
}

fn fly<T: Viewed>(this: &mut T, t: f32, cx: &mut Context<T>) -> bool {
    let far = t * this.speed(cx);
    let s = this.screen();
    if s.keys.is_empty() {
        s.flying = false;
        return false;
    }
    let held = |more: &str, less: &str| {
        let on = |k: &str| s.keys.contains(k) as i32 as f32;
        on(more) - on(less)
    };
    let far = far * if s.fast { 4. } else { 1. };
    let (right, up, forward) = (held("d", "a"), held("e", "q"), held("w", "s"));
    let (yaw, pitch) = (held("left", "right"), held("up", "down"));
    s.camera.turn(yaw * t * 90., pitch * t * 90.);
    this.go(right * far, up * far, forward * far, cx);
    this.redraw(cx);
    true
}

/// Draws while there is something new to draw: small at first, in full when it has been still for a while.
fn draw<T: Viewed>(this: &mut T, cx: &mut Context<T>) {
    let light = !this.is_heavy();
    let s = this.screen();
    if s.drawing || s.bounds.get().is_none() || (!s.stale && s.full) {
        return;
    }
    let full = light || s.image.is_none() || (!s.stale && s.changed.elapsed() >= REST);
    if !s.stale && !full {
        s.drawing = true;
        let left = REST.saturating_sub(s.changed.elapsed());
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(left + Duration::from_millis(1))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.screen().drawing = false;
                draw(this, cx);
            });
        })
        .detach();
        return;
    }
    let Some((scene, view)) = this.picture(full, cx) else {
        return;
    };
    let s = this.screen();
    (s.drawing, s.stale, s.full) = (true, false, full);
    let drawn = cx.background_executor().spawn(async move {
        let mut frame = render::draw(&scene, &view);
        let image = image_of(frame.size, std::mem::take(&mut frame.bgra));
        (frame, image)
    });
    cx.spawn(async move |this, cx| {
        let (frame, image) = drawn.await;
        let _ = this.update(cx, |this, cx| {
            let s = this.screen();
            s.drawing = false;
            s.frame = Some(frame);
            if let Some(old) = std::mem::replace(&mut s.image, image) {
                cx.drop_image(old, None);
            }
            draw(this, cx);
            cx.notify();
        });
    })
    .detach();
}

/// To be called once, when it is made: its picture goes with it.
pub fn watch<T: Viewed>(cx: &mut Context<T>) {
    cx.on_release(|this, cx| {
        if let Some(image) = this.screen().image.take() {
            cx.drop_image(image, None);
        }
    })
    .detach();
}

/// What a page is focused by: its view once that is there, so that the keys are the view's after a click on a panel
/// too. What had the keys until then hands them on.
pub fn page_focus(
    own: &FocusHandle,
    now: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    if now != *own && own.is_focused(window) {
        now.focus(window, cx);
    }
    now
}

/// The view, for what is over it to be added.
pub fn surface<T: Viewed>(
    this: &mut T,
    id: &'static str,
    context: &'static str,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    let fov = configuration::get_f64(cx, "mapEditor.fieldOfView") as f32;
    let (scale, blueprint) = (window.scale_factor(), is_blueprint(cx));
    let s = this.screen();
    if !s.focus.is_focused(window) {
        s.keys.clear();
    }
    if (fov > 1. && fov != s.camera.fov) || scale != s.scale || blueprint != s.blueprint {
        if fov > 1. {
            s.camera.fov = fov;
        }
        (s.scale, s.blueprint) = (scale, blueprint);
        cx.defer_in(window, |this, _, cx| this.redraw(cx));
    }
    let (bounds, weak) = (s.bounds.clone(), cx.entity().downgrade());
    let mut d = div()
        .id(id)
        .key_context(context)
        .track_focus(&s.focus)
        .on_key_down(cx.listener(|this, e, window, cx| this.key_down(e, window, cx)))
        .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, _| {
            let s = this.screen();
            s.fast = e.keystroke.modifiers.shift;
            s.keys.remove(e.keystroke.key.as_str());
        }))
        .on_any_mouse_down(cx.listener(|this, e, window, cx| {
            this.screen().focus.clone().focus(window, cx);
            this.down(e, window, cx)
        }))
        .on_mouse_move(cx.listener(|this, e, _, cx| this.moved(e, cx)))
        .on_scroll(cx.listener(|this, e, _, cx| this.wheel(e, cx)));
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        d = d
            .on_mouse_up(button, cx.listener(|this, e, _, cx| this.up(e, cx)))
            .on_mouse_up_out(button, cx.listener(|this, e, _, cx| this.up(e, cx)));
    }
    let [r, g, b] = if blueprint { PAPER } else { BACKGROUND }.map(u32::from);
    d.relative()
        .size_full()
        .overflow_hidden()
        .bg(gpui_kit::rgb(r << 16 | g << 8 | b))
        .child(
            canvas(
                move |b, _, cx| {
                    if bounds.replace(Some(b)) != Some(b) {
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |this, cx| this.redraw(cx));
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .children(this.screen().image.clone().map(|i| {
            img(i)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Fill)
        }))
}

/// What the mouse and the keys do, in the corner.
pub fn hint(text: String) -> Div {
    div()
        .absolute()
        .bottom(px(6.))
        .left(px(8.))
        .px(px(4.))
        .rounded(px(3.))
        .text_size(px(11.))
        .bg(gpui_kit::rgba(0x00000070))
        .child(text)
}

/// Why there is nothing to see.
pub fn note(text: String) -> Div {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(page::muted(text))
}

/// The rectangle that is dragged to select.
pub fn band(a: [f32; 2], b: [f32; 2]) -> Div {
    div()
        .absolute()
        .left(px(a[0].min(b[0])))
        .top(px(a[1].min(b[1])))
        .w(px((a[0] - b[0]).abs()))
        .h(px((a[1] - b[1]).abs()))
        .border_1()
        .border_color(crate::theme::focus_border())
        .bg(gpui_kit::rgba(0x3e8bff30))
}
