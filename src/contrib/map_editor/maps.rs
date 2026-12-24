//! The open maps. The page and Claude's tools work on the same ones, so an edit by either shows in the other, and
//! undo takes back whichever was last.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use gpui_kit::{App, AppContext, Context, Entity, Global};
use map_editor::{
    actions, arrange,
    crowd::Crowd,
    guest::Outline,
    radar::{self, Blip, Plan},
    recovery,
    scene::Scene,
    session::Session,
    zipper::{edits::Changed, mission, package::Package},
};
use serde_json::Value;

use super::viewport::CHANNEL;
use crate::{
    base::app_folder,
    platform::{configuration, notifications},
};

/// How many minutes unsaved edits are kept after.
const AUTOSAVE: &str = "mapEditor.autosaveMinutes";
const MINUTE: Duration = Duration::from_secs(60);
/// The picture of the map from above is drawn again so long after an edit.
const PLAN_REST: Duration = Duration::from_millis(400);

/// What a map's own tables say, read when it changed.
pub struct Notes {
    /// As `mission::actions` gives them.
    pub actions: Value,
    /// As `mission::tables` gives them.
    pub tables: Value,
    pub action_marks: Vec<(actions::Kind, String, [f32; 3], usize)>,
    /// The objectives with a place, and how high the ground is there.
    pub objectives: Vec<(Blip, f32)>,
    pub blips: Vec<Blip>,
    /// The characters where they start.
    pub crowd: Crowd,
    /// What is wrong with how it is laid out.
    pub layout: Vec<Value>,
    /// The paths and regions of a map that has any.
    pub outlines: Vec<Outline>,
}

impl Notes {
    fn of(p: &Package, scene: &Scene, before: Option<&Notes>) -> Self {
        let actions = mission::actions(p).unwrap_or_default();
        let tables = mission::tables(p).unwrap_or_default();
        let ground = |b: &Blip| {
            let g = scene.ground([b.x, 1e5, b.z], &Default::default());
            g.map_or(scene.min[1], |g| g.y)
        };
        Self {
            action_marks: radar::action_marks(&actions),
            objectives: radar::objectives(&tables)
                .into_iter()
                .map(|b| {
                    let y = ground(&b);
                    (b, y)
                })
                .collect(),
            blips: radar::blips(scene, &tables, &actions),
            layout: arrange::check(scene),
            outlines: p.guest.as_ref().map_or(Vec::new(), |g| g.outlines()),
            crowd: Crowd::of(p, &tables, scene, before.map(|b| &b.crowd)),
            actions,
            tables,
        }
    }
}

pub struct Map {
    /// What tools call it: map1, map2…
    pub id: String,
    pub session: Session,
    /// It ready to draw; a moment behind an edit.
    pub scene: Option<Arc<Scene>>,
    pub notes: Option<Arc<Notes>>,
    /// The map from above; a moment behind the scene.
    pub plan: Option<Arc<Plan>>,
    /// What `radar::stamp` says of the scene.
    stamp: u64,
    planning: bool,
    /// Why there is no scene.
    pub problem: Option<String>,
    /// The files with unsaved edits.
    pub dirty: Vec<String>,
    /// How many tabs show it.
    pub pages: usize,
    /// The revision `scene` is of, once it is made.
    built: Option<u64>,
    building: bool,
    /// The revision whose edits are kept for after a crash.
    kept: Option<u64>,
}

#[derive(Default)]
struct Maps {
    list: Vec<Entity<Map>>,
    count: usize,
}
impl Global for Maps {}

pub fn list(cx: &App) -> Vec<Entity<Map>> {
    cx.try_global::<Maps>()
        .map(|m| m.list.clone())
        .unwrap_or_default()
}

fn at(path: &Path, cx: &App) -> Option<Entity<Map>> {
    list(cx)
        .into_iter()
        .find(|m| m.read(cx).session.path() == path)
}

/// The map a tool means: by its id or path, or the only one there is.
pub fn find(name: Option<&str>, cx: &App) -> Result<Entity<Map>, String> {
    let all = list(cx);
    let Some(name) = name else {
        return match all.as_slice() {
            [one] => Ok(one.clone()),
            [] => Err("No map is open: use assets_open.".into()),
            _ => Err("Several maps are open: pass session (assets_sessions lists them).".into()),
        };
    };
    all.into_iter()
        .find(|m| {
            let m = m.read(cx);
            m.id == name || m.session.path() == Path::new(name)
        })
        .ok_or_else(|| {
            format!("No map {name} is open: assets_sessions lists them, assets_open opens one.")
        })
}

/// Opens a map, or finds it open. One that was changed on disk since, and has no edits here, is read again.
pub fn open(
    path: PathBuf,
    cx: &mut App,
    done: impl FnOnce(Result<Entity<Map>, String>, &mut App) + 'static,
) {
    if let Some(map) = at(&path, cx) {
        let m = map.read(cx);
        if !m.dirty.is_empty() || !m.session.is_stale() {
            return done(Ok(map), cx);
        }
    }
    let read = cx
        .background_executor()
        .spawn(async move { Session::open(&path) });
    cx.spawn(async move |cx| {
        let read = read.await;
        cx.update(|cx| match read {
            Ok(session) => {
                let map = add(session, cx);
                done(Ok(map), cx)
            }
            Err(e) => done(Err(e), cx),
        });
    })
    .detach();
}

fn add(mut session: Session, cx: &mut App) -> Entity<Map> {
    session.prefabs = prefab_folder();
    session.presets = preset_folder();
    // Another may have opened it meanwhile, or it is read again.
    if let Some(map) = at(session.path(), cx) {
        map.update(cx, |m, cx| {
            if m.dirty.is_empty() && m.session.is_stale() {
                let revision = m.session.revision + 1;
                m.session = session;
                m.session.revision = revision;
                (m.scene, m.plan) = (None, None);
                m.changed(cx);
            }
        });
        return map;
    }
    let maps = cx.default_global::<Maps>();
    maps.count += 1;
    let id = format!("map{}", maps.count);
    let map = cx.new(|cx| {
        let mut map = Map {
            id,
            session,
            scene: None,
            notes: None,
            plan: None,
            stamp: 0,
            planning: false,
            problem: None,
            dirty: Vec::new(),
            pages: 0,
            built: None,
            building: false,
            kept: None,
        };
        map.changed(cx);
        map
    });
    cx.global_mut::<Maps>().list.push(map.clone());
    offer(&map, cx);
    map
}

/// Where prefabs are kept, for every map.
pub fn prefab_folder() -> Option<PathBuf> {
    app_folder::folder().map(|d| d.join("map-prefabs"))
}

/// Where the user's presets for characters are kept.
pub fn preset_folder() -> Option<PathBuf> {
    app_folder::folder().map(|d| d.join("character-presets"))
}

/// Where unsaved edits are kept, for when MapEditor ends before they are saved.
fn kept_folder() -> Option<PathBuf> {
    match KEPT_IN.get() {
        Some(dir) => Some(dir.clone()),
        None => app_folder::folder().map(|d| d.join("map-autosave")),
    }
}

/// The folder of the program the editor is in, when that is not MapEditor.
static KEPT_IN: OnceLock<PathBuf> = OnceLock::new();

pub fn keep_edits_in(dir: PathBuf) {
    let _ = KEPT_IN.set(dir);
}

/// Offers to put back the edits of a map that MapEditor ended with before they were saved.
fn offer(map: &Entity<Map>, cx: &mut App) {
    let path = map.read(cx).session.path().to_owned();
    let Some(kept) = kept_folder().map(|d| recovery::file_of(&d, &path)) else {
        return;
    };
    if !kept.is_file() {
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let text =
        format!("MapEditor ended before the last edits of {name} were saved. They were kept.");
    let map = map.downgrade();
    notifications::with_action(cx, text, "Restore", move |_, cx| {
        let done = map.update(cx, |m, cx| {
            recovery::restore(&mut m.session, &kept)?;
            // They are this map's from here on, to be kept or thrown away with its other edits.
            m.kept = Some(m.session.revision);
            m.changed(cx);
            Ok(())
        });
        if let Ok(Err::<(), String>(e)) = done {
            notifications::error(cx, e, CHANNEL);
        }
    });
}

/// Keeps the unsaved edits of every map that has new ones.
fn keep_edits(cx: &mut App) {
    let Some(dir) = kept_folder() else { return };
    for map in list(cx) {
        let m = map.read(cx);
        let revision = m.session.revision;
        if m.kept == Some(revision) {
            continue;
        }
        if m.dirty.is_empty() {
            map.update(cx, |m, _| m.forget_kept());
            continue;
        }
        let (session, dir) = (m.session.clone(), dir.clone());
        let work = cx
            .background_executor()
            .spawn(async move { recovery::write(&session, &dir) });
        cx.spawn(async move |cx| {
            // One that could not be written is tried again the next time.
            let Ok(path) = work.await else { return };
            cx.update(|cx| {
                let is_open = list(cx).contains(&map);
                map.update(cx, |m, _| m.kept = Some(revision));
                if !is_open || map.read(cx).dirty.is_empty() {
                    let _ = std::fs::remove_file(path);
                }
            });
        })
        .detach();
    }
}

/// Keeps unsaved edits every so many minutes, as the setting has it.
pub fn keep_edits_often(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut waited = 0.;
        loop {
            cx.background_executor().timer(MINUTE).await;
            waited += 1.;
            cx.update(|cx| {
                let every = configuration::get_f64(cx, AUTOSAVE);
                if every > 0. && waited >= every {
                    waited = 0.;
                    keep_edits(cx);
                }
            });
        }
    })
    .detach();
}

/// Forgets a map, with its unsaved edits.
pub fn close(map: &Entity<Map>, cx: &mut App) {
    map.update(cx, |m, _| m.forget_kept());
    cx.default_global::<Maps>().list.retain(|m| m != map);
}

impl Map {
    /// Removes the edits that were kept of it: they are saved now, or not wanted.
    fn forget_kept(&mut self) {
        if self.kept.take().is_some()
            && let Some(dir) = kept_folder()
        {
            let _ = std::fs::remove_file(recovery::file_of(&dir, self.session.path()));
        }
    }

    pub fn edit(&mut self, op: &Value, cx: &mut Context<Self>) -> Result<Value, String> {
        let answer = self.session.edit(op)?;
        self.changed(cx);
        Ok(answer)
    }

    /// Makes a change that was worked out already.
    pub fn change(
        &mut self,
        label: String,
        changed: Changed,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.session.change(label, changed)?;
        self.changed(cx);
        Ok(())
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let label = self.session.undo()?;
        self.changed(cx);
        Ok(label)
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let label = self.session.redo()?;
        self.changed(cx);
        Ok(label)
    }

    /// Undoes or makes again until as many edits are made.
    pub fn go_to_step(&mut self, step: usize, cx: &mut Context<Self>) -> Result<(), String> {
        while self.session.steps().1 > step {
            self.session.undo()?;
        }
        while self.session.steps().1 < step {
            self.session.redo()?;
        }
        self.changed(cx);
        Ok(())
    }

    /// Goes to another of the maps the package holds.
    pub fn go(&mut self, id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.session.go(id)?;
        self.plan = None;
        self.changed(cx);
        Ok(())
    }

    /// Looks at the map at another hour.
    pub fn set_hour(&mut self, hour: u32, cx: &mut Context<Self>) -> Result<(), String> {
        self.session.set_hour(hour)?;
        self.changed(cx);
        Ok(())
    }

    pub fn save(
        &mut self,
        to: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Result<Vec<PathBuf>, String> {
        let written = self.session.save(to)?;
        self.dirty = self.session.dirty();
        if self.dirty.is_empty() {
            self.forget_kept();
        }
        cx.notify();
        Ok(written)
    }

    /// Whether the scene is of the map as it is now.
    pub fn is_current(&self) -> bool {
        self.built == Some(self.session.revision)
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = self.session.dirty();
        self.build(cx);
        cx.notify();
    }

    /// Makes the scene, off the UI thread, and again when the map changed meanwhile.
    fn build(&mut self, cx: &mut Context<Self>) {
        if self.building || self.is_current() {
            return;
        }
        self.building = true;
        let (package, before) = (self.session.package.clone(), self.scene.clone());
        let notes = self.notes.clone();
        let revision = self.session.revision;
        let made = cx.background_executor().spawn(async move {
            let scene = Scene::build(&package, before.as_deref())?;
            let notes = Notes::of(&package, &scene, notes.as_deref());
            let stamp = radar::stamp(&package, &scene);
            Ok::<_, String>((scene, notes, stamp))
        });
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| {
                this.building = false;
                this.built = Some(revision);
                match made {
                    Ok((scene, notes, stamp)) => {
                        this.scene = Some(Arc::new(scene));
                        this.notes = Some(Arc::new(notes));
                        this.stamp = stamp;
                        this.problem = None;
                    }
                    Err(e) => {
                        this.scene = None;
                        this.problem = Some(e);
                    }
                }
                this.build(cx);
                this.draw_plan(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Draws the map from above when it looks different now, once the edits rest.
    fn draw_plan(&mut self, cx: &mut Context<Self>) {
        let old = self.plan.as_ref().is_none_or(|p| p.stamp != self.stamp);
        if self.planning || !self.is_current() || !old || self.scene.is_none() {
            return;
        }
        self.planning = true;
        let wait = self.plan.is_some().then_some(PLAN_REST);
        cx.spawn(async move |this, cx| {
            if let Some(wait) = wait {
                cx.background_executor().timer(wait).await;
            }
            // As the map is by now; when that is being made, this is called again after it.
            let of = this.update(cx, |this, _| {
                let of = this.scene.clone().filter(|_| this.is_current());
                this.planning = of.is_some();
                of.map(|s| (this.session.package.clone(), s, this.session.revision))
            });
            let Ok(Some((package, scene, revision))) = of else {
                return;
            };
            let drawn = cx
                .background_executor()
                .spawn(async move { Plan::of(&package, &scene) });
            let plan = Arc::new(drawn.await);
            let _ = this.update(cx, |this, cx| {
                this.planning = false;
                // Of another place of the package it is no use, and an edit has it drawn again.
                if this.plan.is_some() || this.session.revision == revision {
                    this.plan = Some(plan);
                }
                this.draw_plan(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
