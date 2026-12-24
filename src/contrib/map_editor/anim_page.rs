//! The Animation Editor's page: a package's clips on the left, a character that plays them in the middle with the
//! time under it, and on the right its bones, the clip, what it wears, its weapon and the edits made. It works on the
//! same open package as the map and the models.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, ParentElement, Pixels, Render,
    ScrollStrategy, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle,
    Window, canvas,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    div,
    prelude::FluentBuilder,
    px, relative, rgb, uniform_list,
};
use map_editor::{
    gizmo::Tool,
    render::{Light, Shading},
};
use serde_json::json;

use super::{
    anim_view::{AnimView, people_of},
    fields::{Fields, tick, tip},
    maps::{self, Map},
    model_view::Named,
    screen::{self, Viewed},
    viewport::CHANNEL,
};
use crate::{
    base::{
        icons::{self, icon},
        storage,
    },
    platform::notifications,
    theme,
    workbench::{page, parts, quick_input},
};

const LIST_KEY: &str = "mapEditor.clipListWidth";
const LIST_WIDTH: f32 = 230.;
const SPEEDS: [f32; 5] = [0.1, 0.25, 0.5, 1., 2.];
/// A start of names that so many clips have is offered to filter by.
const COMMON: usize = 3;

/// The characters pages are to show, asked for before the page is there.
#[derive(Default)]
struct Wanted(Vec<(PathBuf, Named)>);
impl Global for Wanted {}

/// Has the page of a package show a character.
pub fn want(path: &Path, person: Named, cx: &mut App) {
    cx.default_global::<Wanted>()
        .0
        .push((path.to_owned(), person));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Beside {
    Bones,
    Clip,
    Worn,
    Weapon,
    History,
}

pub struct AnimPage {
    pub path: PathBuf,
    focus: FocusHandle,
    pub open: Option<(Entity<Map>, Entity<AnimView>)>,
    problem: Option<String>,
    query: Entity<InputState>,
    prefix: Option<String>,
    list: UniformListScrollHandle,
    pub fields: Fields,
    pub beside: Beside,
    /// What is chosen of what the character wears.
    pub mount: Option<usize>,
    /// The clip the list was last scrolled to.
    revealed: Option<(String, bool)>,
    /// The time line is dragged along.
    scrubs: bool,
    list_width: f32,
    sizing: Option<(f32, f32)>,
    line: Rc<Cell<Option<Bounds<Pixels>>>>,
    watching: Vec<Subscription>,
}

impl AnimPage {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        cx.default_global::<Wanted>();
        let watching = vec![
            cx.subscribe(&query, |_, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.observe_global::<Wanted>(|this, cx| this.show_wanted(cx)),
        ];
        cx.on_release(|this, cx| {
            if let Some((map, _)) = this.open.take() {
                map.update(cx, |m, _| m.pages -= 1);
                if map.read(cx).pages == 0 {
                    maps::close(&map, cx);
                }
            }
        })
        .detach();
        let weak = cx.entity().downgrade();
        let from = path.clone();
        cx.defer(move |cx| {
            maps::open(from, cx, move |map, cx| {
                let _ = weak.update(cx, |this, cx| this.opened(map, cx));
            })
        });
        Self {
            path,
            focus: cx.focus_handle(),
            open: None,
            problem: None,
            query,
            prefix: None,
            list: UniformListScrollHandle::new(),
            fields: Fields::default(),
            beside: Beside::Clip,
            mount: None,
            revealed: None,
            scrubs: false,
            list_width: storage::get_f32(LIST_KEY, LIST_WIDTH),
            sizing: None,
            line: Rc::default(),
            watching,
        }
    }

    fn opened(&mut self, map: Result<Entity<Map>, String>, cx: &mut Context<Self>) {
        match map {
            Ok(map) => {
                map.update(cx, |m, _| m.pages += 1);
                let view = cx.new(|cx| AnimView::new(map.clone(), cx));
                self.watching.push(cx.observe(&map, |_, _, cx| cx.notify()));
                self.watching
                    .push(cx.observe(&view, |_, _, cx| cx.notify()));
                self.open = Some((map, view));
                self.show_wanted(cx);
            }
            Err(e) => self.problem = Some(e),
        }
        cx.notify();
    }

    fn show_wanted(&mut self, cx: &mut Context<Self>) {
        let Some((map, _)) = &self.open else { return };
        let path = map.read(cx).session.path().to_owned();
        let own = |p: &Path| p == path || p == self.path;
        let list = &cx.global::<Wanted>().0;
        let Some((_, person)) = list.iter().rfind(|(p, _)| own(p)).cloned() else {
            return;
        };
        cx.global_mut::<Wanted>().0.retain(|(p, _)| !own(p));
        self.with_view(cx, |v, cx| v.show_person(person, cx));
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|(m, _)| !m.read(cx).dirty.is_empty())
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some((map, _)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| m.save(None, cx))
        {
            notifications::error(cx, e, CHANNEL);
        }
        cx.notify();
    }

    pub fn with_view<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AnimView, &mut Context<AnimView>) -> R,
    ) -> Option<R> {
        self.open.as_ref().map(|(_, view)| view.update(cx, f))
    }

    fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        if let Some((map, _)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| if redo { m.redo(cx) } else { m.undo(cx) })
        {
            notifications::info(cx, e);
        }
    }

    // ── The clips ────────────────────────────────────────────────────────────

    /// The clip that is open: its name, and whether it is the package's own.
    fn clip(&self, cx: &App) -> Option<(String, bool)> {
        let v = self.open.as_ref()?.1.read(cx);
        v.playing.as_ref().map(|c| (c.name.clone(), c.own))
    }

    /// Asks for a name, then makes an edit with it.
    fn ask_name(
        &self,
        what: &'static str,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(String, &mut AnimView, &mut Context<AnimView>) + 'static,
    ) {
        let weak = cx.entity().downgrade();
        let done = move |name: String, _: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| {
                this.with_view(cx, |v, cx| then(name, v, cx));
            });
        };
        quick_input::prompt_with(what, value, done, window, cx);
    }

    /// Copies the clip into the package, under another name when it is there already.
    pub fn copy_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, own)) = self.clip(cx) else {
            return;
        };
        let name = if own {
            format!("{from}_copy")
        } else {
            from.clone()
        };
        self.ask_name(
            "The new clip's name",
            name,
            window,
            cx,
            move |name, v, cx| {
                let source = if own { "package" } else { "shared" };
                let op = json!({
                    "op": "addAnimation", "name": name, "from": from, "fromSource": source,
                    "after": own.then_some(&from),
                });
                if v.do_edit(&op, cx).is_some() {
                    v.show_clip(&name, true, cx);
                }
            },
        );
    }

    pub fn rename_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((old, true)) = self.clip(cx) else {
            return;
        };
        let from = old.clone();
        self.ask_name("The clip's name", old, window, cx, move |name, v, cx| {
            let op = json!({ "op": "renameAnimation", "name": from, "newName": name });
            v.do_edit(&op, cx);
        });
    }

    pub fn delete_clip(&mut self, cx: &mut Context<Self>) {
        if let Some((name, true)) = self.clip(cx) {
            let op = json!({ "op": "deleteAnimation", "name": name });
            self.with_view(cx, |v, cx| v.do_edit(&op, cx));
        }
    }

    fn list(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, view) = self.open.clone()?;
        let v = view.read(cx);
        let start = |n: &str| n.split_once('_').map(|(a, _)| format!("{a}_"));
        let mut starts: std::collections::BTreeMap<String, usize> = Default::default();
        for s in v.clips.iter().filter_map(|c| start(&c.name)) {
            *starts.entry(s).or_default() += 1;
        }
        let words = self.query.read(cx).value().to_lowercase();
        let rows: Vec<_> = v
            .clips
            .iter()
            .filter(|c| {
                let name = c.name.to_lowercase();
                words.split_whitespace().all(|w| name.contains(w))
                    && self.prefix.as_ref().is_none_or(|p| c.name.starts_with(p))
            })
            .cloned()
            .collect();
        let on = v.playing.as_ref().map(|c| (c.name.clone(), c.own));
        if self.revealed != on {
            let is = |c: &&map_editor::zipper::motion::Named| {
                on.as_ref().is_some_and(|o| o.0 == c.name && o.1 == c.own)
            };
            if let Some(i) = rows.iter().position(|c| is(&c)) {
                self.list.scroll_to_item(i, ScrollStrategy::Center);
            }
            self.revealed = on.clone();
        }
        let weak = cx.entity().downgrade();
        let chips = starts.into_iter().filter(|s| s.1 >= COMMON).map(|(s, _)| {
            let on = self.prefix.as_ref() == Some(&s);
            let id = gpui_kit::SharedString::from(format!("clips-{s}"));
            page::tool(id, icons::FILTER, Some(s.clone()), true, on).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.prefix = if on { None } else { Some(s.clone()) };
                    this.list.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                },
            ))
        });
        let chips: Vec<_> = chips.collect();
        let none = rows.is_empty() && v.tables.is_some();
        let list = uniform_list("clip-list", rows.len(), move |range, _, _| {
            range
                .map(|i| {
                    let (c, weak) = (rows[i].clone(), weak.clone());
                    let chosen = on
                        .as_ref()
                        .is_some_and(|(n, own)| *n == c.name && *own == c.own);
                    let kind = if c.own { "" } else { "shared" };
                    div()
                        .id(("clip-row", i))
                        .h(px(22.))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::list_hover()))
                        .when(chosen, |d| d.bg(theme::list_active_selection()))
                        .child(icon(icons::PLAY, px(12.)))
                        .child(div().flex_1().min_w_0().truncate().child(c.name.clone()))
                        .child(page::muted(kind).flex_none().text_size(px(11.)))
                        .on_click(move |e, window, cx| {
                            let twice = e.click_count() > 1;
                            let _ = weak.update(cx, |this, cx| {
                                this.with_view(cx, |v, cx| {
                                    if twice {
                                        v.play(true, cx);
                                    } else {
                                        v.show_clip(&c.name, c.own, cx);
                                    }
                                });
                                this.focus_handle(cx).focus(window, cx);
                            });
                        })
                })
                .collect()
        })
        .track_scroll(&self.list)
        .flex_1();
        Some(
            div()
                .w(px(self.list_width))
                .flex_none()
                .flex()
                .flex_col()
                .min_h_0()
                .gap(px(4.))
                .pt(px(8.))
                .child(
                    div()
                        .px(px(8.))
                        .child(Input::new(&self.query).small().cleanable(true)),
                )
                .when(!chips.is_empty(), |d| {
                    d.child(
                        div()
                            .id("clip-starts")
                            .flex()
                            .flex_wrap()
                            .flex_none()
                            .max_h(px(96.))
                            .overflow_y_scroll()
                            .gap(px(4.))
                            .px(px(8.))
                            .children(chips),
                    )
                })
                .when(none, |d| {
                    d.child(div().p(px(12.)).child(page::muted("Nothing matches.")))
                })
                .child(list)
                .into_any_element(),
        )
    }

    // ── The tools ────────────────────────────────────────────────────────────

    fn toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view) = self.open.as_ref()?;
        let (m, v) = (map.read(cx), view.read(cx));
        let mut bar = page::toolbar();
        let person = v.person.as_ref().map_or("Character", |p| p.name.as_str());
        let of = view.clone();
        bar = bar.child(
            page::picker("anim-person", person.to_owned()).dropdown_menu(move |menu, _, cx| {
                let v = of.read(cx);
                let all = people_of(v.package(cx));
                let mut menu = menu.scrollable(all.len() > 16);
                for p in all {
                    let (on, view) = (v.person.as_ref() == Some(&p), of.clone());
                    let name = p.name.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(on).on_click(
                        move |_, _, cx| view.update(cx, |v, cx| v.show_person(p.clone(), cx)),
                    ));
                }
                menu
            }),
        );
        for (tool, glyph, name, key) in [
            (Tool::Select, icons::TARGET, "Select", "Q"),
            (Tool::Turn, icons::REFRESH, "Rotate", "R"),
            (Tool::Move, icons::GRIPPER, "Move", "G"),
        ] {
            let b = page::tool(
                format!("anim-{name}"),
                glyph,
                Some(name.into()),
                true,
                v.tool == tool,
            );
            bar = bar.child(
                tip(b, format!("{name} a bone ({key})")).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.with_view(cx, |v, cx| v.set_tool(tool, cx));
                    },
                )),
            );
        }
        let weapon = v.gun.as_ref().map_or("No Weapon", |g| g.name.as_str());
        let of = view.clone();
        let armed = v.gun.is_some() && v.with_weapon;
        bar = bar.child(page::separator()).child(
            page::picker("anim-weapon", weapon.to_owned()).dropdown_menu(move |menu, _, cx| {
                let v = of.read(cx);
                let on = v.gun.as_ref().map(|g| g.name.clone());
                let p = v.package(cx);
                let has = |n: &str| p.models().iter().any(|m| m.name.eq_ignore_ascii_case(n));
                let all = v.tables.iter().flat_map(|t| &t.shared.weapons);
                let names = all.filter(|w| has(&w.model)).map(|w| w.name.clone());
                let names: Vec<_> = std::iter::once(None).chain(names.map(Some)).collect();
                let mut menu = menu.scrollable(names.len() > 16);
                for name in names {
                    let label = name.clone().unwrap_or_else(|| "No Weapon".into());
                    let view = of.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(on == name).on_click(
                        move |_, _, cx| view.update(cx, |v, cx| v.show_weapon(name.as_deref(), cx)),
                    ));
                }
                menu
            }),
        );
        let fire = page::tool(
            "anim-fire",
            icons::DEBUG_START,
            Some("Fire".into()),
            armed,
            false,
        );
        let auto = page::tool(
            "anim-auto",
            icons::DEBUG_CONTINUE,
            None,
            armed,
            v.shots.auto,
        );
        let going = v.shots.auto;
        bar = bar
            .child(tip(fire, "Fire one shot (Enter)").when(armed, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.with_view(cx, |v, cx| v.fire(cx));
                }))
            }))
            .child(tip(auto, "Go on firing").when(armed, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.with_view(cx, |v, cx| v.set_auto(!going, cx));
                }))
            }))
            .child(page::separator())
            .child(self.shows(view));
        let undo = m.session.undo_label().map(str::to_owned);
        let redo = m.session.redo_label().map(str::to_owned);
        for (redoes, of, glyph, what, key) in [
            (false, undo, icons::DISCARD, "Undo", "Ctrl+Z"),
            (true, redo, icons::DEBUG_RESTART, "Redo", "Ctrl+Y"),
        ] {
            let text = match &of {
                Some(l) => format!("{what}: {l} ({key})"),
                None => format!("Nothing to {}", what.to_lowercase()),
            };
            let button = page::tool(format!("anim-{what}"), glyph, None, of.is_some(), false);
            bar = bar.child(tip(button, text).when(of.is_some(), |d| {
                d.on_click(cx.listener(move |this, _, _, cx| this.undo(redoes, cx)))
            }));
        }
        let dirty = !m.dirty.is_empty();
        let save = page::tool("anim-save", icons::SAVE, Some("Save".into()), dirty, false);
        let text = match dirty {
            true => format!("Save {} (Ctrl+S)", m.dirty.join(", ")),
            false => "No unsaved edits".into(),
        };
        let bar = bar.child(tip(save, text).when(dirty, |d| {
            d.on_click(cx.listener(|this, _, _, cx| this.save(cx)))
        }));
        let saved = map.clone();
        let label = super::export::label(map, cx);
        let chosen = view.downgrade();
        let more = page::more("anim-more").dropdown_menu(move |menu, _, _| {
            let (of, map) = (chosen.clone(), saved.clone());
            let item = PopupMenuItem::new(label).on_click(move |_, window, cx| {
                // The character with the clip that is shown.
                let Some(v) = of.upgrade() else { return };
                let v = v.read(cx);
                let clips = v.playing.iter().map(|c| c.name.clone()).collect();
                if let Some(model) = v.person.clone() {
                    super::export::ask(&map, model, clips, window, cx);
                }
            });
            super::package_items(menu.item(item).separator(), &saved)
        });
        let bar = bar.child(more);
        Some(bar.into_any_element())
    }

    fn shows(&self, view: &Entity<AnimView>) -> impl IntoElement + use<> {
        let view = view.clone();
        page::picker("anim-shows", "View").dropdown_menu(move |mut menu, _, cx| {
            type Do = Box<dyn Fn(&mut AnimView, &mut Context<AnimView>)>;
            let item = |name: String, on: bool, f: Do| {
                let view = view.clone();
                PopupMenuItem::new(name)
                    .checked(on)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| {
                            f(v, cx);
                            v.redraw(cx);
                        })
                    })
            };
            let v = view.read(cx);
            for (to, name) in Shading::ALL {
                let on = v.shading == to;
                menu = menu.item(item(name.into(), on, Box::new(move |v, _| v.shading = to)));
            }
            menu = menu.separator();
            for (to, name) in Light::ALL {
                let (name, on) = (format!("{name} Light"), v.light == to);
                menu = menu.item(item(name, on, Box::new(move |v, _| v.light = to)));
            }
            menu = screen::background_items(menu, cx);
            menu = menu.separator();
            type Of = fn(&mut AnimView) -> &mut bool;
            let parts: [(&str, bool, Of); 4] = [
                ("Character", v.with_mesh, |v| &mut v.with_mesh),
                ("Skeleton", v.with_bones, |v| &mut v.with_bones),
                ("Gear", v.with_gear, |v| &mut v.with_gear),
                ("Weapon", v.with_weapon, |v| &mut v.with_weapon),
            ];
            for (name, on, of) in parts {
                let f = move |v: &mut AnimView, cx: &mut Context<AnimView>| {
                    *of(v) = !on;
                    if !v.with_weapon {
                        v.set_auto(false, cx);
                    }
                };
                menu = menu.item(item(name.into(), on, Box::new(f)));
            }
            menu = menu.separator();
            for (name, yaw) in [
                ("From the Front", 180.),
                ("From the Back", 0.),
                ("From the Left", 90.),
                ("From the Right", 270.),
                ("From the Side (F: all of it)", 205.),
            ] {
                let f = move |v: &mut AnimView, cx: &mut Context<AnimView>| {
                    let pitch = if yaw == 205. { -10. } else { 0. };
                    v.look_from(yaw, pitch, cx)
                };
                menu = menu.item(item(name.into(), false, Box::new(f)));
            }
            menu
        })
    }

    // ── The time ─────────────────────────────────────────────────────────────

    fn time_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, view) = self.open.as_ref()?;
        let v = view.read(cx);
        let clip = v.playing.as_ref()?;
        let (long, last, frame) = (v.seconds().max(1e-6), v.samples().max(2) - 1, v.frame());
        let button = |id: &'static str, glyph, about: &'static str| {
            tip(page::tool(id, glyph, None, true, false), about)
        };
        let step = |by: i64| {
            cx.listener(move |this, _: &gpui_kit::ClickEvent, _, cx| {
                this.with_view(cx, |v, cx| v.set_frame(v.frame() as i64 + by, cx));
            })
        };
        let runs = v.runs;
        let (glyph, about) = match runs {
            true => (icons::DEBUG_PAUSE, "Pause (Space)"),
            false => (icons::PLAY, "Play (Space)"),
        };
        let marks = clip.cues.iter().enumerate().map(|(i, c)| {
            let time = c.time;
            let text = format!("{:.2} s: {}{}", c.time, c.effect, what_it_does(c));
            tip(
                div()
                    .id(("anim-cue", i))
                    .absolute()
                    .left(relative((time / long).clamp(0., 1.)))
                    .ml(px(-3.))
                    .top(px(0.))
                    .w(px(6.))
                    .h(px(8.))
                    .rounded(px(2.))
                    .cursor_pointer()
                    .bg(rgb(0xE8963A)),
                text,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.with_view(cx, |v, cx| {
                        v.runs = false;
                        v.set_time(time, cx)
                    });
                }),
            )
        });
        let marks: Vec<_> = marks.collect();
        let line = self.line.clone();
        let track = div()
            .id("anim-time")
            .debug_selector(|| "anim-time".into())
            .relative()
            .flex_1()
            .min_w(px(80.))
            .h(px(22.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui_kit::MouseDownEvent, _, cx| {
                    this.scrubs = true;
                    this.scrub(e.position.x, cx);
                    cx.notify();
                }),
            )
            .child(
                canvas(move |b, _, _| line.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .w_full()
                    .h(px(3.))
                    .rounded(px(2.))
                    .bg(theme::widget_border()),
            )
            .child(
                div()
                    .absolute()
                    .left(relative((v.time / long).clamp(0., 1.)))
                    .ml(px(-5.))
                    .top(px(8.5))
                    .size(px(10.))
                    .rounded(px(5.))
                    .bg(theme::focus_border()),
            )
            .children(marks);
        let speed = v.speed;
        let of = view.clone();
        let looped = view.clone();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(4.))
                .border_t_1()
                .border_color(theme::widget_border())
                .child(
                    button("anim-back", icons::CHEVRON_LEFT, "The frame before (,)")
                        .on_click(step(-1)),
                )
                .child(button("anim-play", glyph, about).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.with_view(cx, |v, cx| v.play(!runs, cx));
                    },
                )))
                .child(
                    button("anim-on", icons::CHEVRON_RIGHT, "The next frame (.)").on_click(step(1)),
                )
                .child(track)
                .child(
                    page::muted(format!(
                        "{frame} / {last} · {:.2} s of {:.2}",
                        v.time,
                        v.seconds()
                    ))
                    .w(px(150.))
                    .flex_none()
                    .text_size(px(12.)),
                )
                .child(
                    page::picker("anim-speed", format!("{speed}×")).dropdown_menu(
                        move |mut menu, _, _| {
                            for to in SPEEDS {
                                let view = of.clone();
                                let item =
                                    PopupMenuItem::new(format!("{to}×")).checked(to == speed);
                                menu = menu.item(item.on_click(move |_, _, cx| {
                                    view.update(cx, |v, cx| {
                                        v.speed = to;
                                        cx.notify();
                                    })
                                }));
                            }
                            menu
                        },
                    ),
                )
                .child(tick("anim-loop", "Loop", v.looped, move |on, _, cx| {
                    looped.update(cx, |v, cx| {
                        v.looped = on;
                        cx.notify();
                    })
                }))
                .into_any_element(),
        )
    }

    fn scrub(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(b) = self.line.get() else { return };
        let part = (f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.)).clamp(0., 1.);
        self.with_view(cx, |v, cx| {
            let last = v.samples().saturating_sub(1) as f32;
            v.set_frame((part * last).round() as i64, cx);
        });
    }

    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, view)) = self.open.clone() else {
            return;
        };
        let v = view.read(cx);
        let p = v.package(cx);
        let gear = v
            .tables
            .as_ref()
            .map(|t| map_editor::stage::wardrobe(p, &t.shared, &v.effects));
        let mut all = gear.unwrap_or_default();
        let bone = v.bone.clone().unwrap_or_else(|| "rhand".into());
        let known = all.len();
        let people = people_of(p);
        for m in p.models().iter().map(Named::of) {
            if !people.contains(&m) {
                all.push(map_editor::stage::Worn {
                    name: m.name.clone(),
                    model: [m.archive, m.name],
                    bone: bone.clone(),
                    place: [0.; 3],
                    turn: [0.; 3],
                    on: true,
                    hidden: false,
                });
            }
        }
        let lines = all.iter().enumerate().map(|(i, w)| {
            let of = if i < known {
                "gear"
            } else {
                w.model[0].as_str()
            };
            (w.name.clone(), format!("{of}, on {}", w.bone))
        });
        let weak = cx.entity().downgrade();
        let title = "What to put on it while this clip plays";
        super::choose(title, lines.collect(), window, cx, move |i, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                let worn = all[i].clone();
                this.mount = this.with_view(cx, |v, cx| {
                    v.attach(worn, cx);
                    v.mounts.len().saturating_sub(1)
                });
            });
        });
    }

    fn key(&mut self, e: &gpui_kit::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        match (k.modifiers.control, k.key.as_str()) {
            (true, "z") if !k.modifiers.shift => self.undo(false, cx),
            (true, "y" | "z") => self.undo(true, cx),
            (true, "d") => self.copy_clip(window, cx),
            (false, "f2") => self.rename_clip(window, cx),
            (false, "delete") => self.delete_clip(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// What an effect of a clip shows and hides, to be put behind its name.
pub fn what_it_does(c: &map_editor::people::Cue) -> String {
    let list = |what: &str, l: &[String]| match l {
        [] => String::new(),
        l => format!(" · {what} {}", l.join(", ")),
    };
    list("shows", &c.shows) + &list("hides", &c.hides)
}

impl Focusable for AnimPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.open {
            Some((_, view)) => view.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Render for AnimPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = screen::page_focus(&self.focus, self.focus_handle(cx), window, cx);
        let root = div()
            .track_focus(&focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.));
        let Some((_, view)) = self.open.clone() else {
            let text = match &self.problem {
                Some(p) => p.clone(),
                None => format!("Opening {}…", self.path.display()),
            };
            return root.child(page::empty(icons::PLAY_CIRCLE, text, None));
        };
        let sizing = self.sizing.is_some();
        let sash = parts::page_sash(
            "clip-list-sash",
            true,
            sizing,
            cx.listener(|this, e: &gpui_kit::MouseDownEvent, _, cx| {
                if e.click_count == 2 {
                    this.list_width = LIST_WIDTH;
                    storage::set(LIST_KEY, LIST_WIDTH);
                } else {
                    this.sizing = Some((e.position.x.into(), this.list_width));
                }
                cx.notify();
            }),
        );
        root.children(self.toolbar(cx)).child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .when(sizing, |d| {
                    d.on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        let Some((from, width)) = this.sizing else {
                            return;
                        };
                        if e.pressed_button != Some(MouseButton::Left) {
                            this.sizing = None;
                            storage::set(LIST_KEY, this.list_width);
                        } else {
                            let x: f32 = e.position.x.into();
                            this.list_width = (width + x - from).clamp(160., 600.);
                        }
                        cx.notify();
                    }))
                })
                .when(self.scrubs, |d| {
                    // Wherever the mouse goes until it is let go.
                    d.on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if e.pressed_button == Some(MouseButton::Left) {
                            this.scrub(e.position.x, cx);
                        } else {
                            this.scrubs = false;
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.scrubs = false;
                            cx.notify();
                        }),
                    )
                })
                .children(self.list(cx))
                .child(sash)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .on_key_down(cx.listener(Self::key))
                        .child(div().flex_1().min_h_0().child(view))
                        .children(self.time_line(cx)),
                )
                .children(self.side(window, cx)),
        )
    }
}
