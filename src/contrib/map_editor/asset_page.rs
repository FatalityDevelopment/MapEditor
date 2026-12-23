//! The Asset Viewer's page: what is in a disc image, a folder, a package or an archive on the left, what is chosen of
//! it in the middle, and what is known of it and can be done with it on the right. Edits are made in the package it is
//! of, which the Map, Model and Animation Editors work on too.

use std::{
    cell::Cell,
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, ParentElement,
    Pixels, Render, ScrollStrategy, StatefulInteractiveElement, Styled, Subscription,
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
    media::sound::{RATE, Sound},
    places::{self, Entry, Kind, Place, Thing, sized},
};
use serde_json::{Value, json};

use super::{
    asset_look::{self, Shown},
    fields::{Fields, tip},
    maps::{self, Map},
    viewport::CHANNEL,
    voice::Voice,
};
use crate::{
    base::{
        icons::{self, Glyph, icon},
        storage,
    },
    platform::notifications,
    theme,
    workbench::{page, parts},
};

const LIST_KEY: &str = "mapEditor.assetListWidth";
const LIST_WIDTH: f32 = 320.;

/// What is chosen: a place, or something of the package that a place lists.
pub type Chosen = (Place, Option<Thing>);

pub struct AssetPage {
    focus: FocusHandle,
    pub place: Place,
    kind: Kind,
    /// The places it is in, each with its name.
    crumbs: Vec<(String, Place)>,
    pub entries: Rc<Vec<Entry>>,
    problem: Option<String>,
    /// The place that is being read.
    going: Option<Place>,
    back: Vec<Place>,
    forward: Vec<Place>,
    query: Entity<InputState>,
    only: Option<Kind>,
    list: UniformListScrollHandle,
    /// The packages that are open for what is shown here, or have edits.
    open: Vec<(Entity<Map>, Subscription)>,
    /// The revision what is shown is of.
    seen: Option<u64>,
    pub chosen: Option<Chosen>,
    pub shown: Option<Shown>,
    pub look_problem: Option<String>,
    looks: usize,
    /// The line of the preview that is chosen: what it stands for.
    pub at: Option<usize>,
    /// The lists of a table that were opened or closed.
    pub turned: HashSet<usize>,
    pub lines: UniformListScrollHandle,
    /// What the preview's lines are searched for.
    pub inside: Entity<InputState>,
    pub strings: bool,
    /// How fast a bank's sounds are played.
    pub rate: u32,
    pub voice: Option<Voice>,
    pub voice_problem: Option<String>,
    pub film_sound: Option<(PathBuf, Arc<Sound>)>,
    pub bar: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub fields: Fields,
    list_width: f32,
    sizing: Option<(f32, f32)>,
    _watching: Vec<Subscription>,
}

pub fn glyph(kind: Kind) -> Glyph {
    use Kind::*;
    match kind {
        Folder => icons::FOLDER,
        Disc => icons::RECORD,
        Package => icons::PACKAGE,
        Models | Model => icons::LAYERS,
        Textures | Texture | Screen => icons::PREVIEW,
        Palettes | Palette => icons::WAND,
        Scene => icons::GLOBE,
        Clips | Clip | Movie => icons::PLAY_CIRCLE,
        Effects => icons::SPARKLE,
        Clutter => icons::LIST_TREE,
        Archive => icons::LIBRARY,
        Group => icons::SYMBOL_NAMESPACE,
        Table => icons::DATABASE,
        AiMaps => icons::TARGET,
        Sound | Bank => icons::UNMUTE,
        Icon | SaveTitle => icons::SAVE,
        Program => icons::CHIP,
        Text => icons::NOTE,
        Other => icons::FILE_BINARY,
    }
}

/// What listing a place gives.
struct Listed {
    kind: Kind,
    crumbs: Vec<(String, Place)>,
    entries: Vec<Entry>,
}

fn list_of(
    place: &Place,
    open: Option<&map_editor::zipper::package::Package>,
) -> Result<Listed, String> {
    let kind = places::kind(place, open)?;
    let mut crumbs = Vec::new();
    let mut at = Some(place.clone());
    while let Some(p) = at {
        crumbs.push((places::name(&p, open)?, p.clone()));
        at = p.up().filter(|_| crumbs.len() < 32);
    }
    crumbs.reverse();
    Ok(Listed {
        kind,
        crumbs,
        entries: places::list(place, open)?,
    })
}

impl AssetPage {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let inside = cx.new(|cx| InputState::new(window, cx).placeholder("Search in it"));
        let watching = [&query, &inside].map(|input| {
            cx.subscribe(input, |_, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            })
        });
        cx.on_release(|this, cx| {
            for (map, _) in std::mem::take(&mut this.open) {
                leave(&map, cx);
            }
            if let Some(s) = this.shown.take() {
                s.close(cx);
            }
        })
        .detach();
        let place = Place::of(&path);
        let weak = cx.entity().downgrade();
        let first = place.clone();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| this.start(first, cx));
        });
        Self {
            focus: cx.focus_handle(),
            place,
            kind: Kind::Folder,
            crumbs: Vec::new(),
            entries: Rc::default(),
            problem: None,
            going: None,
            back: Vec::new(),
            forward: Vec::new(),
            query,
            only: None,
            list: UniformListScrollHandle::new(),
            open: Vec::new(),
            seen: None,
            chosen: None,
            shown: None,
            look_problem: None,
            looks: 0,
            at: None,
            turned: HashSet::new(),
            lines: UniformListScrollHandle::new(),
            inside,
            strings: false,
            rate: RATE,
            voice: None,
            voice_problem: None,
            film_sound: None,
            bar: Rc::default(),
            fields: Fields::default(),
            list_width: storage::get_f32(LIST_KEY, LIST_WIDTH),
            sizing: None,
            _watching: watching.into(),
        }
    }

    /// Lists what was opened, or, when it is a file that is only looked at, its folder with it chosen.
    fn start(&mut self, place: Place, cx: &mut Context<Self>) {
        let kind = places::kind(&place, None);
        match kind {
            Ok(k) if !k.is_open() => {
                let folder = place.up().unwrap_or_else(|| place.clone());
                self.load(folder, cx);
                self.choose(Some((place, None)), cx);
            }
            _ => self.load(place, cx),
        }
    }

    // ── The package ──────────────────────────────────────────────────────────

    fn map_of(&self, place: &Place, cx: &App) -> Option<Entity<Map>> {
        let path = place.package();
        let all = self.open.iter().map(|o| &o.0);
        all.into_iter()
            .find(|m| m.read(cx).session.path() == path)
            .cloned()
    }

    /// The open package of the place that is listed.
    pub fn map(&self, cx: &App) -> Option<Entity<Map>> {
        self.map_of(&self.place, cx)
    }

    /// Goes on with the package a place is in, opened when it is not.
    pub fn with_map(
        &mut self,
        place: &Place,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Entity<Map>, String>, &mut Context<Self>) + 'static,
    ) {
        if let Some(map) = self.map_of(place, cx) {
            return then(self, Ok(map), cx);
        }
        let weak = cx.entity().downgrade();
        let path = place.package();
        cx.defer(move |cx| {
            maps::open(path, cx, move |map, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Ok(map) = &map {
                        this.keep(map, cx);
                    }
                    then(this, map, cx)
                });
            })
        });
    }

    fn keep(&mut self, map: &Entity<Map>, cx: &mut Context<Self>) {
        if self.open.iter().any(|o| o.0 == *map) {
            return;
        }
        map.update(cx, |m, _| m.pages += 1);
        let watch = cx.observe(map, |this, map, cx| {
            let ours = this.map(cx).is_some_and(|m| m == map);
            let revision = map.read(cx).session.revision;
            if ours && this.seen.is_some_and(|s| s != revision) {
                this.seen = Some(revision);
                this.load(this.place.clone(), cx);
                this.look(cx);
            }
            cx.notify();
        });
        self.open.push((map.clone(), watch));
    }

    /// Closes the packages of other places that have no edits.
    fn tidy(&mut self, cx: &mut Context<Self>) {
        let package = self.place.package();
        let gone: Vec<_> = self
            .open
            .extract_if(.., |(m, _)| {
                let m = m.read(cx);
                m.session.path() != package && m.dirty.is_empty()
            })
            .collect();
        for (map, _) in gone {
            leave(&map, cx);
        }
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.open.iter().any(|(m, _)| !m.read(cx).dirty.is_empty())
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        for (map, _) in &self.open {
            if let Err(e) = map.update(cx, |m, cx| m.save(None, cx)) {
                notifications::error(cx, e, CHANNEL);
            }
        }
        cx.notify();
    }

    fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        if let Some(map) = self.map(cx)
            && let Err(e) = map.update(cx, |m, cx| if redo { m.redo(cx) } else { m.undo(cx) })
        {
            notifications::info(cx, e);
        }
    }

    /// Makes an edit in the package of a place.
    pub fn edit(&mut self, place: &Place, op: Value, cx: &mut Context<Self>) {
        self.with_map(place, cx, move |this, map, cx| {
            let done = map.and_then(|map| {
                let revision = map.read(cx).session.revision;
                this.seen.get_or_insert(revision);
                map.update(cx, |m, cx| m.edit(&op, cx))
            });
            match done {
                // The copy of a list item is what is worked on next.
                Ok(said) => {
                    if let Some(atom) = said["atom"].as_u64() {
                        this.at = Some(atom as usize);
                    }
                }
                Err(e) => notifications::error(cx, e, CHANNEL),
            }
            cx.notify();
        });
    }

    /// Changes the record at a place: `op` is one of the record edits, `more` what it needs.
    pub fn edit_record(
        &mut self,
        place: Place,
        op: &'static str,
        more: Value,
        cx: &mut Context<Self>,
    ) {
        let of = place.clone();
        self.with_map(&place, cx, move |this, map, cx| {
            let made = map.and_then(|map| {
                let p = &map.read(cx).session.package;
                let (file, inner) = match p.is_zdb {
                    true => {
                        let (first, rest) = of
                            .inner
                            .split_first()
                            .ok_or("Choose a file of the package.")?;
                        let f = p
                            .files()
                            .get(*first)
                            .ok_or("That file is no longer there.")?;
                        (f.name.clone(), rest.to_vec())
                    }
                    false => {
                        let name = of.path.file_name().unwrap_or_default();
                        (name.to_string_lossy().into_owned(), of.inner.clone())
                    }
                };
                let mut op = json!({ "op": op, "file": file, "inner": inner });
                op.as_object_mut()
                    .expect("an object")
                    .extend(more.as_object().cloned().unwrap_or_default());
                Ok(op)
            });
            match made {
                Ok(op) => this.edit(&of, op, cx),
                Err(e) => notifications::error(cx, e, CHANNEL),
            }
        });
    }

    // ── Going about ──────────────────────────────────────────────────────────

    /// Goes into a place, from which there is a way back.
    pub fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        if place != self.place {
            self.back.push(self.place.clone());
            self.forward.clear();
        }
        self.load(place, cx);
    }

    /// Reads what is shown again, from the files.
    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        for (map, _) in std::mem::take(&mut self.open) {
            leave(&map, cx);
        }
        self.seen = None;
        self.load(self.place.clone(), cx);
        self.look(cx);
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let (from, to) = match forward {
            true => (&mut self.forward, &mut self.back),
            false => (&mut self.back, &mut self.forward),
        };
        if let Some(place) = from.pop() {
            to.push(self.place.clone());
            self.load(place, cx);
        }
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if let Some(up) = self.place.up() {
            let from = self.place.clone();
            self.go(up, cx);
            self.choose(Some((from, None)), cx);
        }
    }

    /// Reads a place, off the UI thread, and shows it.
    fn load(&mut self, place: Place, cx: &mut Context<Self>) {
        self.going = Some(place.clone());
        self.problem = None;
        let package = self.map_of(&place, cx);
        let package = package.map(|m| m.read(cx).session.package.clone());
        let open = package.is_some();
        let of = place.clone();
        let read = cx.background_executor().spawn(async move {
            // What editors see is in the open package.
            let needs =
                !open && places::kind(&of, None).is_ok_and(|k| places::needs_package(&of, k));
            (needs, list_of(&of, package.as_ref()))
        });
        cx.spawn(async move |this, cx| {
            let (needs, read) = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.going.as_ref() != Some(&place) {
                    return;
                }
                if needs {
                    let of = place.clone();
                    return this.with_map(&of, cx, move |this, map, cx| match map {
                        Ok(_) => this.load(place, cx),
                        Err(_) => this.listed(place, read, cx),
                    });
                }
                this.listed(place, read, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn listed(&mut self, place: Place, read: Result<Listed, String>, cx: &mut Context<Self>) {
        self.going = None;
        match read {
            Ok(l) => {
                let other = place != self.place || self.crumbs.is_empty();
                self.place = place;
                (self.kind, self.crumbs) = (l.kind, l.crumbs);
                self.entries = Rc::new(l.entries);
                if other {
                    self.only = None;
                    self.list.scroll_to_item(0, ScrollStrategy::Top);
                    let here = self
                        .chosen
                        .as_ref()
                        .is_some_and(|(p, _)| self.entries.iter().any(|e| e.place == *p));
                    if !here {
                        self.choose(None, cx);
                    }
                    self.tidy(cx);
                }
                let revision = self.map(cx).map(|m| m.read(cx).session.revision);
                self.seen = revision;
            }
            Err(e) => self.problem = Some(e),
        }
        cx.notify();
    }

    /// Shows something of what is listed.
    pub fn choose(&mut self, chosen: Option<Chosen>, cx: &mut Context<Self>) {
        if self.chosen == chosen && chosen.is_some() {
            return;
        }
        self.stop(cx);
        self.voice_problem = None;
        self.chosen = chosen;
        self.at = None;
        self.turned.clear();
        self.lines.scroll_to_item(0, ScrollStrategy::Top);
        self.look(cx);
    }

    /// Reads what is chosen.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.looks += 1;
        let look = self.looks;
        let Some((place, thing)) = self.chosen.clone() else {
            if let Some(s) = self.shown.take() {
                s.close(cx);
            }
            self.look_problem = None;
            return cx.notify();
        };
        let map = self.map_of(&place, cx);
        let package = map.as_ref().map(|m| m.read(cx).session.package.clone());
        let of = (place.clone(), thing.clone());
        let read = cx
            .background_executor()
            .spawn(async move { asset_look::read(&of.0, of.1.as_ref(), package.as_ref()) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.looks != look {
                    return;
                }
                // A clip is played on a character of its package.
                if let (Some(Thing::Clip { .. }), None) = (&thing, &map) {
                    return this.with_map(&place, cx, |this, map, cx| match map {
                        Ok(_) => this.look(cx),
                        Err(e) => this.look_problem = Some(e),
                    });
                }
                match read {
                    Ok(r) => {
                        let before = this.shown.take();
                        this.shown = Some(Shown::new(r, &place, before, map.as_ref(), cx));
                        this.look_problem = None;
                    }
                    Err(e) => {
                        if let Some(s) = this.shown.take() {
                            s.close(cx);
                        }
                        this.look_problem = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ── What is drawn ────────────────────────────────────────────────────────

    fn shown_entries(&self, cx: &App) -> Vec<Entry> {
        let words = self.query.read(cx).value().to_lowercase();
        let has = |e: &&Entry| {
            let text = format!("{} {}", e.name, e.kind.name()).to_lowercase();
            self.only.is_none_or(|k| k == e.kind)
                && words.split_whitespace().all(|w| text.contains(w))
        };
        self.entries.iter().filter(has).cloned().collect()
    }

    fn press(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        match key {
            "z" if m.control => self.undo(m.shift, cx),
            "y" if m.control => self.undo(true, cx),
            "left" if m.alt => self.step(false, cx),
            "right" if m.alt => self.step(true, cx),
            "up" if m.alt => self.up(cx),
            _ if m.control || m.alt || m.platform => return,
            "backspace" => self.up(cx),
            "enter" => {
                let Some((place, None)) = self.chosen.clone() else {
                    return;
                };
                let all = self.entries.iter();
                if all
                    .into_iter()
                    .any(|e| e.place == place && e.kind.is_open())
                {
                    self.go(place, cx);
                }
            }
            "up" | "down" => {
                let all = self.shown_entries(cx);
                let is = |e: &Entry| {
                    let of = self.chosen.as_ref();
                    of.is_some_and(|c| c.0 == e.place && c.1 == e.thing)
                };
                let to = match (all.iter().position(is), key) {
                    (None, _) => 0,
                    (Some(i), "up") => i.saturating_sub(1),
                    (Some(i), _) => i + 1,
                };
                let Some(e) = all.get(to) else { return };
                self.list.scroll_to_item(to, ScrollStrategy::Nearest);
                self.choose(Some((e.place.clone(), e.thing.clone())), cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = page::toolbar();
        type Do = fn(&mut AssetPage, &mut Context<AssetPage>);
        let ways: [(&str, Glyph, bool, &str, Do); 4] = [
            (
                "back",
                icons::ARROW_LEFT,
                !self.back.is_empty(),
                "Back (Alt+Left)",
                |this, cx| this.step(false, cx),
            ),
            (
                "forward",
                icons::ARROW_RIGHT,
                !self.forward.is_empty(),
                "Forward (Alt+Right)",
                |this, cx| this.step(true, cx),
            ),
            (
                "up",
                icons::ARROW_UP,
                self.place.up().is_some(),
                "Up (Backspace)",
                |this, cx| this.up(cx),
            ),
            (
                "again",
                icons::REFRESH,
                true,
                "Read it again",
                |this, cx| {
                    // Edits are not lost to it.
                    if this.is_dirty(cx) {
                        this.load(this.place.clone(), cx);
                        this.look(cx);
                    } else {
                        this.read_again(cx);
                    }
                },
            ),
        ];
        for (id, glyph, on, about, f) in ways {
            let button = page::tool(format!("asset-{id}"), glyph, None, on, false);
            bar = bar.child(tip(button, about.to_owned()).when(on, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
            }));
        }
        let last = self.crumbs.len().saturating_sub(1);
        // The whole way there is long: what is above is reached a step at a time.
        let from = self.crumbs.len().saturating_sub(5);
        let crumbs = self
            .crumbs
            .iter()
            .enumerate()
            .skip(from)
            .map(|(i, (name, place))| {
                let place = place.clone();
                let part = div()
                    .id(("asset-crumb", i))
                    .px(px(4.))
                    .rounded(px(3.))
                    .child(name.clone())
                    .when(i < last, |d| {
                        d.cursor_pointer()
                            .text_color(theme::description_foreground())
                            .hover(|s| s.bg(theme::list_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| this.go(place.clone(), cx)))
                    });
                div()
                    .flex()
                    .items_center()
                    .when(i > from, |d| d.child(icon(icons::CHEVRON_RIGHT, px(12.))))
                    .child(part)
            });
        let crumbs: Vec<_> = crumbs.collect();
        bar = bar.child(
            div()
                .flex()
                .items_center()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .children(crumbs),
        );
        let Some(map) = self.map(cx) else {
            return bar.into_any_element();
        };
        let m = map.read(cx);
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
            let button = page::tool(format!("asset-{what}"), glyph, None, of.is_some(), false);
            bar = bar.child(tip(button, text).when(of.is_some(), |d| {
                d.on_click(cx.listener(move |this, _, _, cx| this.undo(redoes, cx)))
            }));
        }
        let dirty = !m.dirty.is_empty();
        let text = match dirty {
            true => format!("Save {} (Ctrl+S)", m.dirty.join(", ")),
            false => "No unsaved edits".into(),
        };
        let save = page::tool("asset-save", icons::SAVE, Some("Save".into()), dirty, false);
        let more = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            super::save_items(menu, &map)
        };
        bar.child(tip(save, text).when(dirty, |d| {
            d.on_click(cx.listener(|this, _, _, cx| this.save(cx)))
        }))
        .child(page::more("asset-more").dropdown_menu(more))
        .into_any_element()
    }

    fn list_part(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.shown_entries(cx);
        let mut kinds: Vec<(Kind, usize)> = Vec::new();
        for e in self.entries.iter() {
            match kinds.iter_mut().find(|k| k.0 == e.kind) {
                Some(k) => k.1 += 1,
                None => kinds.push((e.kind, 1)),
            }
        }
        let weak = cx.entity().downgrade();
        let label = match self.only {
            Some(k) => format!("Kind: {}", k.name()),
            None => "Every kind".into(),
        };
        let (only, pick) = (self.only, weak.clone());
        let filter = page::picker("asset-kind", label).dropdown_menu(move |mut menu, _, _| {
            let all = std::iter::once((None, "Every kind".to_owned()));
            let each = kinds
                .iter()
                .map(|(k, n)| (Some(*k), format!("{} ({n})", k.name())));
            for (to, name) in all.chain(each) {
                let weak = pick.clone();
                menu = menu.item(PopupMenuItem::new(name).checked(to == only).on_click(
                    move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.only = to;
                            cx.notify();
                        });
                    },
                ));
            }
            menu
        });
        let empty = rows.is_empty().then(|| {
            let text = match (&self.problem, &self.going) {
                (Some(p), _) => page::problem(p.clone()),
                (_, Some(_)) => page::muted("Reading…"),
                _ if self.entries.is_empty() => page::muted("There is nothing in it."),
                _ => page::muted("Nothing matches."),
            };
            div().p(px(12.)).child(text)
        });
        let chosen = self.chosen.clone();
        let list = uniform_list("asset-list", rows.len(), move |range, _, _| {
            range
                .map(|i| {
                    let e = rows[i].clone();
                    let of = (e.place, e.thing);
                    let on = chosen.as_ref() == Some(&of);
                    let opens = e.kind.is_open() && of.1.is_none();
                    let detail = match (e.detail.is_empty(), e.kind) {
                        (false, _) => e.detail,
                        (_, Kind::Folder | Kind::Group) => String::new(),
                        _ => sized(e.size),
                    };
                    let (weak, whole) = (weak.clone(), format!("{} ({})", e.name, e.kind.name()));
                    div()
                        .id(("asset-row", i))
                        .h(px(22.))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::list_hover()))
                        .when(on, |d| d.bg(theme::list_active_selection()))
                        .child(icon(glyph(e.kind), px(14.)))
                        .child(div().flex_1().min_w_0().truncate().child(e.name))
                        .child(page::muted(detail).flex_none().text_size(px(11.)))
                        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
                        .on_click(move |e, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if e.click_count() == 2 && opens {
                                    this.go(of.0.clone(), cx);
                                } else {
                                    this.choose(Some(of.clone()), cx);
                                }
                                this.focus.focus(window, cx);
                            });
                        })
                })
                .collect()
        })
        .track_scroll(&self.list)
        .flex_1();
        div()
            .w(px(self.list_width))
            .flex_none()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(6.))
            .pt(px(6.))
            .child(
                div()
                    .px(px(8.))
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.query).small().cleanable(true)),
                    )
                    .child(filter),
            )
            .children(empty)
            .child(list)
            .into_any_element()
    }
}

/// Lets go of a package this page kept open.
fn leave(map: &Entity<Map>, cx: &mut App) {
    map.update(cx, |m, _| m.pages -= 1);
    if map.read(cx).pages == 0 {
        maps::close(map, cx);
    }
}

/// The folder files are written to first: that of the file on the computer that is shown.
pub fn near(path: &Path) -> PathBuf {
    let own = map_editor::store::split(path).map(|s| s.0);
    let own = own.as_deref().unwrap_or(path);
    own.parent().unwrap_or(Path::new("")).to_owned()
}

impl Focusable for AssetPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AssetPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .track_focus(&self.focus)
            .key_context("AssetViewer")
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.));
        let sizing = self.sizing.is_some();
        let sash = parts::page_sash(
            "asset-list-sash",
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
        let list = self.list_part(cx);
        let list = div()
            .id("asset-keys")
            .flex()
            .flex_none()
            .min_h_0()
            .child(list);
        let preview = self.preview(window, cx);
        let side = self.side(window, cx);
        root.on_key_down(cx.listener(|this, e, window, cx| {
            // Only what is not typed into an input, nor for a view in the middle.
            if this.focus.is_focused(window) {
                this.press(e, cx);
            }
        }))
        .child(self.toolbar(cx))
        .child(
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
                            this.list_width = (width + x - from).clamp(200., 700.);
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
                .child(list)
                .child(sash)
                .child(div().flex_1().min_w_0().h_full().child(preview))
                .children(side),
        )
    }
}
