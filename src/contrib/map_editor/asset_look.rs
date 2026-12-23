//! What the Asset Viewer shows of what is chosen: pictures, things in 3D, sounds and films that are played, and lists
//! of what is in a table, a scene or a program.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ObjectFit, ParentElement, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, canvas,
    component::input::{Textarea, TextareaState},
    div, img,
    prelude::FluentBuilder,
    px, relative, uniform_list,
};
use map_editor::{
    Res, matrix,
    media::{
        movie::{self, Frames, Movie},
        sound::{self, Sound},
    },
    picture::Picture,
    places::{self, Kind, Look, Place, Thing, View, sized},
    scene::Scene,
    zipper::{
        package::Package,
        rdr::{Rdr, Type, Value},
        texture::Palette,
    },
};

use super::{
    anim_view::AnimView,
    asset_page::AssetPage,
    fields::{number, tip},
    maps::Map,
    screen::image_of,
    solid_view::SolidView,
    voice::Voice,
};
use crate::{
    base::{
        icons::{self, icon},
        sound_output,
    },
    theme,
    workbench::page,
};

/// How wide a film is shown at most, and how much of a sound's shape.
const WIDEST: usize = 960;
const SHAPE: usize = 400;

/// What was read of the chosen item, off the UI thread.
pub struct Read {
    pub look: Look,
    pub extra: Extra,
}

pub enum Extra {
    Nothing,
    Texture(Picture),
    Palette(String, u32, Box<Palette>),
    Model(Box<Scene>),
    Clip(String, bool),
}

/// Reads what is at a place, or something of the package that it lists.
pub fn read(place: &Place, thing: Option<&Thing>, open: Option<&Package>) -> Res<Read> {
    let Some(thing) = thing else {
        return Ok(Read {
            look: places::look(place, open)?,
            extra: Extra::Nothing,
        });
    };
    let p = || open.ok_or("The package is not open yet.");
    let mut facts: Vec<(&'static str, String)> = Vec::new();
    let (name, kind, extra) = match thing {
        Thing::Model { archive, name } => {
            let p = p()?;
            let m = p.model(archive, name);
            let m = m.ok_or_else(|| format!("{name} is no longer there."))?;
            let chunks = p.mesh(m)?;
            let count = |f: fn(&map_editor::zipper::model::Chunk) -> usize| {
                chunks.iter().map(f).sum::<usize>().to_string()
            };
            facts.push(("Kind", m.kind.name().into()));
            facts.push(("Size", sized(m.size as u64)));
            facts.push(("Vertices", count(|c| c.positions.len())));
            facts.push(("Triangles", count(|c| c.triangles.len())));
            let mut textures: Vec<_> = chunks.iter().filter_map(|c| c.texture.clone()).collect();
            textures.sort();
            textures.dedup();
            facts.push(("Textures", textures.join(", ")));
            let scene = Scene::of_model(p, m)?;
            (name.clone(), Kind::Model, Extra::Model(Box::new(scene)))
        }
        Thing::Texture { archive, name } => {
            let p = p()?;
            let ns = p.file(archive)?.namespace.clone();
            let (t, _) = p.texture(name, Some(&ns))?;
            let h = &t.header;
            facts.push(("Picture", format!("{}×{}", h.width, h.height)));
            facts.push(("Bits", h.bits().to_string()));
            if let Some(id) = h.palette {
                let found = if t.palette_found {
                    ""
                } else {
                    " (missing: shown in greys)"
                };
                facts.push(("Palette", format!("{id}{found}")));
            }
            let seen = if t.transparent { "Yes" } else { "No" };
            facts.push(("See-through", seen.into()));
            let (w, h) = (h.width, h.height);
            let extra = Extra::Texture(Picture::new(w, h, t.rgba));
            (name.clone(), Kind::Texture, extra)
        }
        Thing::Palette { archive, id } => {
            let p = p()?;
            let found = p.palette(&p.file(archive)?.namespace, *id);
            let (colors, whole) = found.ok_or_else(|| format!("Palette {id} cannot be read."))?;
            facts.push(("Bits a colour", if whole { "32" } else { "16" }.into()));
            let extra = Extra::Palette(archive.clone(), *id, Box::new(colors));
            (format!("Palette {id}"), Kind::Palette, extra)
        }
        Thing::Clip { name, own } => {
            let extra = Extra::Clip(name.clone(), *own);
            (name.clone(), Kind::Clip, extra)
        }
    };
    Ok(Read {
        look: Look {
            name,
            kind,
            facts,
            view: View::Nothing,
        },
        extra,
    })
}

/// How it is shown.
pub enum Show {
    Plain,
    Picture {
        picture: Picture,
        image: Option<Arc<RenderImage>>,
    },
    Solid(Entity<SolidView>),
    Clip(Entity<AnimView>),
    Palette {
        archive: String,
        id: u32,
        colors: Box<Palette>,
    },
    Sound(Arc<Sound>, Vec<f32>),
    Film(Film),
}

pub struct Shown {
    pub look: Look,
    pub show: Show,
    /// The text while it is changed.
    pub text: Option<Entity<TextareaState>>,
}

/// A film: the picture it is at, and what plays it.
#[derive(Default)]
pub struct Film {
    pub path: PathBuf,
    pub about: Movie,
    pub image: Option<Arc<RenderImage>>,
    pub time: f32,
    pub plays: bool,
    pub problem: Option<String>,
    /// Goes up with every start, which ends the one before.
    run: usize,
}

fn picture_of(p: &Picture) -> Option<Arc<RenderImage>> {
    let mut bgra = p.rgba.clone();
    for c in bgra.as_chunks_mut::<4>().0 {
        c.swap(0, 2);
    }
    image_of([p.width, p.height], bgra)
}

impl Shown {
    pub fn new(
        read: Read,
        place: &Place,
        before: Option<Shown>,
        map: Option<&Entity<Map>>,
        cx: &mut Context<AssetPage>,
    ) -> Self {
        let mut look = read.look;
        // What is seen in 3D stays as it was turned.
        let kept = match &before {
            Some(b) if b.look.name == look.name => match &b.show {
                Show::Solid(v) => Some(v.clone()),
                _ => None,
            },
            _ => None,
        };
        let solid = |scene: Scene, yaw: f32, cx: &mut Context<AssetPage>| match kept {
            Some(v) => {
                v.update(cx, |v, cx| v.set_scene(scene, cx));
                Show::Solid(v)
            }
            None => Show::Solid(cx.new(|cx| SolidView::new(scene, yaw, cx))),
        };
        let flat = |picture: Picture| Show::Picture {
            image: picture_of(&picture),
            picture,
        };
        let show = match read.extra {
            Extra::Texture(p) => flat(p),
            Extra::Palette(archive, id, colors) => Show::Palette {
                archive,
                id,
                colors,
            },
            // Characters face -Z.
            Extra::Model(scene) => solid(*scene, 205., cx),
            Extra::Clip(name, own) => match map {
                Some(map) => {
                    let view = cx.new(|cx| AnimView::new(map.clone(), cx));
                    view.update(cx, |v, _| v.wanted = Some((name, own)));
                    cx.observe(&view, |_, _, cx| cx.notify()).detach();
                    Show::Clip(view)
                }
                None => Show::Plain,
            },
            Extra::Nothing => match std::mem::replace(&mut look.view, View::Nothing) {
                View::Picture(p) => flat(p),
                View::Icon(i) => solid(Scene::of_icon(&i), 20., cx),
                View::Sound(s) => {
                    let shape = s.shape(SHAPE);
                    Show::Sound(Arc::new(s), shape)
                }
                View::Movie(about) => Show::Film(Film {
                    path: place.path.clone(),
                    about,
                    ..Film::default()
                }),
                view => {
                    look.view = view;
                    Show::Plain
                }
            },
        };
        if let Some(b) = before {
            b.close(cx);
        }
        Self {
            look,
            show,
            text: None,
        }
    }

    /// Gives its pictures back to the window.
    pub fn close(self, cx: &mut App) {
        let image = match self.show {
            Show::Picture { image, .. } => image,
            Show::Film(f) => f.image,
            _ => None,
        };
        if let Some(i) = image {
            cx.drop_image(i, None);
        }
    }

    /// The text that can be changed: not one of which only a part is shown.
    pub fn text_of(&self) -> Option<&str> {
        match &self.look.view {
            View::Text(t) if (t.len() as u64) < places::TEXT => Some(t),
            _ => None,
        }
    }
}

/// A value of a table as it is typed.
pub fn value_text(r: &Rdr, atom: usize) -> String {
    match r.value(atom) {
        Some(Value::Text(t)) => t,
        Some(Value::Float(v)) => v.to_string(),
        Some(Value::Int(v)) => v.to_string(),
        None => String::new(),
    }
}

/// A line of a table: the value, how deep it is, and whether it is a list that is closed.
#[derive(Clone)]
pub struct Line {
    pub atom: usize,
    pub depth: usize,
    pub text: SharedString,
    pub detail: SharedString,
    pub closed: Option<bool>,
}

/// The lines of a table; a list that is in `turned` is open when it would be closed, and closed when open.
pub fn table_lines(r: &Rdr, turned: &HashSet<usize>) -> Vec<Line> {
    fn go(r: &Rdr, list: usize, depth: usize, turned: &HashSet<usize>, out: &mut Vec<Line>) {
        // A list can be in itself.
        if depth > 24 || out.len() > 200_000 {
            return;
        }
        for atom in r.children(list) {
            let (text, detail, closed) = match r.kind(atom) {
                Type::List => {
                    let named = r.children(atom).next().and_then(|c| r.text(c));
                    let closed = (depth >= 1) != turned.contains(&atom);
                    let count = r.count(atom);
                    let detail = format!("{count} item{}", if count == 1 { "" } else { "s" });
                    (named.unwrap_or_else(|| "List".into()), detail, Some(closed))
                }
                kind => (value_text(r, atom), kind.name().to_owned(), None),
            };
            out.push(Line {
                atom,
                depth,
                text: text.into(),
                detail: detail.into(),
                closed,
            });
            if closed == Some(false) {
                go(r, atom, depth + 1, turned, out);
            }
        }
    }
    let mut out = Vec::new();
    if !r.is_empty() {
        go(r, 0, 0, turned, &mut out);
    }
    out
}

fn centered(d: impl IntoElement) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(px(16.))
        .overflow_hidden()
        .child(d)
}

fn minutes(t: f32) -> String {
    let t = t.max(0.);
    format!("{}:{:04.1}", t as u32 / 60, t % 60.)
}

impl AssetPage {
    // ── Playing ──────────────────────────────────────────────────────────────

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.voice = None;
        if let Some(Shown {
            show: Show::Film(f),
            ..
        }) = &mut self.shown
        {
            f.plays = false;
            f.run += 1;
        }
        cx.notify();
    }

    /// The sound that is played by the button: the file's own, or the one chosen in a bank.
    pub fn sound(&self) -> Option<Arc<Sound>> {
        let shown = self.shown.as_ref()?;
        match (&shown.show, &shown.look.view) {
            (Show::Sound(s, _), _) => Some(s.clone()),
            (_, View::Bank(d, all)) => {
                let part = *all.get(self.at?)?;
                Some(Arc::new(sound::of_bank(d, part, self.rate)))
            }
            _ => None,
        }
    }

    pub fn play_sound(&mut self, from: f32, cx: &mut Context<Self>) {
        let Some(s) = self.sound() else { return };
        self.voice = Some(Voice::play(s, from, sound_output::open));
        self.follow_voice(cx);
        cx.notify();
    }

    /// Draws while a sound is heard.
    fn follow_voice(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let on = this.update(cx, |this, cx| {
                    cx.notify();
                    let over = this.voice.as_ref().map(|v| v.is_over());
                    if over == Some(true) {
                        this.voice_problem = this.voice.as_ref().and_then(|v| v.problem());
                        this.voice = None;
                    }
                    over == Some(false)
                });
                if !matches!(on, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn film(&mut self) -> Option<&mut Film> {
        match &mut self.shown.as_mut()?.show {
            Show::Film(f) => Some(f),
            _ => None,
        }
    }

    /// Plays the film from a time, or shows only the picture there.
    pub fn play_film(&mut self, from: f32, plays: bool, cx: &mut Context<Self>) {
        self.voice = None;
        let known = self.film_sound.clone();
        let Some(f) = self.film() else { return };
        f.run += 1;
        (f.time, f.plays, f.problem) = (from, plays, None);
        let (run, path, about) = (f.run, f.path.clone(), f.about.clone());
        let Some(tool) = movie::ffmpeg() else {
            f.plays = false;
            f.problem = Some(
                "Films are shown with ffmpeg, which is not installed. Get it with: winget install ffmpeg"
                    .into(),
            );
            return cx.notify();
        };
        let rate = if about.rate > 0. { about.rate } else { 29.97 };
        cx.spawn(async move |this, cx| {
            let (p, a) = (path.clone(), about.clone());
            let opened = cx.background_executor().spawn(async move {
                let sound = match known {
                    Some((of, s)) if of == p => Some(s),
                    _ if plays && a.sound.is_some() => film_sound(&p),
                    _ => None,
                };
                (Frames::open(&tool, &p, &a, from, WIDEST), sound)
            });
            let (frames, sound) = opened.await;
            let mut frames = match frames {
                Ok(f) => f,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(f) = this.film().filter(|f| f.run == run) {
                            (f.plays, f.problem) = (false, Some(e));
                        }
                        cx.notify();
                    });
                    return;
                }
            };
            let size = frames.size;
            let mut started: Option<Instant> = None;
            let mut shown = 0;
            loop {
                // How many pictures to leave out to be on time.
                let time = this.update(cx, |this, _| {
                    let heard = this.voice.as_ref().filter(|v| !v.is_over());
                    let heard = heard.map(|v| v.time() - from);
                    heard.or(started.map(|s| s.elapsed().as_secs_f32()))
                });
                let Ok(time) = time else { return };
                let due = (time.unwrap_or(0.) * rate) as usize;
                let late = due.saturating_sub(shown);
                let next = cx.background_executor().spawn(async move {
                    for _ in 0..late {
                        frames.next_frame()?;
                    }
                    let d = frames.next_frame()?;
                    Some((frames, image_of(size, d)))
                });
                let Some((back, image)) = next.await else {
                    break;
                };
                frames = back;
                shown += late + 1;
                let early = (shown - 1) as f32 / rate - time.unwrap_or(0.);
                if early > 0. && started.is_some() {
                    let wait = Duration::from_secs_f32(early.min(1.));
                    cx.background_executor().timer(wait).await;
                }
                let on = this.update(cx, |this, cx| {
                    let Some(f) = this.film().filter(|f| f.run == run) else {
                        return false;
                    };
                    if let Some(old) = std::mem::replace(&mut f.image, image) {
                        cx.drop_image(old, None);
                    }
                    f.time = from + (shown - 1) as f32 / rate;
                    let plays = f.plays;
                    if plays && started.is_none() {
                        started = Some(Instant::now());
                        if let Some(s) = &sound {
                            this.film_sound = Some((path.clone(), s.clone()));
                            this.voice = Some(Voice::play(s.clone(), from, sound_output::open));
                        }
                    }
                    cx.notify();
                    plays
                });
                if !matches!(on, Ok(true)) {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(f) = this.film().filter(|f| f.run == run) {
                    f.plays = false;
                    if f.image.is_none() {
                        f.problem = Some("ffmpeg does not read this film.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ── What is drawn ────────────────────────────────────────────────────────

    pub fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(p) = &self.look_problem {
            return centered(page::problem(p.clone())).into_any_element();
        }
        let Some(shown) = &mut self.shown else {
            let text = "Choose something on the left. A double-click goes into it.";
            return centered(page::muted(text)).into_any_element();
        };
        if shown.text.is_none()
            && let Some(text) = shown.text_of().map(str::to_owned)
        {
            let text = text.replace("\r\n", "\n");
            shown.text = Some(cx.new(|cx| TextareaState::new(window, cx).default_value(text)));
        }
        if let Some(text) = &shown.text {
            return div()
                .size_full()
                .p(px(8.))
                .font_family("Consolas")
                .child(Textarea::new(text).h(relative(1.)))
                .into_any_element();
        }
        match &shown.show {
            Show::Picture { image, picture } => {
                let size = [picture.width, picture.height].map(|v| px(v as f32));
                let small = picture.width.max(picture.height) <= 128;
                let by = if small { 3. } else { 1. };
                centered(
                    img(image
                        .clone()
                        .unwrap_or_else(|| Arc::new(RenderImage::new(vec![]))))
                    .w(size[0] * by)
                    .h(size[1] * by)
                    .max_w_full()
                    .max_h_full()
                    .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
            }
            Show::Solid(v) => v.clone().into_any_element(),
            Show::Clip(v) => v.clone().into_any_element(),
            Show::Film(_) => self.film_part(cx),
            Show::Sound(..) => {
                let bar = self.sound_part(cx);
                centered(bar).into_any_element()
            }
            Show::Palette { colors, .. } => {
                let cell = |[r, g, b, _]: &[u8; 4]| {
                    let c = u32::from(*r) << 16 | u32::from(*g) << 8 | u32::from(*b);
                    div().size(px(22.)).flex_none().bg(gpui_kit::rgb(c))
                };
                let grid = div().flex().flex_wrap().w(px(16. * 22.));
                centered(grid.children(colors.iter().map(cell))).into_any_element()
            }
            Show::Plain => self.rows_part(window, cx),
        }
    }

    fn sound_part(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(sound) = self.sound() else {
            return page::muted("Choose a sound of the bank to hear it.").into_any_element();
        };
        let shape = match self.shown.as_ref().map(|s| &s.show) {
            Some(Show::Sound(_, shape)) => shape.clone(),
            _ => sound.shape(SHAPE),
        };
        let long = sound.seconds();
        let now = self.voice.as_ref().map(|v| v.time());
        let part = now.map_or(0., |t| t / long.max(0.001));
        let bars = shape.into_iter().enumerate().map(move |(i, v)| {
            let heard = (i as f32) < part * SHAPE as f32;
            div().flex_1().h(relative(v.clamp(0.01, 1.))).bg(if heard {
                theme::focus_border()
            } else {
                theme::description_foreground()
            })
        });
        let plays = self.voice.is_some();
        let glyph = if plays {
            icons::DEBUG_STOP
        } else {
            icons::PLAY
        };
        let name = if plays { "Stop" } else { "Play" };
        let button = page::tool("asset-play", glyph, Some(name.into()), true, false);
        let from = self.seek(long, cx, |this, t, cx| this.play_sound(t, cx));
        div()
            .w_full()
            .max_w(px(720.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(from.h(px(120.)).flex().items_center().children(bars))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(button.on_click(cx.listener(|this, _, _, cx| {
                        if this.voice.is_some() {
                            this.stop(cx)
                        } else {
                            this.play_sound(0., cx)
                        }
                    })))
                    .child(page::muted(format!(
                        "{} of {}, {} Hz",
                        minutes(now.unwrap_or(0.)),
                        minutes(long),
                        sound.rate
                    ))),
            )
            .children(self.voice_problem.clone().map(page::problem))
            .into_any_element()
    }

    /// A bar whose place under the mouse is a time.
    fn seek(
        &self,
        long: f32,
        cx: &mut Context<Self>,
        go: impl Fn(&mut Self, f32, &mut Context<Self>) + 'static,
    ) -> Div {
        let bounds = self.bar.clone();
        let read = bounds.clone();
        div()
            .relative()
            .w_full()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if let Some(b) = read.get() {
                        let part = (e.position.x - b.origin.x) / b.size.width;
                        go(this, part.clamp(0., 1.) * long, cx);
                    }
                }),
            )
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
    }

    fn film_part(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let long = self.film().map_or(0., |f| f.about.seconds);
        let bar = self.seek(long, cx, |this, t, cx| {
            let plays = this.film().is_some_and(|f| f.plays);
            this.play_film(t, plays, cx)
        });
        let voice = self.voice_problem.clone();
        let Some(f) = self.film() else {
            return div().into_any_element();
        };
        let (plays, time) = (f.plays, f.time);
        let glyph = if plays {
            icons::DEBUG_PAUSE
        } else {
            icons::PLAY
        };
        let button = page::tool("asset-play", glyph, None, true, false);
        let text = if plays { "Pause" } else { "Play" };
        let part = (time / long.max(0.001)).clamp(0., 1.);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .bg(gpui_kit::rgb(0))
                    .children(
                        f.image
                            .clone()
                            .map(|i| img(i).size_full().object_fit(ObjectFit::Contain)),
                    )
                    .when(f.image.is_none(), |d| {
                        d.child(centered(match &f.problem {
                            Some(p) => page::problem(p.clone()),
                            None if plays => page::muted("Opening the film…"),
                            None => page::muted("Press play."),
                        }))
                    }),
            )
            .child(
                bar.h(px(10.)).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(3.))
                        .h(px(4.))
                        .w(relative(part))
                        .bg(theme::focus_border()),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .p(px(8.))
                    .child(
                        tip(button, text).on_click(cx.listener(move |this, _, _, cx| {
                            if plays {
                                this.stop(cx)
                            } else {
                                let over = time + 0.2 >= long;
                                this.play_film(if over { 0. } else { time }, true, cx)
                            }
                        })),
                    )
                    .child(page::muted(format!(
                        "{} of {}",
                        minutes(time),
                        minutes(long)
                    )))
                    .children(voice.map(page::problem)),
            )
            .into_any_element()
    }

    /// The lines of what is a list.
    fn rows_part(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(shown) = &self.shown else {
            return div().into_any_element();
        };
        let mut mono = false;
        let line = |i: usize, depth: usize, text: String, detail: String| Line {
            atom: i,
            depth,
            text: text.into(),
            detail: detail.into(),
            closed: None,
        };
        let place = |m: &matrix::Matrix| matrix::position_of(m).map(number).join(", ");
        let words = self.inside.read(cx).value().to_lowercase();
        let has = |t: &str| t.to_lowercase().contains(&words);
        let mut above = None;
        let lines: Vec<Line> = match &shown.look.view {
            View::Table(r) => {
                let mut all = table_lines(r, &self.turned);
                all.retain(|l| has(&l.text));
                all
            }
            View::Nodes(all) => all
                .iter()
                .enumerate()
                .filter(|(_, n)| has(&n.name) || n.reference.as_ref().is_some_and(|r| has(&r.1)))
                .map(|(i, n)| {
                    let of = n.reference.as_ref().map(|r| format!("{} · ", r.1));
                    let detail = format!("{}{}", of.unwrap_or_default(), place(&n.matrix));
                    line(i, n.depth, n.name.clone(), detail)
                })
                .collect(),
            View::Clutter(all) => all
                .iter()
                .enumerate()
                .filter(|(_, c)| has(&c.model))
                .map(|(i, c)| line(i, 0, c.model.clone(), place(&c.matrix)))
                .collect(),
            View::Effects(all) => all
                .iter()
                .enumerate()
                .filter(|(_, e)| has(&e.name))
                .map(|(i, e)| {
                    let count: usize = e.tracks.iter().map(|t| t.instructions.len()).sum();
                    line(i, 0, e.name.clone(), format!("{count} instructions"))
                })
                .collect(),
            View::AiMaps(all) => all
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    line(
                        i,
                        0,
                        g.name.clone(),
                        format!("{}×{} cells", g.width, g.height),
                    )
                })
                .collect(),
            View::Bank(_, all) => {
                let rate = self.rate as f32;
                all.iter()
                    .enumerate()
                    .map(|(i, (at, len))| {
                        let long = (*len / 16 * 28) as f32 / rate;
                        let detail = format!("{long:.2} s at {at:#x}");
                        line(i, 0, format!("Sound {}", i + 1), detail)
                    })
                    .collect()
            }
            View::Program(p) => p
                .sections
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let name = if s.name.is_empty() { "—" } else { &s.name };
                    let detail = format!(
                        "{} · {:#010X} · {}",
                        s.kind,
                        s.address,
                        sized(s.size.into())
                    );
                    line(i, 0, name.to_owned(), detail)
                })
                .collect(),
            View::Text(t) => {
                mono = true;
                t.lines()
                    .enumerate()
                    .map(|(i, t)| line(i, 0, t.to_owned(), String::new()))
                    .collect()
            }
            View::Title(t) => {
                let lines = t.lines.iter().filter(|l| !l.is_empty()).cloned();
                let lines = lines.map(|l| div().text_size(px(22.)).child(l));
                let d = div().flex().flex_col().items_center().children(lines);
                return centered(d).into_any_element();
            }
            View::Bytes(d, strings) => {
                mono = true;
                let hex = d.chunks(16).enumerate().map(|(i, row)| {
                    let hex: Vec<String> = row.iter().map(|b| format!("{b:02X}")).collect();
                    let text: String = row
                        .iter()
                        .map(|b| match b {
                            0x20..0x7F => *b as char,
                            _ => '.',
                        })
                        .collect();
                    line(
                        i * 16,
                        0,
                        format!("{:06X}  {:<47}  {text}", i * 16, hex.join(" ")),
                        String::new(),
                    )
                });
                let found = strings.iter().map(|s| line(0, 0, s.clone(), String::new()));
                match self.strings {
                    true => found.filter(|l| has(&l.text)).collect(),
                    false => hex.collect(),
                }
            }
            _ => {
                let kind = shown.look.kind;
                let text = if kind.is_open() {
                    "A double-click on it, or Enter, goes into it."
                } else {
                    "There is nothing more to see of it."
                };
                let d = div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(super::asset_page::glyph(kind), px(40.)))
                    .child(shown.look.name.clone())
                    .child(page::muted(text));
                return centered(d).into_any_element();
            }
        };
        if let View::Bytes(..) = &shown.look.view {
            let all = [(false, "Bytes"), (true, "Strings")];
            let weak = cx.entity().downgrade();
            above = Some(super::fields::tabs(&all, self.strings, move |to, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.strings = to;
                    cx.notify();
                });
            }));
        }
        let picks = !mono;
        let is_bank = matches!(shown.look.view, View::Bank(..));
        let searched = matches!(
            shown.look.view,
            View::Table(_) | View::Nodes(_) | View::Clutter(_) | View::Effects(_)
        ) || self.strings && matches!(shown.look.view, View::Bytes(..));
        let on = self.at.filter(|_| picks);
        let count = lines.len();
        let weak = cx.entity().downgrade();
        let list = uniform_list("asset-lines", count, move |range, _, _| {
            range
                .map(|i| {
                    let l = lines[i].clone();
                    let weak = weak.clone();
                    let arrow = l.closed.map(|closed| {
                        let glyph = if closed {
                            icons::CHEVRON_RIGHT
                        } else {
                            icons::CHEVRON_DOWN
                        };
                        let weak = weak.clone();
                        div()
                            .id(("asset-turn", i))
                            .child(icon(glyph, px(14.)))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = weak.update(cx, |this, cx| this.turn(l.atom, cx));
                            })
                    });
                    div()
                        .id(("asset-line", i))
                        .h(px(20.))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(8. + 14. * l.depth as f32))
                        .pr(px(10.))
                        .when(mono, |d| d.font_family("Consolas").text_size(px(12.)))
                        .when(on == Some(l.atom), |d| d.bg(theme::list_active_selection()))
                        .child(div().w(px(14.)).flex_none().children(arrow))
                        .child(div().flex_1().min_w_0().truncate().child(l.text))
                        .child(page::muted(l.detail).flex_none().text_size(px(11.)))
                        .when(picks, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(theme::list_hover()))
                                .on_click(move |e, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.at = Some(l.atom);
                                        if is_bank {
                                            this.play_sound(0., cx);
                                        }
                                        if e.click_count() == 2 && l.closed.is_some() {
                                            this.turn(l.atom, cx);
                                        }
                                        cx.notify();
                                    });
                                })
                        })
                })
                .collect()
        })
        .track_scroll(&self.lines)
        .flex_1();
        let search = searched.then(|| {
            let input = gpui_kit::component::input::Input::new(&self.inside);
            use gpui_kit::component::Sizable;
            div().p(px(8.)).child(input.small().cleanable(true))
        });
        let heard = is_bank.then(|| {
            let part = self.sound_part(cx);
            div()
                .p(px(12.))
                .border_t_1()
                .border_color(theme::widget_border())
                .child(part)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(above)
            .children(search)
            .child(list)
            .children(heard)
            .into_any_element()
    }

    /// Opens a list of a table, or closes it.
    fn turn(&mut self, atom: usize, cx: &mut Context<Self>) {
        if !self.turned.remove(&atom) {
            self.turned.insert(atom);
        }
        cx.notify();
    }
}

fn film_sound(path: &Path) -> Option<Arc<Sound>> {
    movie::sound(&map_editor::store::read(path).ok()?).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_editor::zipper::rdr::build::{T::*, build};

    #[test]
    fn a_table_opens_and_closes() {
        let r = build(vec![L(vec![S("gun"), L(vec![S("rate"), I(3)])]), S("end")]);
        let lines = |turned: &[usize]| -> Vec<(String, usize)> {
            let turned = turned.iter().copied().collect();
            let all = table_lines(&r, &turned);
            all.iter().map(|l| (l.text.to_string(), l.depth)).collect()
        };
        let first = lines(&[]);
        let expected = [("gun", 0), ("gun", 1), ("rate", 1), ("end", 0)];
        assert_eq!(first, expected.map(|(t, d)| (t.to_owned(), d)));
        let gun = r.children(0).start;
        assert_eq!(lines(&[gun]).len(), 2);
        assert_eq!(lines(&[r.children(gun).start + 1]).len(), 6);
    }
}
