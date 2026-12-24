//! The Model Editor's page: a package's models, their parts and their textures on the left, the model in 3D with its
//! texture places under it, and what can be changed on the right. It works on the same open package as the map, with
//! one history for both.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, ParentElement, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder,
    px, uniform_list,
};
use map_editor::{
    gizmo::Tool,
    models,
    render::{Light, Shading},
    sculpt::Level,
    zipper::character,
};
use serde_json::{Value, json};

use super::{
    fields::{Fields, tabs, tip},
    maps::{self, Map},
    model_view::{Does, ModelView, Named},
    screen::{self, Viewed},
    uv_view::UvView,
    viewport::CHANNEL,
};
use crate::{
    base::{
        icons::{self, Glyph, icon},
        storage,
    },
    platform::{
        dialogs::{self, FileType},
        notifications,
    },
    theme,
    workbench::{page, parts, quick_input},
};

const LIST_KEY: &str = "mapEditor.modelListWidth";
const LIST_WIDTH: f32 = 250.;
const UV_KEY: &str = "mapEditor.uvEditor";

/// The model a package's page is to show, asked for before the page is there.
#[derive(Default)]
struct Wanted(Vec<(PathBuf, Named)>);
impl Global for Wanted {}

/// Has the page of a package show a model.
pub fn want(path: &Path, model: Named, cx: &mut App) {
    cx.default_global::<Wanted>()
        .0
        .push((path.to_owned(), model));
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Models,
    Parts,
    Textures,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Beside {
    Item,
    Texture,
    Paint,
    Model,
    History,
}

#[derive(Clone)]
struct Row {
    icon: Glyph,
    text: SharedString,
    detail: SharedString,
    goes: Goes,
    /// Under the one before it.
    deep: bool,
}

#[derive(Clone, PartialEq)]
enum Goes {
    Model(Named),
    Visual(String),
    Batch(usize),
    Texture(String),
}

/// The revision, the tab, the filter, the model and what was read of it.
type RowsOf = (u64, Tab, String, Option<Named>, Option<usize>);

pub struct ModelPage {
    pub path: PathBuf,
    focus: FocusHandle,
    pub open: Option<(Entity<Map>, Entity<ModelView>, Entity<UvView>)>,
    problem: Option<String>,
    tab: Tab,
    query: Entity<InputState>,
    list: UniformListScrollHandle,
    rows: Rc<Vec<Row>>,
    /// What the rows were made of.
    rows_of: Option<RowsOf>,
    /// What the list was last scrolled to.
    revealed: Option<Goes>,
    pub fields: Fields,
    pub beside: Beside,
    /// The texture the panel is of, when it is not the selection's.
    pub texture: Option<String>,
    /// Its picture.
    pub thumb: super::model_side::Thumb,
    /// What is typed into the panels, until it is used.
    pub forms: super::model_side::Forms,
    /// The frames and materials of the model, by the revision they are of.
    pub parts: Option<(u64, super::model_view::Named, Value)>,
    uv: bool,
    list_width: f32,
    sizing: Option<(f32, f32)>,
    watching: Vec<Subscription>,
}

/// Pictures that can become textures.
pub fn picture_types() -> [FileType; 1] {
    [FileType {
        name: "Pictures".into(),
        extensions: ["png", "jpg", "jpeg", "bmp", "webp", "gif"]
            .map(String::from)
            .to_vec(),
    }]
}

impl ModelPage {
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
            if let Some((map, ..)) = this.open.take() {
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
            tab: Tab::Models,
            query,
            list: UniformListScrollHandle::new(),
            rows: Rc::default(),
            rows_of: None,
            revealed: None,
            fields: Fields::default(),
            beside: Beside::Item,
            texture: None,
            thumb: Default::default(),
            forms: Default::default(),
            parts: None,
            uv: storage::get_bool(UV_KEY, true),
            list_width: storage::get_f32(LIST_KEY, LIST_WIDTH),
            sizing: None,
            watching,
        }
    }

    fn opened(&mut self, map: Result<Entity<Map>, String>, cx: &mut Context<Self>) {
        match map {
            Ok(map) => {
                map.update(cx, |m, _| m.pages += 1);
                let view = cx.new(|cx| ModelView::new(map.clone(), cx));
                let uv = cx.new(|cx| UvView::new(view.clone(), cx));
                self.watching.push(cx.observe(&map, |_, _, cx| cx.notify()));
                self.watching
                    .push(cx.observe(&view, |_, _, cx| cx.notify()));
                self.open = Some((map, view, uv));
                self.show_wanted(cx);
            }
            Err(e) => self.problem = Some(e),
        }
        cx.notify();
    }

    /// Shows the model that was asked for.
    fn show_wanted(&mut self, cx: &mut Context<Self>) {
        let Some((map, view, _)) = &self.open else {
            return;
        };
        let path = map.read(cx).session.path().to_owned();
        let own = |p: &Path| p == path || p == self.path;
        let list = &cx.global::<Wanted>().0;
        let Some((_, model)) = list.iter().rfind(|(p, _)| own(p)).cloned() else {
            return;
        };
        cx.global_mut::<Wanted>().0.retain(|(p, _)| !own(p));
        view.clone().update(cx, |v, cx| v.show(model, cx));
        self.texture = None;
        cx.notify();
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|(m, ..)| !m.read(cx).dirty.is_empty())
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some((map, ..)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| m.save(None, cx))
        {
            notifications::error(cx, e, CHANNEL);
        }
        cx.notify();
    }

    pub fn with_view<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ModelView, &mut Context<ModelView>) -> R,
    ) -> Option<R> {
        self.open.as_ref().map(|(_, view, _)| view.update(cx, f))
    }

    fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        if let Some((map, ..)) = self.open.clone()
            && let Err(e) = map.update(cx, |m, cx| if redo { m.redo(cx) } else { m.undo(cx) })
        {
            notifications::info(cx, e);
        }
    }

    // ── From and to files ────────────────────────────────────────────────────

    /// Asks for a file, then goes on with it here.
    pub fn with_file(
        &self,
        title: &str,
        types: &[FileType],
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let picked = dialogs::open_file(window, cx, title, types);
        cx.spawn_in(window, async move |this, cx| {
            if let Some(path) = picked.await {
                let _ = this.update_in(cx, |this, window, cx| then(this, path, window, cx));
            }
        })
        .detach();
    }

    fn import_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let types = super::package_types();
        self.with_file("Import a Model From", &types, window, cx, |_, path, window, cx| {
            let weak = cx.entity().downgrade();
            let read = cx
                .background_executor()
                .spawn(async move { (map_editor::zipper::package::Package::open(&path), path) });
            cx.spawn_in(window, async move |_, cx| {
                let (read, path) = read.await;
                let _ = cx.update(|window, cx| match read {
                    Ok(p) => {
                        let all: Vec<Named> = p.models().iter().map(Named::of).collect();
                        choose_model(all, window, cx, move |m, cx| {
                            let op = json!({
                                "op": "importModel", "source": path, "archive": m.archive, "name": m.name,
                            });
                            let _ = weak.update(cx, |this, cx| this.bring(op, cx));
                        });
                    }
                    Err(e) => notifications::error(cx, e, CHANNEL),
                });
            })
            .detach();
        });
    }

    /// Makes an edit that adds a model, and shows it.
    fn bring(&mut self, op: Value, cx: &mut Context<Self>) {
        let Some(a) = self.with_view(cx, |v, cx| v.do_edit(&op, cx)).flatten() else {
            return;
        };
        for w in a["warnings"].as_array().into_iter().flatten() {
            notifications::info(cx, w.as_str().unwrap_or_default().to_owned());
        }
        let name = a["name"].as_str().or(a["model"].as_str());
        if let (Some(archive), Some(name)) = (a["archive"].as_str(), name) {
            let model = Named {
                archive: archive.into(),
                name: name.into(),
            };
            self.with_view(cx, |v, cx| v.show(model, cx));
        }
    }

    fn copy_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Some(model)) = self.with_view(cx, |v, _| v.model.clone()) else {
            return;
        };
        let weak = cx.entity().downgrade();
        let ask = move |name: String, _: &mut Window, cx: &mut App| {
            let op = json!({
                "op": "newProp", "template": model.name, "archive": model.archive, "name": name,
            });
            let _ = weak.update(cx, |this, cx| this.bring(op, cx));
        };
        quick_input::prompt("The new model's name", ask, window, cx);
    }

    fn export_obj(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((map, view, _)) = self.open.clone() else {
            return;
        };
        let Some(model) = view.read(cx).model.clone() else {
            return;
        };
        let picked = super::pick_folder("Export the Model Here", cx);
        cx.spawn_in(window, async move |_, cx| {
            let Some(dir) = picked.await else { return };
            let _ = cx.update(|_, cx| {
                let p = &map.read(cx).session.package;
                let done = model
                    .find(p)
                    .ok_or("The model is gone.".to_owned())
                    .and_then(|m| models::export_obj(p, m, &dir));
                match done {
                    Ok(files) => notifications::info(
                        cx,
                        format!("Wrote {} files to {}.", files.len(), dir.display()),
                    ),
                    Err(e) => notifications::error(cx, e, CHANNEL),
                }
            });
        })
        .detach();
    }

    fn export_game(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.with_view(cx, |v, _| v.model.clone()).flatten();
        if let (Some((map, ..)), Some(model)) = (&self.open, model) {
            super::export::ask(map, model, Vec::new(), window, cx);
        }
    }

    /// The model with its clips, when it is a character.
    fn show_clips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Some(model)) = self.with_view(cx, |v, _| v.model.clone()) else {
            return;
        };
        let (map, ..) = self.open.as_ref().expect("its view is open");
        let p = &map.read(cx).session.package;
        if model.find(p).is_some_and(|m| character::is_character(p, m)) {
            super::show_clips(&self.path.clone(), Some(model), window, cx);
        } else {
            notifications::info(cx, "Only characters with bones have animations.");
        }
    }

    /// Softens an OBJ of the user's into a new one beside it.
    fn round_obj(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = self.forms.rounding();
        self.with_file(
            "Round an OBJ",
            &obj_types(),
            window,
            cx,
            move |_, path, _, cx| {
                let made = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))
                    .and_then(|s| models::round_obj(&s, &options))
                    .and_then(|(obj, before, after)| {
                        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                        let to = (1..)
                            .map(|n| path.with_file_name(format!("{stem}-rounded-{n}.obj")))
                            .find(|p| !p.exists())
                            .expect("a name is free");
                        std::fs::write(&to, obj).map_err(|e| format!("{}: {e}", to.display()))?;
                        Ok((to, before, after))
                    });
                match made {
                    Ok((to, before, after)) => notifications::info(
                        cx,
                        format!("Wrote {}: {after} triangles from {before}.", to.display()),
                    ),
                    Err(e) => notifications::error(cx, e, CHANNEL),
                }
            },
        );
    }

    // ── The list ─────────────────────────────────────────────────────────────

    fn rows(&self, cx: &App) -> Vec<Row> {
        let Some((map, view, _)) = &self.open else {
            return Vec::new();
        };
        let (m, v) = (map.read(cx), view.read(cx));
        let row = |glyph, text: &str, detail: String, goes, deep| Row {
            icon: glyph,
            text: text.to_owned().into(),
            detail: detail.into(),
            goes,
            deep,
        };
        let mut out = Vec::new();
        match self.tab {
            Tab::Models => {
                for model in m.session.package.models() {
                    let goes = Goes::Model(Named::of(model));
                    let kind = model.kind.name().to_owned();
                    out.push(row(icons::LAYERS, &model.name, kind, goes, false));
                }
            }
            Tab::Parts => {
                let Some(work) = &v.work else { return out };
                let mut last = "";
                for (i, c) in work.chunks.iter().enumerate() {
                    if c.visual != last {
                        last = &c.visual;
                        let goes = Goes::Visual(c.visual.clone());
                        let node = c.node.clone().unwrap_or_default();
                        out.push(row(icons::SYMBOL_MISC, &c.visual, node, goes, false));
                    }
                    let text = c.texture.as_deref().unwrap_or("No texture");
                    let detail = format!("{}", c.triangles.len());
                    out.push(row(icons::SYMBOL_FIELD, text, detail, Goes::Batch(i), true));
                }
            }
            Tab::Textures => {
                let p = &m.session.package;
                let of = v.model.as_ref().and_then(|n| n.find(p));
                for t in p.textures_for(of) {
                    let size = t
                        .header
                        .map(|h| format!("{} × {}", h.width, h.height))
                        .unwrap_or_default();
                    let goes = Goes::Texture(t.name.clone());
                    out.push(row(icons::PREVIEW, &t.name, size, goes, false));
                }
            }
        }
        let words = self.query.read(cx).value().to_lowercase();
        out.retain(|r| {
            let text = format!("{} {}", r.text, r.detail).to_lowercase();
            words.split_whitespace().all(|w| text.contains(w))
        });
        out
    }

    fn list(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, view, _) = self.open.clone()?;
        let v = view.read(cx);
        let of = (
            v.map.read(cx).session.revision,
            self.tab,
            self.query.read(cx).value().to_lowercase(),
            v.model.clone(),
            v.work.as_ref().map(|w| Arc::as_ptr(w) as usize),
        );
        if self.rows_of.as_ref() != Some(&of) {
            self.rows = Rc::new(self.rows(cx));
            self.rows_of = Some(of);
        }
        let rows = self.rows.clone();
        // What is open or selected is found in the list.
        let shown = match self.tab {
            Tab::Models => v.model.clone().map(Goes::Model),
            Tab::Parts => v.selected.chunks.first().map(|c| Goes::Batch(*c)),
            Tab::Textures => None,
        };
        if self.revealed != shown {
            if let Some(i) = rows.iter().position(|r| Some(&r.goes) == shown.as_ref()) {
                self.list.scroll_to_item(i, ScrollStrategy::Center);
            }
            self.revealed = shown;
        }
        let chosen: Vec<usize> = v.selected.chunks.iter().copied().collect();
        let (hidden, model) = (v.hidden.clone(), v.model.clone());
        let texture = self.shown_texture(cx);
        let weak = cx.entity().downgrade();
        let all = [
            (Tab::Models, "Models"),
            (Tab::Parts, "Parts"),
            (Tab::Textures, "Textures"),
        ];
        let tabs = {
            let weak = weak.clone();
            tabs(&all, self.tab, move |to, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.tab = to;
                    this.list.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                });
            })
        };
        let empty = rows.is_empty().then(|| {
            let text = match self.tab {
                Tab::Parts if model.is_none() => "No model is open.",
                _ => "Nothing matches.",
            };
            div().p(px(12.)).child(page::muted(text))
        });
        let list = uniform_list("model-list", rows.len(), move |range, _, _| {
            range
                .map(|i| {
                    let row = rows[i].clone();
                    let on = match &row.goes {
                        Goes::Model(m) => model.as_ref() == Some(m),
                        Goes::Batch(c) => chosen.contains(c),
                        Goes::Texture(t) => texture.as_ref() == Some(t),
                        Goes::Visual(_) => false,
                    };
                    let eye = match row.goes {
                        Goes::Batch(c) => {
                            let off = hidden.contains(&c);
                            let glyph = if off { icons::EYE_CLOSED } else { icons::EYE };
                            let weak = weak.clone();
                            Some(
                                div()
                                    .id(("model-eye", i))
                                    .child(icon(glyph, px(14.)))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = weak.update(cx, |this, cx| {
                                            this.with_view(cx, |v, cx| {
                                                if !v.hidden.remove(&c) {
                                                    v.hidden.insert(c);
                                                }
                                                v.redraw(cx);
                                            })
                                        });
                                    }),
                            )
                        }
                        _ => None,
                    };
                    let (weak, goes, whole) = (weak.clone(), row.goes, row.text.clone());
                    div()
                        .id(("model-row", i))
                        .h(px(22.))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .when(row.deep, |d| d.pl(px(24.)))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::list_hover()))
                        .when(on, |d| d.bg(theme::list_active_selection()))
                        .child(icon(row.icon, px(14.)))
                        .child(div().flex_1().min_w_0().truncate().child(row.text))
                        .child(page::muted(row.detail).flex_none().text_size(px(11.)))
                        .children(eye)
                        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
                        .on_click(move |e, window, cx| {
                            let m = e.modifiers();
                            let more = m.shift || m.control;
                            let _ = weak.update(cx, |this, cx| {
                                this.go(goes.clone(), more, cx);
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

    fn go(&mut self, goes: Goes, more: bool, cx: &mut Context<Self>) {
        match goes {
            Goes::Model(m) => {
                self.texture = None;
                self.with_view(cx, |v, cx| v.show(m, cx));
            }
            Goes::Texture(t) => {
                self.texture = Some(t);
                self.beside = Beside::Texture;
            }
            Goes::Visual(name) => {
                self.texture = None;
                self.with_view(cx, |v, cx| {
                    let Some(work) = v.work.clone() else { return };
                    v.level = Level::Visual;
                    let mut s = work.visual(&name);
                    if more {
                        s.chunks.extend(&v.selected.chunks);
                    }
                    v.select(s, cx);
                });
            }
            Goes::Batch(c) => {
                self.texture = None;
                self.with_view(cx, |v, cx| {
                    let Some(work) = v.work.clone() else { return };
                    v.level = Level::Batch;
                    let s = work.click(&v.selected, Level::Batch, Some((c, 0)), more);
                    v.select(s, cx);
                });
            }
        }
        cx.notify();
    }

    // ── The tools ────────────────────────────────────────────────────────────

    fn toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view, _) = self.open.as_ref()?;
        let (m, v) = (map.read(cx), view.read(cx));
        let mut bar = page::toolbar();
        let tools = [
            (Does::Change(Tool::Select), icons::TARGET, "Select", "Q"),
            (Does::Change(Tool::Move), icons::GRIPPER, "Move", "G"),
            (Does::Change(Tool::Turn), icons::REFRESH, "Rotate", "R"),
            (Does::Change(Tool::Scale), icons::SCREEN_FULL, "Scale", "S"),
            (Does::Colors, icons::EDIT, "Paint Colours", "P"),
            (Does::Texture, icons::WAND, "Paint Texture", "T"),
            (Does::Weights, icons::ACCOUNT, "Paint Weights", "B"),
        ];
        for (does, glyph, name, key) in tools {
            let wide = matches!(does, Does::Change(_)).then(|| name.to_owned());
            let button = page::tool(format!("model-{name}"), glyph, wide, true, v.does == does);
            bar = bar.child(tip(button, format!("{name} ({key})")).on_click(cx.listener(
                move |this, _, _, cx| {
                    if !matches!(does, Does::Change(_)) {
                        this.beside = Beside::Paint;
                    }
                    this.with_view(cx, |v, cx| v.set_does(does, cx));
                    cx.notify();
                },
            )));
        }
        let level = Level::ALL
            .iter()
            .find(|l| l.0 == v.level)
            .map_or("", |l| l.1);
        let pick = view.clone();
        bar = bar.child(page::separator()).child(
            page::picker("model-level", format!("Select: {level}")).dropdown_menu(
                move |mut menu, _, cx| {
                    let on = pick.read(cx).level;
                    for (i, (level, name)) in Level::ALL.into_iter().enumerate() {
                        let view = pick.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("{name} ({})", i + 1))
                                .checked(level == on)
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |v, cx| v.set_level(level, cx))
                                }),
                        );
                    }
                    menu
                },
            ),
        );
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
            let button = page::tool(format!("model-{what}"), glyph, None, of.is_some(), false);
            bar = bar.child(tip(button, text).when(of.is_some(), |d| {
                d.on_click(cx.listener(move |this, _, _, cx| this.undo(redoes, cx)))
            }));
        }
        let dirty = !m.dirty.is_empty();
        let save = page::tool("model-save", icons::SAVE, Some("Save".into()), dirty, false);
        let text = if dirty {
            format!("Save {} (Ctrl+S)", m.dirty.join(", "))
        } else {
            "No unsaved edits".into()
        };
        let uv = page::tool("model-uv", icons::LAYOUT_PANEL, None, true, self.uv);
        let (weak, saved) = (cx.entity().downgrade(), map.clone());
        let label = super::export::label(map, cx);
        bar = bar
            .child(page::separator())
            .child(self.shows(view, cx))
            .child(
                tip(uv, "Show the UV editor").on_click(cx.listener(|this, _, _, cx| {
                    this.uv = !this.uv;
                    storage::set(UV_KEY, this.uv);
                    cx.notify();
                })),
            )
            .child(tip(save, text).when(dirty, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.save(cx)))
            }))
            .child(page::more("model-more").dropdown_menu(move |menu, _, _| {
                type Do = fn(&mut ModelPage, &mut Window, &mut Context<ModelPage>);
                let item = |menu: PopupMenu, name: &'static str, f: Do| {
                    let weak = weak.clone();
                    menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| f(this, window, cx));
                    }))
                };
                let menu = item(menu, "Import a Model From a Package…", Self::import_model);
                let menu = item(menu, "Copy This Model…", Self::copy_model);
                let menu = item(menu, "Show Its Animations", Self::show_clips);
                let menu = item(menu.separator(), "Export as OBJ…", Self::export_obj);
                let menu = item(menu, label, Self::export_game);
                let menu = item(menu, "Round an OBJ…", Self::round_obj);
                super::package_items(menu.separator(), &saved)
            }));
        Some(bar.into_any_element())
    }

    fn shows(&self, view: &Entity<ModelView>, _: &App) -> impl IntoElement + use<> {
        let view = view.clone();
        page::picker("model-shows", "View").dropdown_menu(move |mut menu, _, cx| {
            type Do = Box<dyn Fn(&mut ModelView, &mut Context<ModelView>)>;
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
            let (shading, light, snap, hidden) = (v.shading, v.light, v.snap, v.hidden.len());
            for (to, name) in Shading::ALL {
                let on = shading == to;
                menu = menu.item(item(name.into(), on, Box::new(move |v, _| v.shading = to)));
            }
            menu = menu.separator();
            for (to, name) in Light::ALL {
                let name = format!("{name} Light");
                menu = menu.item(item(name, light == to, Box::new(move |v, _| v.light = to)));
            }
            menu = screen::background_items(menu, cx);
            menu = menu
                .separator()
                .item(item(
                    "Edges".into(),
                    v.edges,
                    Box::new(|v, _| v.edges = !v.edges),
                ))
                .item(item(
                    "Normals".into(),
                    v.normals,
                    Box::new(|v, _| v.normals = !v.normals),
                ))
                .item(item(
                    "Floor".into(),
                    v.floor,
                    Box::new(|v, _| v.floor = !v.floor),
                ))
                .item(item(
                    "Snap to the Grid (Ctrl)".into(),
                    snap,
                    Box::new(|v, _| v.snap = !v.snap),
                ))
                .separator();
            for (name, yaw, pitch) in [
                ("From the Front", 0., 0.),
                ("From the Back", 180., 0.),
                ("From the Left", 270., 0.),
                ("From the Right", 90., 0.),
                ("From Above", 0., -89.),
                ("From Below", 0., 89.),
            ] {
                menu = menu.item(item(
                    name.into(),
                    false,
                    Box::new(move |v, cx| {
                        (v.screen.camera.yaw, v.screen.camera.pitch) = (yaw, pitch);
                        v.frame_selected(cx);
                    }),
                ));
            }
            if hidden > 0 {
                let name = format!("Show the {hidden} Hidden (Alt+H)");
                menu = menu.item(item(name, false, Box::new(|v, cx| v.show_all(cx))));
            }
            menu
        })
    }
}

pub fn obj_types() -> [FileType; 1] {
    [FileType {
        name: "Wavefront OBJ".into(),
        extensions: vec!["obj".into()],
    }]
}

/// Has one of a package's models picked by name.
fn choose_model(
    all: Vec<Named>,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(Named, &mut App) + 'static,
) {
    super::choose(
        "The model to import",
        all.iter()
            .map(|m| (m.name.clone(), m.archive.clone()))
            .collect(),
        window,
        cx,
        move |i, _, cx| then(all[i].clone(), cx),
    );
}

impl Focusable for ModelPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.open {
            Some((_, view, _)) => view.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Render for ModelPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = screen::page_focus(&self.focus, self.focus_handle(cx), window, cx);
        let root = div()
            .track_focus(&focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.));
        let Some((_, view, uv)) = self.open.clone() else {
            let text = match &self.problem {
                Some(p) => p.clone(),
                None => format!("Opening {}…", self.path.display()),
            };
            return root.child(page::empty(icons::LAYERS, text, None));
        };
        let sizing = self.sizing.is_some();
        let sash = parts::page_sash(
            "model-list-sash",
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
        let uv = self.uv.then(|| {
            div()
                .h(gpui_kit::relative(0.36))
                .flex_none()
                .border_t_1()
                .border_color(theme::widget_border())
                .child(uv)
        });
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
                        .flex()
                        .flex_col()
                        .child(div().flex_1().min_h_0().child(view))
                        .children(uv),
                )
                .children(self.side(window, cx)),
        )
    }
}
