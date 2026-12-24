//! The Map Editor's page: the tools across the top, what the map places, its models and its problems on the left, the
//! map in 3D, and what is selected on the right.

use std::{path::PathBuf, rc::Rc};

use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, MouseMoveEvent, ParentElement, PathPromptOptions, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder,
    px, rgb, uniform_list,
};
use map_editor::{
    gizmo::Tool,
    render::{Light, Shading},
    scene::{Layer, Scene, Target},
    zipper::geo::At,
};
use serde_json::{Value, json};

use super::{
    fields::Fields,
    maps::{self, Map},
    minimap::Minimap,
    screen::{self, Viewed},
    things::{Pick, Pivot, Placing, Snap},
    viewport::{CHANNEL, Go, Mode, Viewport},
};
use crate::{
    base::{
        icons::{self, Glyph, icon},
        storage,
    },
    platform::{configuration, dialogs, notifications},
    theme,
    workbench::{page, parts, quick_input},
};

const ERROR: u32 = 0xf48771;
const WARNING: u32 = 0xcca700;
const LIST_KEY: &str = "mapEditor.listWidth";
const LIST_WIDTH: f32 = 270.;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Placed,
    Models,
    Problems,
}

/// A row of the list on the left.
#[derive(Clone)]
struct Row {
    icon: Glyph,
    color: Option<u32>,
    text: SharedString,
    detail: SharedString,
    goes: Goes,
}

#[derive(Clone, PartialEq)]
enum Goes {
    Nowhere,
    To(Pick),
    /// Picks the model up, to place it.
    Place(String),
}

/// The panels on the right.
#[derive(Clone, Copy, PartialEq)]
pub enum Beside {
    Item,
    Place,
    Actions,
    Mission,
    History,
}

pub struct MapPage {
    path: PathBuf,
    focus: FocusHandle,
    pub open: Option<(Entity<Map>, Entity<Viewport>)>,
    problem: Option<String>,
    tab: Tab,
    query: Entity<InputState>,
    rows: Rc<Vec<Row>>,
    /// The row that was clicked last, which a Shift+click goes on from.
    from: Option<usize>,
    /// What the list was last scrolled to, or had no row for.
    revealed: Option<Pick>,
    /// What the rows were made of.
    rows_of: Option<(u64, Tab, String)>,
    list: UniformListScrollHandle,
    pub fields: Fields,
    pub beside: Beside,
    /// The prefabs there are, once they were listed.
    pub prefabs: Option<Value>,
    /// The row of the action that is open, and what was selected when it was last looked for.
    pub action: Option<usize>,
    pub acted: Option<Pick>,
    /// What is open of the mission.
    pub unfolded: Option<String>,
    minimap: Entity<Minimap>,
    mode: Mode,
    list_width: f32,
    sizing: Option<(f32, f32)>,
    watching: Vec<Subscription>,
}

impl MapPage {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let watching = vec![cx.subscribe(&query, |_, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        })];
        cx.on_release(|this, cx| {
            if let Some((map, _)) = this.open.take() {
                map.update(cx, |m, _| m.pages -= 1);
                // Closing asked about unsaved edits already.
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
            tab: Tab::Placed,
            query,
            rows: Rc::default(),
            from: None,
            revealed: None,
            rows_of: None,
            list: UniformListScrollHandle::new(),
            fields: Fields::default(),
            beside: Beside::Item,
            prefabs: None,
            action: None,
            acted: None,
            unfolded: None,
            minimap: cx.new(Minimap::new),
            mode: Mode::Select,
            list_width: storage::get_f32(LIST_KEY, LIST_WIDTH),
            sizing: None,
            watching,
        }
    }

    fn opened(&mut self, map: Result<Entity<Map>, String>, cx: &mut Context<Self>) {
        match map {
            Ok(map) => {
                map.update(cx, |m, _| m.pages += 1);
                let view = cx.new(|cx| Viewport::new(map.clone(), cx));
                self.watching.push(cx.observe(&map, |_, _, cx| cx.notify()));
                self.watching.push(cx.observe(&view, |this, view, cx| {
                    let drawn = view.read(cx).mode.clone();
                    // What is about to be placed is set beside.
                    if drawn != this.mode {
                        if matches!(drawn, Mode::Place(_) | Mode::Brush(_)) {
                            this.beside = Beside::Place;
                        } else if this.beside == Beside::Place {
                            this.beside = Beside::Item;
                        }
                        this.mode = drawn;
                    }
                    cx.notify();
                }));
                self.watching
                    .push(cx.subscribe(&view, |this, view, go, cx| {
                        match go {
                            Go::Action(row) => {
                                this.action = Some(*row);
                                // It is this one that is open, not that of what is selected.
                                this.acted = view.read(cx).selected.last().cloned();
                                this.beside = Beside::Actions;
                            }
                            Go::Mission(name) => {
                                this.unfolded = Some(name.clone());
                                this.beside = Beside::Mission;
                            }
                        }
                        cx.notify();
                    }));
                self.minimap.update(cx, |m, cx| m.watch(&map, &view, cx));
                self.open = Some((map, view));
            }
            Err(e) => self.problem = Some(e),
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn minimap(&self) -> Entity<Minimap> {
        self.minimap.clone()
    }

    #[cfg(test)]
    pub fn view(&self) -> Option<Entity<Viewport>> {
        self.open.as_ref().map(|(_, v)| v.clone())
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.open
            .as_ref()
            .is_some_and(|(m, _)| !m.read(cx).dirty.is_empty())
    }

    /// Writes the edits over the map's own file.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some((map, _)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| m.save(None, cx))
        {
            notifications::error(cx, e, CHANNEL);
        }
        cx.notify();
    }

    /// The keys that are the page's; the 3D view has its own.
    fn key_down(
        &mut self,
        e: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (m, Some((_, view))) = (&e.keystroke.modifiers, self.open.clone()) else {
            return;
        };
        if m.modified() || !view.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        match e.keystroke.key.as_str() {
            "n" => self.minimap.update(cx, |m, cx| m.toggle(cx)),
            // The model of the panel, or of what is selected.
            key @ ("p" | "b") => {
                let v = view.read(cx);
                let model = match (&v.mode, v.selected.last()) {
                    (Mode::Place(Placing::Model(m)) | Mode::Brush(m), _) => Some(m.clone()),
                    (_, Some(Pick::Placed { model, .. })) => Some(model.clone()),
                    _ => None,
                };
                let Some(model) = model else {
                    self.tab = Tab::Models;
                    self.beside = Beside::Place;
                    return cx.notify();
                };
                let to = match key {
                    "p" => Mode::Place(Placing::Model(model)),
                    _ => Mode::Brush(model),
                };
                view.update(cx, |v, cx| v.set_mode(to, cx));
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn save_pack(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((map, _)) = self.open.clone() else {
            return;
        };
        let ask = move |name: String, _: &mut Window, cx: &mut App| {
            let map = map.clone();
            let picked = dialogs::prompt_for_paths(
                cx,
                PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Save the Pack Here".into()),
                },
            );
            cx.spawn(async move |cx| {
                let Ok(Ok(Some(dirs))) = picked.await else {
                    return;
                };
                let Some(dir) = dirs.first() else { return };
                cx.update(|cx| {
                    let card = configuration::get_string(cx, "mapEditor.folderCard");
                    let card =
                        Some(PathBuf::from(card.trim())).filter(|c| !c.as_os_str().is_empty());
                    let written = map.read(cx).session.save_pack(&name, dir, card.as_deref());
                    match written {
                        Ok(files) => {
                            let files: Vec<_> =
                                files.iter().map(|f| f.display().to_string()).collect();
                            notifications::info(cx, format!("Wrote {}.", files.join(", ")));
                        }
                        Err(e) => notifications::error(cx, e, CHANNEL),
                    }
                });
            })
            .detach();
        };
        let about = "The pack's name: m and up to 6 letters and digits (mfrst)";
        quick_input::prompt(about, ask, window, cx);
    }

    fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        if let Some((map, _)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| if redo { m.redo(cx) } else { m.undo(cx) })
        {
            notifications::info(cx, e);
        }
    }

    fn with_view(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Viewport, &mut Context<Viewport>),
    ) {
        if let Some((_, view)) = &self.open {
            view.update(cx, f);
        }
    }

    // ── The list ─────────────────────────────────────────────────────────────

    fn make_rows(&self, m: &Map, words: &str) -> Vec<Row> {
        let mut rows = Vec::new();
        match (self.tab, &m.scene) {
            (Tab::Placed, Some(scene)) => {
                for (n, i) in scene.instances.iter().enumerate() {
                    let layer = Layer::of(i);
                    if matches!(layer, Layer::World | Layer::Sky) {
                        continue;
                    }
                    let clutter = layer == Layer::Clutter;
                    rows.push(Row {
                        icon: if clutter {
                            icons::SYMBOL_MISC
                        } else {
                            icons::PACKAGE
                        },
                        color: (!i.resolved).then_some(WARNING),
                        text: i.name.clone().into(),
                        detail: if i.name == i.model {
                            "".into()
                        } else {
                            i.model.clone().into()
                        },
                        goes: Pick::of(scene, Target::Instance(n)).map_or(Goes::Nowhere, Goes::To),
                    });
                }
                for p in &scene.points {
                    rows.push(Row {
                        icon: icons::TARGET,
                        color: None,
                        text: p.name.clone().into(),
                        detail: p.kind.name().into(),
                        goes: Goes::To(Pick::Point(p.name.clone())),
                    });
                }
            }
            (Tab::Placed, None) => {}
            (Tab::Models, _) => {
                for model in m.session.package.models() {
                    let kind = model.kind.name();
                    let placed = matches!(kind, "prop" | "library");
                    rows.push(Row {
                        icon: icons::LAYERS,
                        color: None,
                        text: model.name.clone().into(),
                        detail: kind.into(),
                        goes: if placed {
                            Goes::Place(model.name.clone())
                        } else {
                            Goes::Nowhere
                        },
                    });
                }
            }
            (Tab::Problems, scene) => {
                let found = m.session.validate(None);
                let layout = m.notes.iter().flat_map(|n| &n.layout);
                let found = found["problems"].as_array().into_iter().flatten();
                for p in found.chain(layout) {
                    rows.push(problem_row(p, scene.as_deref()));
                }
            }
        }
        rows.retain(|r| {
            let text = format!("{} {}", r.text, r.detail).to_lowercase();
            words.split_whitespace().all(|w| text.contains(w))
        });
        rows
    }

    fn list(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view) = self.open.clone()?;
        let words = self.query.read(cx).value().to_lowercase();
        let m = map.read(cx);
        // The list follows the scene, which is a moment behind an edit.
        if m.is_current() {
            let of = (m.session.revision, self.tab, words);
            if self.rows_of.as_ref() != Some(&of) {
                self.rows = Rc::new(self.make_rows(m, &of.2));
                self.rows_of = Some(of);
                self.from = None;
            }
            // What is selected on the map is found in the list.
            let last = view.read(cx).selected.last();
            if self.revealed.as_ref() != last {
                self.revealed = last.cloned();
                let is = |r: &Row| matches!(&r.goes, Goes::To(p) if Some(p) == last);
                if self.tab == Tab::Placed
                    && let Some(i) = self.rows.iter().position(is)
                {
                    self.list.scroll_to_item(i, ScrollStrategy::Center);
                }
            }
        }
        let on: Vec<Goes> = {
            let v = view.read(cx);
            match &v.mode {
                Mode::Place(Placing::Model(m)) | Mode::Brush(m) => vec![Goes::Place(m.clone())],
                _ => v.selected.iter().cloned().map(Goes::To).collect(),
            }
        };
        let tab = |this: &Self, tab: Tab, label: &'static str| {
            let on = this.tab == tab;
            div()
                .id(label)
                .px(px(8.))
                .py(px(4.))
                .cursor_pointer()
                .border_b_1()
                .border_color(if on {
                    theme::focus_border()
                } else {
                    gpui_kit::rgba(0)
                })
                .text_color(if on {
                    theme::panel_title_active_fg()
                } else {
                    theme::panel_title_inactive_fg()
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    this.list.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }))
        };
        let tabs = div()
            .flex()
            .px(px(6.))
            .child(tab(self, Tab::Placed, "Placed"))
            .child(tab(self, Tab::Models, "Models"))
            .child(tab(self, Tab::Problems, "Problems"));
        let (rows, weak) = (self.rows.clone(), cx.entity().downgrade());
        let empty = rows.is_empty().then(|| {
            let text = match self.tab {
                Tab::Problems if self.query.read(cx).value().is_empty() => "Nothing is wrong.",
                _ => "Nothing matches.",
            };
            div().p(px(12.)).child(page::muted(text))
        });
        let list = uniform_list("map-list", rows.len(), move |range, _, _| {
            range
                .map(|i| {
                    let row = rows[i].clone();
                    let selected = row.goes != Goes::Nowhere && on.contains(&row.goes);
                    let (weak, goes) = (weak.clone(), row.goes);
                    let whole = row.text.clone();
                    div()
                        .id(("map-row", i))
                        .debug_selector(|| format!("map-row-{i}"))
                        .h(px(22.))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::list_hover()))
                        .when(selected, |d| d.bg(theme::list_active_selection()))
                        .child(
                            icon(row.icon, px(14.))
                                .when_some(row.color, |i, c| i.text_color(rgb(c))),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(row.text))
                        .child(page::muted(row.detail).flex_none().text_size(px(11.)))
                        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
                        .on_click(move |e, window, cx| {
                            let twice = e.click_count() == 2;
                            let m = e.modifiers();
                            let (range, more) = (m.shift, m.control);
                            let _ = weak.update(cx, |this, cx| {
                                match this.from.filter(|_| range) {
                                    Some(from) => this.go_through(from, i, more, cx),
                                    None => {
                                        this.from = Some(i);
                                        this.go(goes.clone(), twice, more || range, cx);
                                    }
                                }
                                // The keys work on what was picked.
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
                .child(tabs)
                .child(
                    div()
                        .px(px(8.))
                        .child(Input::new(&self.query).small().cleanable(true)),
                )
                .children(empty)
                .child(list)
                .into_any_element(),
        )
    }

    /// Selects the things of the rows from one to another, beside what is selected when `more`.
    fn go_through(&mut self, from: usize, to: usize, more: bool, cx: &mut Context<Self>) {
        let rows = self.rows.clone();
        let rows = rows.get(from.min(to)..=from.max(to)).unwrap_or_default();
        self.with_view(cx, |v, cx| {
            let mut picks = if more { v.selected.clone() } else { Vec::new() };
            for r in rows {
                if let Goes::To(p) = &r.goes
                    && (!more || !picks.contains(p))
                {
                    picks.push(p.clone());
                }
            }
            v.set_mode(Mode::Select, cx);
            v.select(picks, cx);
        });
    }

    /// A row was clicked: selects its thing (twice: goes to it), or picks its model up.
    fn go(&mut self, goes: Goes, twice: bool, more: bool, cx: &mut Context<Self>) {
        self.with_view(cx, |v, cx| match goes {
            Goes::Nowhere => {}
            Goes::To(pick) => {
                v.set_mode(Mode::Select, cx);
                match more {
                    true => v.toggle(pick, cx),
                    false => v.select(vec![pick], cx),
                }
                if twice {
                    v.frame_selected(cx);
                }
            }
            Goes::Place(model) => {
                let on = Mode::Place(Placing::Model(model));
                let to = if v.mode == on && !twice {
                    Mode::Select
                } else {
                    on
                };
                v.set_mode(to, cx);
                v.select(Vec::new(), cx);
            }
        });
    }

    // ── The tools ────────────────────────────────────────────────────────────

    fn toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view) = self.open.as_ref()?;
        let (m, v) = (map.read(cx), view.read(cx));
        let tools = [
            (Tool::Select, icons::TARGET, "Select", "1"),
            (Tool::Move, icons::GRIPPER, "Move", "2"),
            (Tool::Turn, icons::REFRESH, "Rotate", "3"),
            (Tool::Scale, icons::SCREEN_FULL, "Scale", "4"),
        ];
        let tip = |d: gpui_kit::Stateful<gpui_kit::Div>, text: String| {
            d.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        };
        let mut bar = page::toolbar();
        let guest = m.session.package.guest.as_ref();
        let places = guest.map(|g| g.places()).unwrap_or_default();
        if places.len() > 1 {
            let now = guest.and_then(|g| g.place()).unwrap_or_default().to_owned();
            let map = map.clone();
            let picker = page::picker("map-place", now.clone());
            bar = bar
                .child(picker.dropdown_menu(move |mut menu, _, _| {
                    for p in &places {
                        let (map, id) = (map.clone(), p.id.clone());
                        let item = PopupMenuItem::new(format!("{}   {}", p.id, p.about));
                        menu = menu.item(item.checked(p.id == now).on_click(move |_, _, cx| {
                            if let Err(e) = map.update(cx, |m, cx| m.go(&id, cx)) {
                                notifications::error(cx, e, CHANNEL);
                            }
                        }));
                    }
                    menu.scrollable(true)
                }))
                .child(page::separator());
        }
        for (tool, glyph, name, key) in tools {
            let on = v.tool == tool && v.mode == Mode::Select;
            let button = page::tool(
                format!("map-tool-{name}"),
                glyph,
                Some(name.into()),
                true,
                on,
            );
            bar = bar.child(
                tip(button, format!("{name} ({key}). Hold Ctrl for steps.")).on_click(cx.listener(
                    move |this, _, _, cx| this.with_view(cx, |v, cx| v.set_tool(tool, cx)),
                )),
            );
        }
        let measuring = matches!(v.mode, Mode::Measure(_));
        let measure = page::tool("map-measure", icons::ARROW_SWAP, None, true, measuring);
        bar = bar.child(
            tip(measure, "Measure between two places (M)".into()).on_click(cx.listener(
                move |this, _, _, cx| {
                    let to = if measuring {
                        Mode::Select
                    } else {
                        Mode::Measure(Vec::new())
                    };
                    this.with_view(cx, |v, cx| v.set_mode(to, cx))
                },
            )),
        );
        bar = bar.child(self.snaps(view, cx));
        let undo = m.session.undo_label().map(str::to_owned);
        let redo = m.session.redo_label().map(str::to_owned);
        let any = !v.selected.is_empty();
        let button = |id: &'static str, glyph, enabled, text: String| {
            tip(page::tool(id, glyph, None, enabled, false), text)
        };
        let label = |what: &str, of: &Option<String>, key: &str| match of {
            Some(l) => format!("{what}: {l} ({key})"),
            None => format!("Nothing to {}", what.to_lowercase()),
        };
        bar = bar
            .child(page::separator())
            .child(
                button(
                    "map-undo",
                    icons::DISCARD,
                    undo.is_some(),
                    label("Undo", &undo, "Ctrl+Z"),
                )
                .when(undo.is_some(), |d| {
                    d.on_click(cx.listener(|this, _, _, cx| this.undo(false, cx)))
                }),
            )
            .child(
                button(
                    "map-redo",
                    icons::DEBUG_RESTART,
                    redo.is_some(),
                    label("Redo", &redo, "Ctrl+Y"),
                )
                .when(redo.is_some(), |d| {
                    d.on_click(cx.listener(|this, _, _, cx| this.undo(true, cx)))
                }),
            )
            .child(page::separator())
            .child(
                button("map-copy", icons::COPY, any, "Duplicate (Ctrl+D)".into()).when(any, |d| {
                    d.on_click(
                        cx.listener(|this, _, _, cx| this.with_view(cx, |v, cx| v.duplicate(cx))),
                    )
                }),
            )
            .child(
                button("map-delete", icons::TRASH, any, "Delete (Del)".into()).when(any, |d| {
                    d.on_click(
                        cx.listener(|this, _, _, cx| this.with_view(cx, |v, cx| v.delete(cx))),
                    )
                }),
            )
            .child(
                button(
                    "map-frame",
                    icons::SEARCH,
                    true,
                    "Go to the selection, or show all (F)".into(),
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.with_view(cx, |v, cx| v.frame_selected(cx))),
                ),
            )
            .child(page::separator());
        let dirty = !m.dirty.is_empty();
        let save = page::tool("map-save", icons::SAVE, Some("Save".into()), dirty, false);
        let text = if dirty {
            format!("Save {} (Ctrl+S)", m.dirty.join(", "))
        } else {
            "No unsaved edits".into()
        };
        let (weak, saved) = (cx.entity().downgrade(), map.clone());
        bar = bar
            .child(self.shows(view, cx))
            .child(tip(save, text).when(dirty, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.save(cx)))
            }))
            .child(
                tip(
                    page::tool("map-models", icons::LAYERS, None, true, false),
                    "Edit the package's models and textures".into(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let path = this.path.clone();
                    super::show_models(&path, None, window, cx);
                })),
            )
            .child(
                tip(
                    page::tool("map-clips", icons::PLAY_CIRCLE, None, true, false),
                    "Play and edit the characters' animations".into(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let path = this.path.clone();
                    super::show_clips(&path, None, window, cx);
                })),
            )
            .child(page::more("map-more").dropdown_menu(move |menu, _, _| {
                let pack = weak.clone();
                super::package_items(menu, &saved).item(
                    PopupMenuItem::new("Save as Memory Card Pack…").on_click(
                        move |_, window, cx| {
                            let _ = pack.update(cx, |this, cx| this.save_pack(window, cx));
                        },
                    ),
                )
            }));
        Some(bar.into_any_element())
    }
}

impl MapPage {
    /// What a drag keeps to and turns about.
    fn snaps(&self, view: &Entity<Viewport>, cx: &App) -> impl IntoElement + use<> {
        let view = view.clone();
        let on = match view.read(cx).snap {
            Snap::Off => "Free",
            Snap::Grid => "Grid",
            Snap::Surface => "Surface",
            Snap::Corner => "Corners",
        };
        page::picker("map-snap", format!("Snap: {on}")).dropdown_menu(move |mut menu, _, cx| {
            let v = view.read(cx);
            let (snap, grid, angle, pivot, local) = (v.snap, v.grid, v.angle, v.pivoting, v.local);
            let item = |name: String, on: bool, f: Box<dyn Fn(&mut Viewport)>| {
                let view = view.clone();
                PopupMenuItem::new(name)
                    .checked(on)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| {
                            f(v);
                            v.remember();
                            v.redraw(cx);
                        })
                    })
            };
            for (to, name) in [
                (Snap::Off, "Free"),
                (Snap::Grid, "To the Grid"),
                (Snap::Surface, "To the Surface Under It"),
                (Snap::Corner, "To the Nearest Corner"),
            ] {
                menu = menu.item(item(
                    name.into(),
                    snap == to,
                    Box::new(move |v| v.snap = to),
                ));
            }
            menu = menu.separator();
            for by in [1., 2., 4., 8., 16., 32.] {
                let name = format!("Grid of {by}");
                menu = menu.item(item(name, grid == by, Box::new(move |v| v.grid = by)));
            }
            menu = menu.separator();
            for by in [5., 15., 45., 90.] {
                let name = format!("Turns of {by} Degrees");
                menu = menu.item(item(name, angle == by, Box::new(move |v| v.angle = by)));
            }
            menu = menu.separator();
            for (to, name) in [
                (Pivot::Middle, "About the Middle"),
                (Pivot::Own, "Each About Itself"),
                (Pivot::First, "About the First"),
            ] {
                menu = menu.item(item(
                    name.into(),
                    pivot == to,
                    Box::new(move |v| v.pivoting = to),
                ));
            }
            menu.separator().item(item(
                "Along Its Own Axes".into(),
                local,
                Box::new(move |v| v.local = !local),
            ))
        })
    }

    /// What is drawn, how, and from where.
    fn shows(&self, view: &Entity<Viewport>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (view, minimap) = (view.clone(), self.minimap.clone());
        let map = self.path.display().to_string();
        let weak = cx.entity().downgrade();
        page::picker("map-layers", "View").dropdown_menu(move |mut menu, window, cx| {
            type Do = Box<dyn Fn(&mut Viewport, &mut Context<Viewport>)>;
            let item = |name: String, on: bool, f: Do| {
                let view = view.clone();
                PopupMenuItem::new(name)
                    .checked(on)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| {
                            f(v, cx);
                            v.remember();
                            v.redraw(cx);
                        })
                    })
            };
            let v = view.read(cx);
            for layer in Layer::ALL {
                let on = !v.hidden.contains(&layer);
                menu = menu.item(item(
                    layer.name().into(),
                    on,
                    Box::new(move |v, cx| v.toggle_layer(layer, cx)),
                ));
            }
            let marks = v.marks;
            menu = menu.item(item(
                "Marks of Actions and Objectives".into(),
                marks,
                Box::new(move |v, _| v.marks = !marks),
            ));
            type Of = fn(&mut Viewport) -> &mut bool;
            let has = |region: bool| {
                let notes = v.map.read(cx).notes.as_ref();
                notes.is_some_and(|n| n.outlines.iter().any(|o| o.is_region == region))
            };
            let outlines: [(&str, bool, bool, Of); 2] = [
                ("Paths", has(false), v.paths, |v| &mut v.paths),
                ("Regions", has(true), v.regions, |v| &mut v.regions),
            ];
            for (name, _, on, of) in outlines.into_iter().filter(|o| o.1) {
                menu = menu.item(item(name.into(), on, Box::new(move |v, _| *of(v) = !on)));
            }
            let crowd: [(&str, bool, Of); 3] = [
                ("Characters at Their Starts", v.people, |v| &mut v.people),
                ("Character Gear", v.gear, |v| &mut v.gear),
                ("Character Weapons", v.weapons, |v| &mut v.weapons),
            ];
            for (name, on, of) in crowd {
                menu = menu.item(item(name.into(), on, Box::new(move |v, _| *of(v) = !on)));
            }
            let round = minimap.clone();
            menu = menu.item(
                PopupMenuItem::new("Minimap (N)")
                    .checked(minimap.read(cx).on)
                    .on_click(move |_, _, cx| {
                        round.update(cx, |m, cx| m.toggle(cx));
                    }),
            );
            let round = minimap.clone();
            menu = menu.item(
                PopupMenuItem::new("Minimap with North Up")
                    .checked(minimap.read(cx).north_up)
                    .on_click(move |_, _, cx| {
                        round.update(cx, |m, cx| m.turn_north_up(cx));
                    }),
            );
            let (shading, light, locked, walking) =
                (v.shading, v.light, v.locked.clone(), v.walking);
            let hidden = v.unseen.len();
            menu = menu.separator();
            for (to, name) in Shading::ALL {
                menu = menu.item(item(
                    name.into(),
                    shading == to,
                    Box::new(move |v, _| v.shading = to),
                ));
            }
            menu = menu.separator();
            for (to, name) in Light::ALL {
                menu = menu.item(item(
                    format!("{name} Light"),
                    light == to,
                    Box::new(move |v, _| v.light = to),
                ));
            }
            menu = screen::background_items(menu, cx);
            let hour = v
                .map
                .read(cx)
                .session
                .package
                .guest
                .as_ref()
                .and_then(|g| g.hour());
            if let Some(now) = hour {
                let map = v.map.clone();
                menu = menu.separator();
                menu = menu.submenu("Time of Day", window, cx, move |mut menu, _, _| {
                    for hour in 0..24 {
                        let map = map.clone();
                        let item = PopupMenuItem::new(format!("{hour}:00")).checked(hour == now);
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            if let Err(e) = map.update(cx, |m, cx| m.set_hour(hour, cx)) {
                                notifications::error(cx, e, CHANNEL);
                            }
                        }));
                    }
                    menu.scrollable(true)
                });
            }
            menu = menu.separator();
            menu = menu.submenu("Lock", window, cx, {
                let view = view.clone();
                move |mut menu, _, _| {
                    for layer in [Layer::Props, Layer::Clutter, Layer::Points] {
                        let (view, on) = (view.clone(), locked.contains(&layer));
                        menu = menu.item(PopupMenuItem::new(layer.name()).checked(on).on_click(
                            move |_, _, cx| {
                                view.update(cx, |v, cx| {
                                    match on {
                                        true => v.locked.retain(|l| *l != layer),
                                        false => v.locked.push(layer),
                                    }
                                    cx.notify();
                                })
                            },
                        ));
                    }
                    menu
                }
            });
            menu = menu.submenu("Look From", window, cx, {
                let view = view.clone();
                move |mut menu, _, _| {
                    for (name, yaw, pitch) in [
                        ("Above", 0., -89.),
                        ("The South", 0., 0.),
                        ("The North", 180., 0.),
                        ("The East", 90., 0.),
                        ("The West", 270., 0.),
                    ] {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                            view.update(cx, |v, cx| v.look_from(yaw, pitch, cx));
                        }));
                    }
                    menu
                }
            });
            let marks = bookmarks(&map);
            menu = menu.submenu("Bookmarks", window, cx, {
                let (view, map, weak) = (view.clone(), map.clone(), weak.clone());
                move |mut menu, _, _| {
                    let new = weak.clone();
                    menu = menu.item(PopupMenuItem::new("Bookmark This View…").on_click(
                        move |_, window, cx| {
                            let _ = new.update(cx, |this, cx| this.add_bookmark(window, cx));
                        },
                    ));
                    for (name, at) in &marks {
                        let (view, at) = (view.clone(), *at);
                        menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                            move |_, _, cx| {
                                view.update(cx, |v, cx| {
                                    v.screen.camera.eye = [at[0], at[1], at[2]];
                                    (v.screen.camera.yaw, v.screen.camera.pitch) = (at[3], at[4]);
                                    v.redraw(cx);
                                })
                            },
                        ));
                    }
                    if !marks.is_empty() {
                        let map = map.clone();
                        menu = menu.separator().item(
                            PopupMenuItem::new("Forget All of Them").on_click(move |_, _, _| {
                                storage::set(&bookmark_key(&map), Value::Null)
                            }),
                        );
                    }
                    menu
                }
            });
            menu = menu.item(item(
                "Walk (Shift+F)".into(),
                walking,
                Box::new(move |v, cx| v.walk(!walking, cx)),
            ));
            if hidden > 0 {
                let name = format!("Show the {hidden} Hidden (Alt+H)");
                menu = menu.item(item(name, false, Box::new(|v, cx| v.show_all(cx))));
            }
            menu
        })
    }

    fn add_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, view)) = &self.open else { return };
        let c = view.read(cx).screen.camera;
        let map = self.path.display().to_string();
        let ask = move |name: String, _: &mut Window, _: &mut App| {
            let mut all = bookmarks(&map);
            all.retain(|(n, _)| *n != name);
            all.push((name.clone(), [c.eye[0], c.eye[1], c.eye[2], c.yaw, c.pitch]));
            storage::set(&bookmark_key(&map), json!(all));
        };
        quick_input::prompt("The bookmark's name", ask, window, cx);
    }
}

fn bookmark_key(map: &str) -> String {
    format!("mapEditor.bookmarks.{map}")
}

/// The places kept for a map: where the camera is, its yaw and its pitch.
fn bookmarks(map: &str) -> Vec<(String, [f32; 5])> {
    storage::get(&bookmark_key(map))
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// A problem as a row that goes to what it is about.
fn problem_row(p: &Value, scene: Option<&Scene>) -> Row {
    let (glyph, color) = match p["severity"].as_str() {
        Some("error") => (icons::ERROR, Some(ERROR)),
        Some("warning") => (icons::WARNING, Some(WARNING)),
        _ => (icons::INFO, None),
    };
    let pick = scene.and_then(|s| match (At::of(p), p["point"].as_str()) {
        (Some(at), _) => {
            let i = s.instances.iter().position(|i| i.at == at)?;
            Pick::of(s, Target::Instance(i))
        }
        (_, Some(name)) => Some(Pick::Point(name.to_owned())),
        _ => None,
    });
    Row {
        icon: glyph,
        color,
        text: p["message"].as_str().unwrap_or_default().to_owned().into(),
        detail: "".into(),
        goes: pick.map_or(Goes::Nowhere, Goes::To),
    }
}

impl Focusable for MapPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.open {
            Some((_, view)) => view.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Render for MapPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = screen::page_focus(&self.focus, self.focus_handle(cx), window, cx);
        let root = div()
            .track_focus(&focus)
            .on_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
                this.key_down(e, window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.));
        let Some((_, view)) = self.open.clone() else {
            let text = match &self.problem {
                Some(p) => p.clone(),
                None => format!("Opening {}…", self.path.display()),
            };
            return root.child(page::empty(icons::GLOBE, text, None));
        };
        let wide = view.read(cx).screen.size()[0] > 480;
        let sizing = self.sizing.is_some();
        let sash = parts::page_sash(
            "map-list-sash",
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
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sizing = None;
                            storage::set(LIST_KEY, this.list_width);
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
                        .relative()
                        .child(view)
                        .children(wide.then(|| self.minimap.clone())),
                )
                .children(self.side(window, cx)),
        )
    }
}
