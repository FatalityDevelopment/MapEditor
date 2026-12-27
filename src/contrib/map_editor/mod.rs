//! The Map Editor: SOCOM II's maps in 3D, with everything they place in a list, moved, copied, placed and deleted
//! with the mouse or by numbers, undone, and saved over the map, to a copy or as a memory card pack. The formats, the
//! edits and the drawing are the `map-editor` crate's; this is their page, and the MCP server that gives Claude the
//! same (tools.rs). Their models and textures (model_page.rs) and their characters' clips (anim_page.rs) have pages of
//! their own, on the same open package.
//!
//! `open_path` says which page a file opens in.

mod anim_page;
mod anim_side;
mod anim_view;
mod asset_look;
mod asset_page;
mod asset_side;
mod asset_tools;
mod export;
mod fields;
mod fx;
mod maps;
mod minimap;
mod model_page;
mod model_side;
mod model_view;
mod page;
mod play;
mod preferences;
mod recent;
mod screen;
mod side;
mod solid_view;
mod things;
mod tools;
mod uv_view;
mod viewport;
mod voice;
mod welcome;

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use futures::FutureExt;
use gpui_kit::{
    App, AppContext, Entity, Focusable, Global, Window,
    component::menu::{PopupMenu, PopupMenuItem},
};

use maps::Map;
use model_view::Named;
pub use tools::{INSTRUCTIONS as AI_INSTRUCTIONS, all as ai_tools};

use crate::{
    base::icons,
    platform::{
        commands::{self, Command},
        configuration,
        contributions::{self, EditorInput, EditorInstance},
        dialogs::{self, FileType},
        host::Host,
        keybindings,
        menus::{self, MenuEntry},
        notifications,
    },
    workbench::{editors, quick_input},
};

const EDITOR: &str = "mapEditor.map";
const MODEL_EDITOR: &str = "mapEditor.model";
const ANIM_EDITOR: &str = "mapEditor.animation";
const ASSET_VIEWER: &str = "mapEditor.assets";
const OPEN_ASSETS: &str = "mapEditor.openAssets";
const OPEN_ASSET_FOLDER: &str = "mapEditor.openAssetFolder";
const OPEN_CLIPS: &str = "mapEditor.openAnimations";
const OPEN_MODELS: &str = "mapEditor.openModels";
const BLUEPRINT: &str = "mapEditor.toggleBlueprint";
const CHOSEN: &str = "mapEditor.chosen";
const OPEN: &str = "mapEditor.openMap";
const OPEN_RECENT: &str = "mapEditor.openRecent";
const CLEAR_RECENT: &str = "mapEditor.clearRecent";
const SHOW_WELCOME: &str = "mapEditor.showWelcome";
const OPEN_FOLDER: &str = "mapEditor.openMapFolder";

fn input(path: &Path) -> EditorInput {
    EditorInput {
        type_id: EDITOR,
        resource: path.display().to_string().into(),
        title: path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
            .into(),
        icon: icons::GLOBE,
        // Its folder, which tells tabs of the same name apart.
        description: path.parent().map(|p| p.display().to_string().into()),
    }
}

/// Shows a map in its tab.
fn show(path: &Path, window: &mut Window, cx: &mut App) {
    recent::opened(EDITOR, path);
    editors::open_editor(input(path), true, window, cx);
}

fn model_input(path: &Path) -> EditorInput {
    let of = input(path);
    EditorInput {
        type_id: MODEL_EDITOR,
        title: format!("Models: {}", of.title).into(),
        icon: icons::LAYERS,
        ..of
    }
}

/// Shows a package's models, and one of them when it is named.
fn show_models(path: &Path, model: Option<Named>, window: &mut Window, cx: &mut App) {
    if let Some(model) = model {
        model_page::want(path, model, cx);
    }
    recent::opened(MODEL_EDITOR, path);
    editors::open_editor(model_input(path), true, window, cx);
}

fn anim_input(path: &Path) -> EditorInput {
    let of = input(path);
    EditorInput {
        type_id: ANIM_EDITOR,
        title: format!("Animations: {}", of.title).into(),
        icon: icons::PLAY_CIRCLE,
        ..of
    }
}

/// Shows a package's clips, on one of its characters when it is named.
fn show_clips(path: &Path, person: Option<Named>, window: &mut Window, cx: &mut App) {
    if let Some(person) = person {
        anim_page::want(path, person, cx);
    }
    recent::opened(ANIM_EDITOR, path);
    editors::open_editor(anim_input(path), true, window, cx);
}

fn asset_input(path: &Path) -> EditorInput {
    let of = input(path);
    EditorInput {
        type_id: ASSET_VIEWER,
        title: format!("Assets: {}", of.title).into(),
        icon: icons::LIBRARY,
        ..of
    }
}

/// Shows what is in a disc image, a folder or a file.
fn show_assets(path: &Path, window: &mut Window, cx: &mut App) {
    recent::opened(ASSET_VIEWER, path);
    editors::open_editor(asset_input(path), true, window, cx);
}

/// Opens it again in the editor it was open in.
fn open_in(editor: &str, path: &Path, window: &mut Window, cx: &mut App) {
    match editor {
        EDITOR => show(path, window, cx),
        MODEL_EDITOR => show_models(path, None, window, cx),
        ANIM_EDITOR => show_clips(path, None, window, cx),
        _ => show_assets(path, window, cx),
    }
}

/// Opens a file, a folder or a disc image in the page that fits it.
pub fn open_path(path: &Path, window: &mut Window, cx: &mut App) {
    open_in(editor_of(path), path, window, cx);
}

fn editor_of(path: &Path) -> &'static str {
    let ends = path.extension().unwrap_or_default().to_ascii_lowercase();
    match ends.to_str() {
        Some("zdb" | "cdb" | "zar" | "ssg" | "lvl") if !path.is_dir() => EDITOR,
        Some("img" | "dff") if !path.is_dir() => MODEL_EDITOR,
        _ => ASSET_VIEWER,
    }
}

/// What the program was given to open; without any, the Welcome page.
pub fn open_at_start(paths: &[PathBuf], window: &mut Window, cx: &mut App) {
    if paths.is_empty() && configuration::get_string(cx, "workbench.startupEditor") != "none" {
        welcome::show(window, cx);
    }
    for path in paths {
        open_path(path, window, cx);
    }
}

fn disc_types() -> [FileType; 1] {
    [FileType::new("PlayStation 2 disc image", &["iso"])]
}

/// The ways to save a package elsewhere than over its own files.
fn save_items(menu: PopupMenu, map: &Entity<Map>) -> PopupMenu {
    let (copy, disc, game) = (map.clone(), map.clone(), map.clone());
    menu.item(
        PopupMenuItem::new("Save to a Copy…").on_click(move |_, window, cx| {
            save_copy(&copy, window, cx);
        }),
    )
    .item(
        PopupMenuItem::new("Save to a New Disc Image…").on_click(move |_, window, cx| {
            save_disc(&disc, false, window, cx);
        }),
    )
    .item(
        PopupMenuItem::new("Play in the Emulator").on_click(move |_, window, cx| {
            play(&game, window, cx);
        }),
    )
}

/// What the pages of a package have in their menus: a look at its files, and the ways to save it.
fn package_items(menu: PopupMenu, map: &Entity<Map>) -> PopupMenu {
    let of = map.clone();
    let files = PopupMenuItem::new("Browse Its Files").on_click(move |_, window, cx| {
        let path = of.read(cx).session.path().to_owned();
        show_assets(&path, window, cx);
    });
    save_items(menu.item(files).separator(), map)
}

/// Asks for a file, or a folder for loose files, and writes the package's edits there.
fn save_copy(map: &Entity<Map>, window: &mut Window, cx: &mut App) {
    let (path, is_zdb) = {
        let p = &map.read(cx).session.package;
        (p.source.clone(), p.is_zdb)
    };
    let map = map.clone();
    let picked = if is_zdb {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let dir = asset_page::near(&path);
        let types = package_types();
        dialogs::save_file(window, cx, "Save To", &dir, &name, &types).boxed_local()
    } else {
        pick_folder("Save the Changed Files To", cx).boxed_local()
    };
    cx.spawn(async move |cx| {
        let Some(to) = picked.await else { return };
        cx.update(|cx| match map.update(cx, |m, cx| m.save(Some(&to), cx)) {
            Ok(_) => notifications::info(cx, format!("Saved a copy to {}.", to.display())),
            Err(e) => notifications::error(cx, e, viewport::CHANNEL),
        });
    })
    .detach();
}

/// Plays the map as it is now: from its own disc image, or with unsaved edits, or for a package that is not in one,
/// from a new one with the edits.
fn play(map: &Entity<Map>, window: &mut Window, cx: &mut App) {
    let m = map.read(cx);
    let own = map_editor::store::split(m.session.path()).map(|s| s.0);
    match own {
        Some(disc) if m.dirty.is_empty() => play::start(&disc, window, cx),
        None if m.dirty.is_empty() => notifications::info(
            cx,
            "It has no unsaved edits to put on a disc. Start the game's disc, or open the map from it.",
        ),
        _ => save_disc(map, true, window, cx),
    }
}

/// Asks for a new disc image, and first for the one it is a copy of when the package is not in one, and writes it.
/// Then the game is started from it, or that is offered.
fn save_disc(map: &Entity<Map>, plays: bool, window: &mut Window, cx: &mut App) {
    let map = map.clone();
    let own = map_editor::store::split(map.read(cx).session.path()).map(|s| s.0);
    window
        .spawn(cx, async move |cx| {
            let from = match own {
                Some(own) => own,
                None => {
                    let ask = cx.update(|window, cx| {
                        let title = "The Disc Image the Package Is From";
                        dialogs::open_file(window, cx, title, &disc_types())
                    });
                    let Ok(ask) = ask else { return };
                    let Some(from) = ask.await else { return };
                    from
                }
            };
            let ask = cx.update(|window, cx| {
                let stem = from.file_stem().unwrap_or_default().to_string_lossy();
                let name = format!("{stem} (edited).iso");
                let dir = from.parent().unwrap_or(Path::new(""));
                dialogs::save_file(
                    window,
                    cx,
                    "Save the New Disc Image To",
                    dir,
                    &name,
                    &disc_types(),
                )
            });
            let Ok(ask) = ask else { return };
            let Some(to) = ask.await else { return };
            let work = cx.update(|_, cx| {
                let text = format!(
                    "Writing {}: a whole disc is copied, which takes a while.",
                    to.display()
                );
                notifications::info(cx, text);
                let session = map.read(cx).session.clone();
                cx.background_executor()
                    .spawn(async move { session.save_disc(Some(&from), &to) })
            });
            let Ok(work) = work else { return };
            let done = work.await;
            let _ = cx.update(|window, cx| match done {
                Ok(done) => {
                    let names: Vec<_> = done.files.iter().map(|f| f.0.as_str()).collect();
                    let mut text =
                        format!("Wrote {} with {}.", done.path.display(), names.join(", "));
                    for w in &done.warnings {
                        text += " ";
                        text += w;
                    }
                    if plays {
                        notifications::info(cx, text);
                        return play::start(&done.path, window, cx);
                    }
                    notifications::with_action(cx, text, "Play", move |window, cx| {
                        play::start(&done.path, window, cx)
                    });
                }
                Err(e) => notifications::error(cx, e, viewport::CHANNEL),
            });
        })
        .detach();
}

/// What the list that is shown does with the line that is picked.
type Picked = Rc<dyn Fn(usize, &mut Window, &mut App)>;
#[derive(Default)]
struct Choosing(Option<Picked>);
impl Global for Choosing {}

/// Has one of several lines, each with what it is of, picked at the top of the window.
fn choose(
    placeholder: &'static str,
    lines: Vec<(String, String)>,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(usize, &mut Window, &mut App) + 'static,
) {
    cx.default_global::<Choosing>().0 = Some(Rc::new(then));
    let item = |(i, (name, of)): (usize, (String, String))| quick_input::QuickPickItem {
        label: name.into(),
        keys: None,
        keywords: vec![of.into()],
        run: commands::RunCommand::with_arg(CHOSEN, i.to_string()),
    };
    let items = lines.into_iter().enumerate().map(item).collect();
    quick_input::show(placeholder, items, window, cx);
}

/// Asks for a folder.
fn pick_folder(title: &'static str, cx: &mut App) -> impl Future<Output = Option<PathBuf>> + use<> {
    let picked = dialogs::prompt_for_paths(
        cx,
        gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(title.into()),
        },
    );
    async move {
        match picked.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            _ => None,
        }
    }
}

fn package_types() -> [FileType; 1] {
    [FileType {
        name: "Maps".into(),
        extensions: ["iso", "zdb", "cdb", "zar", "ssg", "lvl", "img", "dff"]
            .map(Into::into)
            .to_vec(),
    }]
}

/// Puts the editor into a host's window: what it registers is left in the registries for the host to take over. The
/// settings are the host's to show, and what only MapEditor's own window has (Welcome, recent files, keys) is left out.
pub fn activate_in(host: Host, cx: &mut App) {
    maps::keep_edits_in(host.autosave.clone());
    cx.set_global(host);
    activate_editor(cx);
}

/// The open maps and packages: where each is, its session's id and whether it has unsaved edits.
pub fn open_maps(cx: &App) -> Vec<(PathBuf, String, bool)> {
    let of = |m: &Entity<Map>| {
        let m = m.read(cx);
        (
            m.session.path().to_owned(),
            m.id.clone(),
            !m.dirty.is_empty(),
        )
    };
    maps::list(cx).iter().map(of).collect()
}

/// The pages, the commands that open them and the AI tools.
fn activate_editor(cx: &mut App) {
    maps::keep_edits_often(cx);
    contributions::register_editor_type(cx, EDITOR, |input, window, cx| {
        let path = input.resource.to_string();
        let view = cx.new(|cx| page::MapPage::new(path.into(), window, cx));
        let mut instance = EditorInstance::new(view.clone());
        let (dirty, save) = (view.clone(), view.clone());
        instance.is_dirty = Some(Rc::new(move |cx| dirty.read(cx).is_dirty(cx)));
        instance.save = Some(Rc::new(move |_, cx| {
            save.update(cx, |p, cx| p.save(cx));
        }));
        instance.focus = Some(Rc::new(move |window, cx| {
            view.read(cx).focus_handle(cx).focus(window, cx)
        }));
        instance
    });
    contributions::register_named_editor(cx, EDITOR, input);
    contributions::register_editor_type(cx, MODEL_EDITOR, |input, window, cx| {
        let path = input.resource.to_string();
        let view = cx.new(|cx| model_page::ModelPage::new(path.into(), window, cx));
        let mut instance = EditorInstance::new(view.clone());
        let (dirty, save) = (view.clone(), view.clone());
        instance.is_dirty = Some(Rc::new(move |cx| dirty.read(cx).is_dirty(cx)));
        instance.save = Some(Rc::new(move |_, cx| {
            save.update(cx, |p, cx| p.save(cx));
        }));
        instance.focus = Some(Rc::new(move |window, cx| {
            view.read(cx).focus_handle(cx).focus(window, cx)
        }));
        instance
    });
    contributions::register_named_editor(cx, MODEL_EDITOR, model_input);
    contributions::register_editor_type(cx, ANIM_EDITOR, |input, window, cx| {
        let path = input.resource.to_string();
        let view = cx.new(|cx| anim_page::AnimPage::new(path.into(), window, cx));
        let mut instance = EditorInstance::new(view.clone());
        let (dirty, save) = (view.clone(), view.clone());
        instance.is_dirty = Some(Rc::new(move |cx| dirty.read(cx).is_dirty(cx)));
        instance.save = Some(Rc::new(move |_, cx| {
            save.update(cx, |p, cx| p.save(cx));
        }));
        instance.focus = Some(Rc::new(move |window, cx| {
            view.read(cx).focus_handle(cx).focus(window, cx)
        }));
        instance
    });
    contributions::register_named_editor(cx, ANIM_EDITOR, anim_input);
    contributions::register_editor_type(cx, ASSET_VIEWER, |input, window, cx| {
        let path = input.resource.to_string();
        let view = cx.new(|cx| asset_page::AssetPage::new(path.into(), window, cx));
        let mut instance = EditorInstance::new(view.clone());
        let (dirty, save) = (view.clone(), view.clone());
        instance.is_dirty = Some(Rc::new(move |cx| dirty.read(cx).is_dirty(cx)));
        instance.save = Some(Rc::new(move |_, cx| {
            save.update(cx, |p, cx| p.save(cx));
        }));
        instance.focus = Some(Rc::new(move |window, cx| {
            view.read(cx).focus_handle(cx).focus(window, cx)
        }));
        instance
    });
    contributions::register_named_editor(cx, ASSET_VIEWER, asset_input);
    commands::register(
        cx,
        Command::with_arg(
            OPEN_ASSETS,
            "Open Disc or Asset File…",
            |path, window, cx| {
                if let Some(path) = path {
                    return show_assets(Path::new(path.as_ref()), window, cx);
                }
                let types = [
                    FileType::new(
                        "Discs and packages",
                        &[
                            "iso", "zdb", "cdb", "zar", "zed", "ssg", "lvl", "img", "dff",
                        ],
                    ),
                    FileType::new("Every file", &["*"]),
                ];
                let picked = dialogs::open_file(window, cx, "Open Disc or Asset File", &types);
                window
                    .spawn(cx, async move |cx| {
                        if let Some(path) = picked.await {
                            let _ = cx.update(|window, cx| show_assets(&path, window, cx));
                        }
                    })
                    .detach();
            },
        )
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::new(OPEN_ASSET_FOLDER, "Open Asset Folder…", |window, cx| {
            let picked = pick_folder("Open Asset Folder", cx);
            window
                .spawn(cx, async move |cx| {
                    if let Some(path) = picked.await {
                        let _ = cx.update(|window, cx| show_assets(&path, window, cx));
                    }
                })
                .detach();
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::with_arg(OPEN, "Open Map…", |path, window, cx| {
            if let Some(path) = path {
                return show(Path::new(path.as_ref()), window, cx);
            }
            let picked = dialogs::open_file(window, cx, "Open Map", &package_types());
            window
                .spawn(cx, async move |cx| {
                    if let Some(path) = picked.await {
                        let _ = cx.update(|window, cx| show(&path, window, cx));
                    }
                })
                .detach();
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::new(OPEN_FOLDER, "Open Map Folder…", |window, cx| {
            let picked = pick_folder("Open Map Folder", cx);
            window
                .spawn(cx, async move |cx| {
                    if let Some(path) = picked.await {
                        let _ = cx.update(|window, cx| show(&path, window, cx));
                    }
                })
                .detach();
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::with_arg(OPEN_MODELS, "Open Models…", |path, window, cx| {
            if let Some(path) = path {
                return show_models(Path::new(path.as_ref()), None, window, cx);
            }
            let picked = dialogs::open_file(window, cx, "Open Models", &package_types());
            window
                .spawn(cx, async move |cx| {
                    if let Some(path) = picked.await {
                        let _ = cx.update(|window, cx| show_models(&path, None, window, cx));
                    }
                })
                .detach();
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::with_arg(OPEN_CLIPS, "Open Animations…", |path, window, cx| {
            if let Some(path) = path {
                return show_clips(Path::new(path.as_ref()), None, window, cx);
            }
            let picked = dialogs::open_file(window, cx, "Open Animations", &package_types());
            window
                .spawn(cx, async move |cx| {
                    if let Some(path) = picked.await {
                        let _ = cx.update(|window, cx| show_clips(&path, None, window, cx));
                    }
                })
                .detach();
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::new(BLUEPRINT, "Toggle Blueprint Background", |_, cx| {
            screen::set_blueprint(!screen::is_blueprint(cx), cx)
        })
        .category("Map Editor"),
    );
    commands::register(
        cx,
        Command::with_arg(CHOSEN, "Choose", |line, window, cx| {
            let then = cx.default_global::<Choosing>().0.take();
            if let (Some(then), Some(Ok(i))) = (then, line.map(|l| l.parse())) {
                then(i, window, cx);
            }
        })
        .hidden(),
    );
    tools::activate(cx);
}

pub fn activate(cx: &mut App) {
    preferences::register(cx);
    welcome::register(cx);
    activate_editor(cx);
    let any = |_: &App| !recent::list().is_empty();
    commands::register(
        cx,
        Command::new(OPEN_RECENT, "Open Recent…", |window, cx| {
            let list = recent::list();
            let line = |r: &recent::Recent| {
                let (name, place) = r.name_and_place(cx);
                (format!("{name}  {place}"), String::new())
            };
            let lines = list.iter().map(line).collect();
            choose(
                "Open which again?",
                lines,
                window,
                cx,
                move |i, window, cx| {
                    if let Some(r) = list.get(i) {
                        open_in(&r.editor, &r.path, window, cx);
                    }
                },
            );
        })
        .category("File")
        .enabled(any),
    );
    commands::register(
        cx,
        Command::new(CLEAR_RECENT, "Clear Recently Opened", |_, cx| {
            recent::clear(cx)
        })
        .category("File")
        .enabled(any),
    );
    commands::register(
        cx,
        Command::new(SHOW_WELCOME, "Welcome", welcome::show).category("Help"),
    );
    for (order, command) in [
        OPEN,
        OPEN_FOLDER,
        OPEN_ASSETS,
        OPEN_ASSET_FOLDER,
        OPEN_RECENT,
    ]
    .into_iter()
    .enumerate()
    {
        menus::register(cx, MenuEntry::new("file", "2_open", order as f32, command));
    }
    for (order, command) in [OPEN_MODELS, OPEN_CLIPS].into_iter().enumerate() {
        menus::register(cx, MenuEntry::new("file", "3_parts", order as f32, command));
    }
    menus::register(
        cx,
        MenuEntry::new("view", "4_scene", 1., BLUEPRINT)
            .title("Blueprint Background")
            .checked(screen::is_blueprint),
    );
    menus::register(cx, MenuEntry::new("help", "0_welcome", 1., SHOW_WELCOME));
    keybindings::register(cx, "ctrl+o", OPEN);
    keybindings::register(cx, "ctrl+r", OPEN_RECENT);
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        IntoElement, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
    };
    use map_editor::{fixture::Folder, matrix::position_of, zipper::geo::At};
    use serde_json::{Value, json};

    use super::*;
    use crate::platform::ai_tools::{self, Answer};

    fn start(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            activate(cx);
        });
    }

    #[gpui_kit::test]
    fn another_program_can_have_the_editor(cx: &mut TestAppContext) {
        #[derive(Default)]
        struct Told(Vec<String>);
        impl Global for Told {}
        fn tell(cx: &mut App, what: impl Into<String>) {
            cx.default_global::<Told>().0.push(what.into());
        }
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            gpui_kit::component::init(cx);
            let host = Host {
                open_editor: |input, _, _, cx| tell(cx, format!("open {}", input.type_id)),
                run_command: |id, _, _, cx| tell(cx, format!("run {id}")),
                pick: |title, items, _, cx| tell(cx, format!("{title} {}", items.len())),
                ask: |_, value, then, window, cx| then(value.to_string(), window, cx),
                notify: |cx, _, text, _, _| tell(cx, text),
                log: |cx, text| tell(cx, text),
                setting: |_, key| json!(key.len()),
                set_setting: |cx, key, value| tell(cx, format!("{key} = {value}")),
                dialog: |_, _| Some(dialogs::Answer::Cancel),
                play: |console, _, _, cx| tell(cx, format!("play {console}")),
                autosave: std::env::temp_dir().join("map-editor-host-test"),
            };
            activate_in(host, cx);
            // The host's window has these, and shows the settings.
            assert!(commands::get(cx, OPEN).is_some() && commands::get(cx, OPEN_RECENT).is_none());
            assert!(ai_tools::find(cx, "assets_open").is_some());
            assert!(configuration::find(cx, "mapEditor.moveSpeed").is_none());
            assert_eq!(configuration::get(cx, "four"), json!(4));
            show_assets(Path::new("C:\\nowhere"), window, cx);
            screen::set_blueprint(true, cx);
            commands::execute("some.command", window, cx);
            notifications::info(cx, "said");
            crate::platform::output::log(cx, "logged");
            choose("Which?", vec![Default::default()], window, cx, |_, _, _| {});
            quick_input::prompt_with("Name", "a", |s, _, cx| tell(cx, s), window, cx);
            let told = &cx.global::<Told>().0;
            let all = [
                "open mapEditor.assets",
                "mapEditor.background = \"blueprint\"",
                "run some.command",
                "said",
                "logged",
                "Which? 1",
                "a",
            ];
            assert_eq!(told, &all);
        });
    }

    fn call(cx: &mut TestAppContext, name: &str, args: Value) -> Result<Answer, String> {
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let out = answer.clone();
        cx.update(|cx| {
            let tool = ai_tools::find(cx, name).expect(name);
            let done = Box::new(move |a: Result<Answer, String>, _: &mut App| {
                *out.borrow_mut() = Some(a);
            });
            (tool.run)(args, cx, done);
        });
        cx.run_until_parked();
        answer.take().expect("an answer")
    }

    fn json(answer: Result<Answer, String>) -> Value {
        serde_json::from_str(&answer.unwrap().text).unwrap()
    }

    #[gpui_kit::test]
    fn claude_reads_and_edits_an_open_map(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-tools");
        let path = folder.zdb();
        // Without a window: what a tool does, without the tab.
        cx.update(|cx| maps::open(path.clone(), cx, |m, _| assert!(m.is_ok())));
        cx.run_until_parked();
        let sessions = json(call(cx, "assets_sessions", json!({})));
        assert_eq!(sessions.as_array().unwrap().len(), 1);
        let scene = json(call(cx, "assets_map_scene", json!({ "kind": "clutter" })));
        let before = scene["instances"][0]["position"].clone();
        let to = json!([5.0, 0.0, -2.0]);
        let op = json!({ "op": "moveClutter", "clutterIndex": 0, "position": to });
        call(cx, "assets_edit", json!({ "op": op })).unwrap();
        let place = |cx: &mut TestAppContext| {
            json(call(cx, "assets_map_scene", json!({ "kind": "clutter" })))["instances"][0]["position"].clone()
        };
        assert_eq!(place(cx), to);
        let view = json!({ "clutterIndex": 0, "width": 200, "height": 100 });
        let picture = call(cx, "assets_view", view).unwrap();
        assert!(picture.png.is_some_and(|p| p.starts_with("iVBOR")));
        assert!(call(cx, "assets_close", json!({ "session": "map1" })).is_err());
        call(cx, "assets_undo", json!({})).unwrap();
        assert_eq!(place(cx), before);
        call(cx, "assets_close", json!({ "session": "map1" })).unwrap();
        assert!(call(cx, "assets_status", json!({})).is_err());
    }

    #[gpui_kit::test]
    fn a_location_of_combined_assault_opens_too(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-ca");
        let path = map_editor::ca::sample::write(&folder);
        let cx = cx.add_empty_window();
        let page = cx.update(|window, cx| {
            let page = cx.new(|cx| page::MapPage::new(path.clone(), window, cx));
            maps::open(path, cx, |m, _| assert!(m.is_ok()));
            page
        });
        let view = page.clone();
        cx.draw(
            Default::default(),
            gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(700.)),
            move |_, _| view.clone().into_any_element(),
        );
        cx.run_until_parked();
        let (map, view) = cx.update(|_, cx| {
            let view = page.read(cx).view().expect("the map is open");
            // Off to where the other map has nothing to see.
            view.update(cx, |v, _| v.screen.camera.eye = [1e6; 3]);
            (maps::list(cx)[0].clone(), view)
        });
        let plan = |cx: &VisualTestContext| map.read_with(cx, |m, _| m.plan.clone());
        let before = plan(cx).expect("drawn from above");
        let args = json!({ "map": "MP7DEM" });
        let now = json(call(cx, "assets_choose_map", args));
        assert_eq!(now["map"], "MP7DEM");
        // The other map is looked at whole, and has its own picture from above.
        assert!(view.read_with(cx, |v, _| v.screen.camera.eye[0] < 1e5));
        let after = plan(cx).expect("drawn from above");
        assert_ne!(after.stamp, before.stamp);
        let op = json!({ "op": "moveInstance", "placedIndex": 1, "position": [1, 2, 3] });
        call(cx, "assets_edit", json!({ "op": op })).unwrap();
        let scene = json(call(cx, "assets_map_scene", json!({})));
        assert_eq!(scene["instances"][1]["position"], json!([1.0, 2.0, 3.0]));
        assert_eq!(scene["instances"][3]["movable"], false);
        let view = json!({ "placedIndex": 1, "width": 200, "height": 100 });
        assert!(call(cx, "assets_view", view).unwrap().png.is_some());
        let m = json(call(
            cx,
            "assets_list_models",
            json!({ "kind": "character" }),
        ));
        assert_eq!(m.as_array().unwrap().len(), 1);
        let to = folder.0.join("made");
        std::fs::create_dir_all(&to).unwrap();
        let args = json!({ "model": m[0]["name"], "folder": to, "pack": "mguard" });
        let e = call(cx, "assets_export_model", args.clone()).err().unwrap();
        assert!(e.contains("mapEditor.socom2"), "{e}");
        let run = map_editor::convert::sample::run(&folder);
        cx.update(|_, cx| {
            configuration::set_unsaved(cx, "mapEditor.socom2", json!(run.to_string_lossy()))
        });
        let made = json(call(cx, "assets_export_model", args));
        assert_eq!(made["kind"], "character");
        assert!(to.join("MGUARD.CDB").is_file());
    }

    #[test]
    fn each_file_opens_in_the_page_that_fits_it() {
        let of = |p: &str| editor_of(Path::new(p));
        assert_eq!(of("C:/maps/M51.ZDB"), EDITOR);
        assert_eq!(of("gta3.img"), MODEL_EDITOR);
        assert_eq!(of("SOCOM.iso"), ASSET_VIEWER);
        assert_eq!(of("C:/maps"), ASSET_VIEWER);
    }

    #[gpui_kit::test]
    fn the_page_moves_what_is_dragged(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-page");
        let path = folder.zdb();
        let (page, cx) = cx.add_window_view(|window, cx| page::MapPage::new(path, window, cx));
        cx.simulate_resize(size(px(1000.), px(700.)));
        cx.run_until_parked();
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let view = page.read_with(cx, |p, _| p.view().expect("the map is open"));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        // The first crate, from near.
        let place = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| {
                let all = m.session.package.instances().unwrap();
                let i = all
                    .iter()
                    .position(|i| i.kind == map_editor::zipper::geo::Kind::Reference)
                    .unwrap();
                (all[i].at, all[i].model.clone(), position_of(&all[i].matrix))
            })
        };
        let (at, model, before) = place(cx);
        assert!(matches!(at, At::Geo(_)));
        view.update(cx, |v, cx| {
            v.select(vec![things::Pick::Placed { at, model }], cx);
            v.frame_selected(cx);
        });
        rest(cx);
        // Its arrow along X.
        let (from, to) = view.read_with(cx, |v, _| {
            let on = |far: f32| v.on_screen([before[0] + far, before[1], before[2]]);
            let long = v.arrow(before);
            (on(long * 0.7), on(long * 0.7 + 3.))
        });
        let [from, to] = [from, to].map(|[x, y]| point(px(x), px(y)));
        cx.simulate_mouse_move(from, None, Modifiers::default());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        rest(cx);
        let (_, _, after) = place(cx);
        assert!(
            (after[0] - before[0] - 3.).abs() < 0.3,
            "{before:?} {after:?}"
        );
        assert!((after[1], after[2]) == (before[1], before[2]));
        assert!(page.read_with(cx, |p, cx| p.is_dirty(cx)));
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        assert_eq!(place(cx).2, before);
        // A click on it from where it is seen selects it again.
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.selected.is_empty()));
        let [x, y] = view.read_with(cx, |v, _| {
            v.on_screen([before[0], before[1] + 0.5, before[2]])
        });
        cx.simulate_click(point(px(x), px(y)), Modifiers::default());
        rest(cx);
        assert!(view.read_with(cx, |v, _| !v.selected.is_empty()));
        cx.simulate_keystrokes("ctrl-d");
        rest(cx);
        let count = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| m.session.package.instances().unwrap().len())
        };
        let more = count(cx);
        cx.simulate_keystrokes("delete");
        rest(cx);
        assert_eq!(count(cx), more - 1);
    }

    #[gpui_kit::test]
    fn the_minimap_and_the_marks_go_to_what_they_show(cx: &mut TestAppContext) {
        use map_editor::radar::Mark;
        start(cx);
        let folder = Folder::new("studio-minimap");
        let path = folder.zdb();
        let (page, cx) = cx.add_window_view(|window, cx| page::MapPage::new(path, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(600));
            cx.run_until_parked();
        };
        rest(cx);
        rest(cx);
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let (view, minimap) = page.read_with(cx, |p, _| (p.view().unwrap(), p.minimap()));
        if !minimap.read_with(cx, |m, _| m.on) {
            minimap.update(cx, |m, cx| m.toggle(cx));
        }
        if minimap.read_with(cx, |m, _| m.north_up) {
            minimap.update(cx, |m, cx| m.turn_north_up(cx));
        }
        rest(cx);
        let dial = |cx: &mut VisualTestContext| minimap.read_with(cx, |m, cx| m.dial(cx).unwrap());
        // The camera starts beside the map, which is all on it nevertheless.
        let now = dial(cx);
        for x in [-90., 90.] {
            let [x, y] = now.at(x, 0., 100.);
            assert!(x.hypot(y) < 100., "{now:?}");
        }
        let middle = cx
            .debug_bounds("map-minimap")
            .expect("it is drawn")
            .center();
        let on = |[x, y]: [f32; 2]| middle + point(px(x), px(y));

        // A click on a start selects it, and has it in the middle of the view.
        let blip = map.read_with(cx, |m, _| {
            let all = &m.notes.as_ref().unwrap().blips;
            let is = |m: Mark| !matches!(m, Mark::Objective | Mark::Action);
            all.iter().find(|b| is(b.mark)).unwrap().clone()
        });
        cx.simulate_click(on(now.at(blip.x, blip.z, 100.)), Modifiers::default());
        rest(cx);
        view.read_with(cx, |v, cx| {
            assert!(matches!(v.selected[..], [things::Pick::Point(_)]));
            assert_eq!(v.selected_places(cx), [[blip.x, blip.z]]);
            let [w, h] = v.screen.size().map(|s| s as f32 / 2.);
            let scene = v.scene(cx).unwrap();
            let at = position_of(&scene.items[v.selected[0].item(&scene).unwrap()].matrix);
            let [x, y, _] = v.screen.camera.project(at, v.screen.size()).unwrap();
            assert!((x - w).abs() < 2. && (y - h).abs() < 2., "{x} {y}");
        });

        // A drag takes the camera along, and the radar stays under the mouse until it is let go.
        let eye = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.screen.camera.eye);
        let far = |cx: &mut VisualTestContext| {
            let (d, notes) = (dial(cx), map.read_with(cx, |m, _| m.notes.clone().unwrap()));
            let free = |at: &[f32; 2]| d.near(&notes.blips, *at, 100., 8.).is_empty();
            let mut all = (0..36).map(|i| (i as f32 * 0.175).sin_cos());
            all.find_map(|(s, c)| Some([s * 60., c * 60.]).filter(free))
                .expect("somewhere without a blip")
        };
        let from = far(cx);
        let before = dial(cx);
        cx.simulate_mouse_down(on(from), MouseButton::Left, Modifiers::default());
        let first = eye(cx);
        cx.simulate_mouse_move(on([0., 0.]), Some(MouseButton::Left), Modifiers::default());
        assert_ne!(eye(cx), first);
        assert_eq!(dial(cx), before);
        cx.simulate_mouse_up(on([0., 0.]), MouseButton::Left, Modifiers::default());
        rest(cx);
        assert!(!view.read_with(cx, |v, _| v.is_pressed()));
        // The corners beside the round go nowhere.
        let still = eye(cx);
        cx.simulate_click(on([-92., -92.]), Modifiers::default());
        assert_eq!(eye(cx), still);
        // Nearer, but not without end.
        let wide = dial(cx).range;
        minimap.update(cx, |m, cx| m.zoom(0.7, cx));
        assert!(dial(cx).range < wide);
        minimap.update(cx, |m, cx| {
            m.zoom(1e-9, cx);
            m.turn_north_up(cx)
        });
        assert!(dial(cx).range > 10. && dial(cx).yaw == 0.);
        minimap.update(cx, |m, cx| m.turn_north_up(cx));

        // A click on a mark opens what it is of, and leaves the selection as it is.
        view.update(cx, |v, cx| v.frame_all(cx));
        rest(cx);
        let mark = view.read_with(cx, |v, cx| {
            let marks = v.marks_in_sight(cx);
            let [x, y] = marks.first().expect("a mark").at;
            v.screen.bounds.get().unwrap().origin + point(px(x), px(y - 6.))
        });
        let selected = view.read_with(cx, |v, _| v.selected.clone());
        assert!(!selected.is_empty());
        cx.simulate_click(mark, Modifiers::default());
        rest(cx);
        page.read_with(cx, |p, _| {
            assert!(matches!(
                p.beside,
                page::Beside::Mission | page::Beside::Actions
            ))
        });
        assert_eq!(view.read_with(cx, |v, _| v.selected.clone()), selected);
        // That of an action is open even though something else is selected.
        view.update(cx, |_, cx| cx.emit(viewport::Go::Action(0)));
        rest(cx);
        page.read_with(cx, |p, _| {
            assert!(p.beside == page::Beside::Actions && p.action == Some(0))
        });

        // The picture of the map follows an edit of what stands on it.
        let plan = map.read_with(cx, |m, _| m.plan.as_ref().unwrap().stamp);
        view.update(cx, |v, cx| {
            let scene = v.scene(cx).unwrap();
            let crate_ = things::Pick::of(&scene, map_editor::scene::Target::Instance(1));
            v.select(crate_.into_iter().collect(), cx);
            v.move_by([20., 0., 0.], cx);
        });
        rest(cx);
        rest(cx);
        assert_ne!(
            map.read_with(cx, |m, _| m.plan.as_ref().unwrap().stamp),
            plan
        );
    }

    #[gpui_kit::test]
    fn what_is_typed_is_done_to_what_it_was_typed_for(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-typed");
        let path = folder.zdb();
        let (page, cx) = cx.add_window_view(|window, cx| page::MapPage::new(path, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        // Only the active window tells an input that it was left.
        cx.update(|window, _| window.activate_window());
        rest(cx);
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let view = page.read_with(cx, |p, _| p.view().unwrap());
        let places = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| -> Vec<[f32; 3]> {
                let all = m.session.package.instances().unwrap();
                all[1..].iter().map(|i| position_of(&i.matrix)).collect()
            })
        };
        let row = |cx: &mut VisualTestContext, i: usize, with: Modifiers| {
            let names = ["map-row-0", "map-row-1", "map-row-2", "map-row-3"];
            let at = cx.debug_bounds(names[i]).expect("a row").center();
            cx.simulate_click(at, with);
            rest(cx);
        };
        let before = places(cx);
        row(cx, 0, Modifiers::default());
        // Its X, and then the other crate is clicked without Enter.
        let field = cx.debug_bounds("field-X, Y, Z").expect("its place");
        let at = field.origin + point(px(100.), field.size.height / 2.);
        cx.simulate_click(at, Modifiers::default());
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("50");
        row(cx, 1, Modifiers::default());
        let after = places(cx);
        assert_eq!(after[0], [50., before[0][1], before[0][2]]);
        assert_eq!(after[1..], before[1..]);

        // The same when a start is clicked on the minimap, which selects it at once.
        row(cx, 1, Modifiers::default());
        let field = cx.debug_bounds("field-X, Y, Z").expect("its place");
        let at = field.origin + point(px(100.), field.size.height / 2.);
        cx.simulate_click(at, Modifiers::default());
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("70");
        let points = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| -> Vec<[f32; 2]> {
                let all = m.session.package.points();
                all.iter().map(|p| [p.x, p.z]).collect()
            })
        };
        let (props, starts) = (places(cx), points(cx));
        let minimap = page.read_with(cx, |p, _| p.minimap());
        let [x, y] = minimap.read_with(cx, |m, cx| {
            m.dial(cx).unwrap().at(starts[0][0], starts[0][1], 100.)
        });
        let middle = cx.debug_bounds("map-minimap").unwrap().center();
        cx.simulate_click(middle + point(px(x), px(y)), Modifiers::default());
        rest(cx);
        assert!(view.read_with(cx, |v, _| matches!(
            v.selected[..],
            [things::Pick::Point(_)]
        )));
        assert_eq!(points(cx), starts);
        assert_eq!(places(cx)[1], [70., props[1][1], props[1][2]]);

        // After a click on a panel the keys still are the view's.
        let panel = field.origin + point(px(4.), px(-60.));
        cx.simulate_click(panel, Modifiers::default());
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        assert_eq!(places(cx), props);

        // Shift takes the rows between, Ctrl one more or less.
        let count = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.selected.len());
        row(cx, 0, Modifiers::default());
        row(cx, 2, Modifiers::shift());
        assert_eq!(count(cx), 3);
        row(cx, 1, Modifiers::control());
        assert_eq!(count(cx), 2);

        // A step of the grid there and back, before the scene knows of the first.
        let before = places(cx);
        row(cx, 0, Modifiers::default());
        view.update(cx, |v, cx| {
            v.screen.camera.yaw = 80.;
            v.nudge(0., 1., 0., cx);
        });
        assert_eq!(places(cx)[0][0], before[0][0] - 4.);
        view.update(cx, |v, cx| v.nudge(0., -1., 0., cx));
        rest(cx);
        assert_eq!(places(cx), before);

        // Everything is selected, copied with its points, and pasted where the camera looks.
        let all = |cx: &mut VisualTestContext| {
            let points = map.read_with(cx, |m, _| m.session.package.points().len());
            (places(cx).len(), points)
        };
        let had = all(cx);
        view.update_in(cx, |v, window, cx| v.screen.focus.clone().focus(window, cx));
        cx.simulate_keystrokes("ctrl-a ctrl-c");
        assert_eq!(count(cx), had.0 + had.1);
        view.update(cx, |v, cx| {
            v.screen.camera = map_editor::render::Camera {
                eye: [60., 40., 90.],
                pitch: -80.,
                yaw: 0.,
                fov: 20.,
            };
            screen::Viewed::redraw(v, cx);
        });
        rest(cx);
        cx.simulate_keystrokes("ctrl-v");
        rest(cx);
        assert_eq!(all(cx), (had.0 * 2, had.1 * 2));
        assert_eq!(count(cx), had.0 + had.1);
        view.read_with(cx, |v, cx| {
            let at = v.selected_places(cx);
            let mean = |k: usize| at.iter().map(|p| p[k]).sum::<f32>() / at.len() as f32;
            let to = [mean(0) - 60., mean(1) - 83.];
            assert!(to.iter().all(|d| d.abs() < 40.), "{to:?}");
        });
    }

    #[gpui_kit::test]
    fn the_map_is_shown_as_it_was_last(cx: &mut TestAppContext) {
        use map_editor::{render::Shading, scene::Layer};
        start(cx);
        let folder = Folder::new("studio-kept");
        let path = folder.zdb();
        cx.update(|cx| maps::open(path, cx, |m, _| assert!(m.is_ok())));
        cx.run_until_parked();
        let map = cx.update(|cx| maps::list(cx)[0].clone());
        let new = |cx: &mut TestAppContext| cx.new(|cx| viewport::Viewport::new(map.clone(), cx));
        new(cx).update(cx, |v, _| {
            assert_eq!(v.hidden, [Layer::Sky, Layer::Collision]);
            (v.hidden, v.shading) = (vec![Layer::Clutter], Shading::Wire);
            (v.snap, v.grid, v.people) = (things::Snap::Corner, 16., false);
            v.remember();
        });
        new(cx).update(cx, |v, _| {
            assert_eq!(v.hidden, [Layer::Clutter]);
            assert_eq!(v.shading, Shading::Wire);
            assert_eq!(
                (v.snap, v.grid, v.people),
                (things::Snap::Corner, 16., false)
            );
        });
        crate::base::storage::set("mapEditor.view", Value::Null);
    }

    #[gpui_kit::test]
    fn several_things_are_worked_on_at_once(cx: &mut TestAppContext) {
        use viewport::Mode;
        start(cx);
        let folder = Folder::new("studio-many");
        let path = folder.zdb();
        let (page, cx) = cx.add_window_view(|window, cx| page::MapPage::new(path, window, cx));
        cx.simulate_resize(size(px(1000.), px(700.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let view = page.read_with(cx, |p, _| p.view().expect("the map is open"));
        let places = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| -> Vec<[f32; 3]> {
                let all = m.session.package.instances().unwrap();
                all[1..].iter().map(|i| position_of(&i.matrix)).collect()
            })
        };
        let before = places(cx);
        view.update(cx, |v, cx| {
            let [w, h] = v.screen.size().map(|s| s as f32);
            v.select_in([0., 0.], [w, h], cx);
            // The points stay.
            v.selected
                .retain(|p| matches!(p, things::Pick::Placed { .. }));
            v.move_by([0., 7., 0.], cx);
        });
        rest(cx);
        let after = places(cx);
        assert!(before.len() > 3 && after.iter().zip(&before).all(|(a, b)| a[1] == b[1] + 7.));
        view.update(cx, |v, cx| {
            v.drop_down(cx);
            v.duplicate(cx);
        });
        rest(cx);
        assert_eq!(places(cx).len(), before.len() * 2);
        assert_eq!(view.read_with(cx, |v, _| v.selected.len()), before.len());
        view.update(cx, |v, cx| v.delete(cx));
        rest(cx);
        assert_eq!(places(cx), before);

        // A stroke of the brush is one step, and is taken away again by the same.
        view.update(cx, |v, cx| {
            v.set_mode(Mode::Brush("tree".into()), cx);
            v.start_stroke("tree", cx);
            v.paint("tree", [-50., 0., -50.], false, cx);
            v.end_stroke("tree", cx);
        });
        rest(cx);
        let painted = places(cx).len() - before.len();
        assert!(painted > 3, "{painted}");
        view.update(cx, |v, cx| {
            v.start_stroke("tree", cx);
            v.paint("tree", [-50., 0., -50.], true, cx);
            v.end_stroke("tree", cx);
        });
        rest(cx);
        assert_eq!(places(cx).len(), before.len());
        // Every panel draws.
        for side in [
            page::Beside::Place,
            page::Beside::Actions,
            page::Beside::Mission,
            page::Beside::History,
        ] {
            page.update(cx, |p, cx| {
                p.beside = side;
                p.action = Some(0);
                p.unfolded = Some("actor 0".into());
                cx.notify();
            });
            rest(cx);
        }
        map.update(cx, |m, cx| m.go_to_step(0, cx)).unwrap();
        rest(cx);
        assert!(!page.read_with(cx, |p, cx| p.is_dirty(cx)));
    }

    #[gpui_kit::test]
    fn things_are_repeated_varied_and_replaced(cx: &mut TestAppContext) {
        use map_editor::{
            arrange::Repeat,
            matrix::{scale_of, yaw_of},
            scene::Target,
        };
        start(cx);
        let folder = Folder::new("studio-repeat");
        let path = folder.zdb();
        let (page, cx) = cx.add_window_view(|window, cx| page::MapPage::new(path, window, cx));
        cx.simulate_resize(size(px(1000.), px(1200.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let view = page.read_with(cx, |p, _| p.view().expect("the map is open"));
        let count = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| m.session.package.instances().unwrap().len())
        };
        let steps =
            |cx: &mut VisualTestContext| map.read_with(cx, |m, _| m.session.steps().0.len());
        let chosen = |cx: &mut VisualTestContext| {
            view.read_with(cx, |v, cx| v.chosen(&v.scene(cx).unwrap()))
        };
        let had = count(cx);
        let model = view.update(cx, |v, cx| {
            let scene = v.scene(cx).unwrap();
            let pick = things::Pick::of(&scene, Target::Instance(1));
            v.select(pick.into_iter().collect(), cx);
            v.copies = Repeat {
                count: 7,
                step: [6., 0., 0.],
                turn: 45.,
                ground: true,
            };
            scene.instances[1].model.clone()
        });
        rest(cx);
        let first = chosen(cx)[0].2;

        // A ring in one step, selected whole with the first.
        view.update(cx, |v, cx| v.repeat(cx));
        rest(cx);
        assert_eq!((count(cx), steps(cx)), (had + 7, 1));
        let ring = chosen(cx);
        assert_eq!(ring.len(), 8);
        let yaws: std::collections::HashSet<i32> = ring
            .iter()
            .map(|t| yaw_of(&t.2).round().rem_euclid(360.) as i32)
            .collect();
        assert_eq!(yaws.len(), 8);
        assert!(ring.iter().all(|t| (t.2[13] - first[13]).abs() < 1e-3));

        // Undone, the first is still selected.
        map.update(cx, |m, cx| m.undo(cx)).unwrap();
        rest(cx);
        assert_eq!((count(cx), chosen(cx).len()), (had, 1));
        // Copies in one place are not made.
        view.update(cx, |v, cx| {
            (v.copies.step, v.copies.turn) = ([0.; 3], 0.);
            v.repeat(cx);
        });
        rest(cx);
        assert_eq!(count(cx), had);

        // Varied, they stay where they are.
        view.update(cx, |v, cx| {
            (v.copies.step, v.varies.scale) = ([6., 0., 0.], [0.5, 2.]);
            v.repeat(cx);
        });
        rest(cx);
        let row = chosen(cx);
        view.update(cx, |v, cx| v.vary(cx));
        rest(cx);
        let varied = chosen(cx);
        for (a, b) in row.iter().zip(&varied) {
            assert_eq!(position_of(&a.2), position_of(&b.2));
            let size = scale_of(&b.2) / scale_of(&a.2);
            assert!((0.49..2.01).contains(&size), "{size}");
        }
        assert!(row.iter().zip(&varied).any(|(a, b)| a.2 != b.2));

        // Another model takes their places, and is what is selected.
        let other = if model == "tree" { "crate" } else { "tree" };
        view.update(cx, |v, cx| v.replace_model(other, cx));
        rest(cx);
        let now = chosen(cx);
        assert_eq!((now.len(), count(cx)), (row.len(), had + 7));
        for t in &now {
            assert!(matches!(&t.0, things::Pick::Placed { model, .. } if model == other));
            assert!(varied.iter().any(|v| v.2 == t.2));
        }
        map.update(cx, |m, cx| m.go_to_step(0, cx)).unwrap();
        rest(cx);

        // What was typed counts when the button is clicked without Enter, whether the window is told of it or not.
        for (active, copies) in [(false, 3), (true, 4)] {
            if active {
                cx.update(|window, _| window.activate_window());
            }
            view.update(cx, |v, cx| {
                let scene = v.scene(cx).unwrap();
                let pick = things::Pick::of(&scene, Target::Instance(1));
                v.select(pick.into_iter().collect(), cx);
            });
            rest(cx);
            let field = cx.debug_bounds("field-Count").expect("the panel");
            let at = field.origin + point(px(100.), field.size.height / 2.);
            cx.simulate_click(at, Modifiers::default());
            cx.simulate_keystrokes("ctrl-a");
            cx.simulate_input(&copies.to_string());
            let button = cx.debug_bounds("map-copies").expect("the button").center();
            cx.simulate_click(button, Modifiers::default());
            rest(cx);
            assert_eq!(count(cx), had + copies, "active: {active}");
            map.update(cx, |m, cx| m.go_to_step(0, cx)).unwrap();
            rest(cx);
        }
        rest(cx);
        assert!(!page.read_with(cx, |p, cx| p.is_dirty(cx)));
    }

    #[gpui_kit::test]
    fn a_model_is_changed_on_its_page(cx: &mut TestAppContext) {
        use map_editor::sculpt::Level;
        use model_view::Does;
        use screen::Viewed;
        start(cx);
        let folder = Folder::new("studio-models");
        let path = folder.zdb();
        let (page, cx) =
            cx.add_window_view(|window, cx| model_page::ModelPage::new(path.clone(), window, cx));
        cx.simulate_resize(size(px(1200.), px(900.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        // The page that is open shows the model that is asked for.
        let map = cx.update(|_, cx| maps::list(cx)[0].clone());
        let model = map.read_with(cx, |m, _| {
            Named::of(m.session.package.resolve("crate").unwrap())
        });
        cx.update(|_, cx| model_page::want(&path, model.clone(), cx));
        rest(cx);
        let (_, view, uv) = page.read_with(cx, |p, _| p.open.clone().unwrap());
        assert_eq!(
            view.read_with(cx, |v, _| v.model.clone()),
            Some(model.clone())
        );
        let corners = |cx: &mut VisualTestContext| {
            map.read_with(cx, |m, _| {
                let p = &m.session.package;
                let mut all = p.mesh(model.find(p).unwrap()).unwrap();
                let count: usize = all.iter().map(|c| c.triangles.len()).sum();
                let c = all.remove(0);
                (c.positions, c.uvs, count)
            })
        };
        let before = corners(cx);
        let screen_of = |cx: &mut VisualTestContext, at: [f32; 3]| {
            view.read_with(cx, |v, _| {
                let s = &v.screen;
                let [x, y, _] = s.camera.project(at, s.size()).unwrap();
                s.bounds.get().unwrap().origin + point(px(x), px(y))
            })
        };
        let drag = |cx: &mut VisualTestContext, from, to| {
            cx.simulate_mouse_move(from, None, Modifiers::default());
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            rest(cx);
        };
        // A click takes all of it, and its arrow moves it.
        let middle = view.read_with(cx, |v, _| {
            let w = v.work.as_ref().unwrap();
            let all = w.all(Level::Object, &Default::default());
            let [l, h] = w.bounds(&w.vertices(&all)).unwrap();
            [0, 1, 2].map(|k| (l[k] + h[k]) / 2.)
        });
        let at = screen_of(cx, middle);
        cx.simulate_click(at, Modifiers::default());
        rest(cx);
        let long = view.read_with(cx, |v, _| {
            use map_editor::gizmo::*;
            let (c, s) = (&v.screen.camera, v.screen.size());
            Gizmo::new(Tool::Move, c, s, Frame::world(middle), Kind::Free)
                .unwrap()
                .length()
        });
        let on = |far: f32| [middle[0] + far, middle[1], middle[2]];
        let (from, to) = (
            screen_of(cx, on(long * 0.7)),
            screen_of(cx, on(long * 0.7 + 1.)),
        );
        drag(cx, from, to);
        let after = corners(cx);
        for (a, b) in after.0.iter().zip(&before.0) {
            assert!(
                (a[0] - b[0] - 1.).abs() < 0.1 && a[1..] == b[1..],
                "{a:?} {b:?}"
            );
        }
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        assert_eq!(corners(cx).0, before.0);
        // A face pulled out has walls, and is what is selected after.
        cx.simulate_keystrokes("5");
        view.update(cx, |v, cx| v.select(Default::default(), cx));
        cx.simulate_click(at, Modifiers::default());
        rest(cx);
        assert_eq!(view.read_with(cx, |v, _| v.selected.faces.len()), 1);
        view.update(cx, |v, cx| v.face_edit("extrudeFaces", Some(1.), cx));
        rest(cx);
        assert_eq!(corners(cx).2, before.2 + 6);
        assert_eq!(view.read_with(cx, |v, _| v.selected.faces.len()), 1);
        cx.simulate_keystrokes("delete");
        rest(cx);
        assert_eq!(corners(cx).2, before.2 + 5);
        cx.simulate_keystrokes("ctrl-z ctrl-z");
        rest(cx);
        assert_eq!(corners(cx).2, before.2);
        cx.simulate_click(at, Modifiers::default());
        cx.simulate_keystrokes("i");
        rest(cx);
        assert_eq!(view.read_with(cx, |v, _| v.selected.faces.len()), 1);
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        // The texture under a brush.
        let texture = |cx: &mut VisualTestContext| {
            let (name, p) = map.read_with(cx, |m, _| {
                let p = &m.session.package;
                let c = p.mesh(model.find(p).unwrap()).unwrap().remove(0);
                (c.texture.unwrap(), p.clone())
            });
            p.texture(&name, None).unwrap().0.rgba
        };
        let plain = texture(cx);
        view.update(cx, |v, cx| {
            v.brush.color = [0, 255, 0];
            v.brush.radius = 0.7;
            v.brush.strength = 1.;
            v.set_does(Does::Texture, cx);
        });
        drag(cx, at, at + point(px(12.), px(0.)));
        assert_ne!(texture(cx), plain);
        cx.simulate_keystrokes("ctrl-z q");
        rest(cx);
        assert_eq!(texture(cx), plain);
        // A stroke is the same however fast the mouse goes, and has no gaps.
        let far = 48;
        let mut strokes = Vec::new();
        for by in [far, 1] {
            view.update(cx, |v, cx| {
                v.brush.radius = 0.1;
                v.set_does(Does::Texture, cx);
            });
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            let mut to = at;
            for x in (by..=far).step_by(by as usize) {
                to = at + point(px(x as f32), px(0.));
                cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
            }
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
            rest(cx);
            let now = texture(cx);
            strokes.push(now.iter().zip(&plain).filter(|(a, b)| a != b).count());
            cx.simulate_keystrokes("ctrl-z q");
            rest(cx);
        }
        let [fast, slow] = strokes[..] else { panic!() };
        assert!(slow > 0 && fast * 10 > slow * 9, "{strokes:?}");
        // Ctrl+click takes the texture's colour, and paints nothing; the brackets size the brush.
        view.update(cx, |v, cx| {
            v.brush.color = [1, 2, 3];
            v.set_does(Does::Texture, cx);
        });
        cx.simulate_click(at, Modifiers::control());
        rest(cx);
        let taken = view.read_with(cx, |v, _| v.brush.color);
        assert!(plain.as_chunks::<4>().0.iter().any(|c| c[..3] == taken));
        assert_eq!(texture(cx), plain);
        cx.simulate_keystrokes("] ] [ q");
        assert!(view.read_with(cx, |v, _| (v.brush.radius - 0.125).abs() < 1e-4));
        // The UV editor's own buttons work on all that is shown.
        uv.update(cx, |u, cx| {
            u.turn(|m, _| map_editor::uvs::Turn::Scale([-1., 1.], m), cx)
        });
        rest(cx);
        let turned = corners(cx).1;
        assert!(turned != before.1);
        // Every panel draws.
        use model_page::Beside::*;
        for beside in [Item, Texture, Paint, Model, History] {
            page.update(cx, |p, cx| {
                p.beside = beside;
                cx.notify();
            });
            rest(cx);
        }
        assert!(page.read_with(cx, |p, cx| p.is_dirty(cx)));
        view.update(cx, |v, cx| v.redraw(cx));
        rest(cx);
    }

    #[gpui_kit::test]
    fn a_clip_plays_and_is_posed(cx: &mut TestAppContext) {
        use map_editor::{gizmo::Tool, zipper::motion};
        use screen::Viewed;
        start(cx);
        let folder = Folder::new("studio-clips");
        let path = folder.people();
        folder.tables();
        let (page, cx) =
            cx.add_window_view(|window, cx| anim_page::AnimPage::new(path, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        cx.run_until_parked();
        let (map, view) = page.read_with(cx, |p, _| p.open.clone().expect("the package is open"));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        // It starts with the character, its weapon and a clip.
        view.read_with(cx, |v, _| {
            assert!(v.body.is_some() && v.mounts.len() == 2);
            assert_eq!(v.gun.as_ref().unwrap().name, "rifle");
            assert_eq!(v.playing.as_ref().unwrap().name, "walk");
            let cig = &v.mounts[1];
            assert!(v.is_shown(&v.mounts[0]) && !v.is_shown(cig));
            assert!(v.screen.frame.is_some());
        });
        let hips = |cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| {
                position_of(&v.bones()[motion::bone_of(v.bones(), "hips").unwrap()].world)
            })
        };
        view.update(cx, |v, cx| {
            v.runs = true;
            assert!(v.go_on(0.5, cx));
            v.runs = false;
        });
        assert!((hips(cx)[1] - 4.5).abs() < 0.01);
        cx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
        cx.simulate_keystrokes("end");
        assert_eq!(view.read_with(cx, |v, _| v.frame()), 4);
        cx.simulate_keystrokes(", ,");
        assert_eq!(view.read_with(cx, |v, _| v.frame()), 2);
        // A click on a joint picks it, and its ring turns it at this frame.
        let on_screen = |cx: &mut VisualTestContext, p| {
            view.read_with(cx, |v, _| {
                let s = &v.screen;
                let [x, y, _] = s.camera.project(p, s.size()).unwrap();
                s.bounds.get().unwrap().origin + point(px(x), px(y))
            })
        };
        let joint = hips(cx);
        let at = on_screen(cx, joint);
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            view.read_with(cx, |v, _| v.bone.clone()).as_deref(),
            Some("hips")
        );
        cx.simulate_keystrokes("g");
        rest(cx);
        let long = view.read_with(cx, |v, _| {
            use map_editor::gizmo::*;
            let (c, s) = (&v.screen.camera, v.screen.size());
            let g = Gizmo::new(Tool::Move, c, s, Frame::world(joint), Kind::Free);
            g.unwrap().length()
        });
        let up = |far: f32| [joint[0], joint[1] + far, joint[2]];
        let (from, to) = (
            on_screen(cx, up(long * 0.7)),
            on_screen(cx, up(long * 0.7 + 1.)),
        );
        cx.simulate_mouse_move(from, None, Modifiers::default());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        rest(cx);
        let after = hips(cx);
        assert!(
            (after[1] - joint[1] - 1.).abs() < 0.1,
            "{joint:?} {after:?}"
        );
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        assert_eq!(hips(cx), joint);
        view.update(cx, |v, cx| {
            v.set_tool(Tool::Turn, cx);
            assert!(v.set_key(None, Some([0., 0., 0., 1.]), cx));
            let name = json!({ "op": "renameAnimation", "name": "walk", "newName": "stroll" });
            v.do_edit(&name, cx).unwrap();
            assert_eq!(v.playing.as_ref().unwrap().name, "stroll");
        });
        map.update(cx, |m, cx| m.undo(cx).unwrap());
        rest(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.playing.as_ref().unwrap().name, "walk")
        });
        // A shot shows its light and is over after a while.
        view.update(cx, |v, cx| {
            v.fire(cx);
            assert!(!v.shots.is_still());
            v.go_on(0.01, cx);
            (0..200).for_each(|_| {
                v.go_on(0.01, cx);
            });
            assert!(v.shots.is_still());
            let hat = v.mounts[0].worn.clone();
            v.attach(hat, cx);
            assert_eq!(v.mounts[2].worn.name, "hat 2");
            v.redraw(cx);
        });
        use anim_page::Beside::*;
        for beside in [Clip, Bones, Worn, Weapon, History] {
            page.update(cx, |p, cx| {
                (p.beside, p.mount) = (beside, Some(2));
                cx.notify();
            });
            rest(cx);
        }
        assert!(page.read_with(cx, |p, cx| p.is_dirty(cx)));
    }

    #[gpui_kit::test]
    fn a_pose_is_kept_at_the_frame_it_was_typed_at(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-typed-pose");
        let path = folder.people();
        folder.tables();
        let (page, cx) =
            cx.add_window_view(|window, cx| anim_page::AnimPage::new(path, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        cx.run_until_parked();
        let (map, view) = page.read_with(cx, |p, _| p.open.clone().expect("the package is open"));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        // Only the active window tells an input that it was left.
        cx.update(|window, _| window.activate_window());
        page.update(cx, |p, cx| {
            p.beside = anim_page::Beside::Bones;
            cx.notify();
        });
        view.update(cx, |v, cx| {
            v.set_frame(1, cx);
            v.pick(Some("hips".into()), cx);
        });
        rest(cx);
        let place = |cx: &mut VisualTestContext, frame: i64| {
            view.update(cx, |v, cx| {
                v.set_frame(frame, cx);
                position_of(&v.bones()[v.picked().unwrap()].local)
            })
        };
        let before = [1, 4].map(|f| place(cx, f));
        place(cx, 1);
        rest(cx);
        // A place at frame 1, and then the end of the time line is clicked without Enter.
        let field = cx.debug_bounds("field-Position").expect("its place");
        let at = field.origin + point(px(100.), field.size.height / 2.);
        cx.simulate_click(at, Modifiers::default());
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("9");
        let line = cx.debug_bounds("anim-time").expect("the time line");
        let end = point(line.right() - px(1.), line.center().y);
        cx.simulate_click(end, Modifiers::default());
        rest(cx);
        assert_eq!(view.read_with(cx, |v, _| v.frame()), 4);
        let after = [1, 4].map(|f| place(cx, f));
        assert_eq!(after[1], before[1]);
        assert!((after[0][0] - 9.).abs() < 0.01, "{after:?}");
        map.update(cx, |m, cx| m.undo(cx).unwrap());

        // Going round the character does not move the time, also over the line; a drag that began on the line does.
        place(cx, 2);
        rest(cx);
        let left = Some(MouseButton::Left);
        let from = view.read_with(cx, |v, _| v.screen.bounds.get().unwrap().origin)
            + point(px(20.), px(20.));
        let none = Modifiers::default();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.simulate_mouse_move(from + point(px(30.), px(30.)), left, none);
        cx.simulate_mouse_move(end, left, none);
        cx.simulate_mouse_up(end, MouseButton::Left, none);
        assert_eq!(view.read_with(cx, |v, _| v.frame()), 2);
        cx.simulate_mouse_down(line.center(), MouseButton::Left, none);
        cx.simulate_mouse_move(end - point(px(0.), px(200.)), left, none);
        cx.simulate_mouse_up(end - point(px(0.), px(200.)), MouseButton::Left, none);
        assert_eq!(view.read_with(cx, |v, _| v.frame()), 4);
    }

    #[gpui_kit::test]
    fn another_model_starts_afresh(cx: &mut TestAppContext) {
        use model_view::Does;
        start(cx);
        let folder = Folder::new("studio-afresh");
        let path = folder.people();
        folder.tables();
        let (page, cx) =
            cx.add_window_view(|window, cx| model_page::ModelPage::new(path, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        cx.run_until_parked();
        let (map, view, uv) =
            page.read_with(cx, |p, _| p.open.clone().expect("the package is open"));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        let named = |cx: &mut VisualTestContext, name: &str| {
            map.read_with(cx, |m, _| {
                Named::of(m.session.package.resolve(name).unwrap())
            })
        };
        let (man, other) = (named(cx, "MESH_man"), named(cx, "crate"));
        view.update(cx, |v, cx| v.show(other.clone(), cx));
        rest(cx);

        // A drag in the UV editor whose end was not seen leaves the model as it was.
        let plain = |cx: &mut VisualTestContext| {
            view.read_with(cx, |v, _| {
                let was = &v.work.as_ref().unwrap().chunks;
                was.iter().zip(v.now()).all(|(a, b)| a.uvs == b.uvs)
            })
        };
        uv.update(cx, |u, cx| {
            u.selected = (0..3).map(|v| (0, v)).collect();
            u.set_turning(cx);
        });
        let sheet = cx.debug_bounds("uv-sheet").expect("the UV editor");
        let (from, none) = (sheet.origin + point(px(12.), px(12.)), Modifiers::default());
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        let to = from + point(px(90.), px(60.));
        cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
        assert!(!plain(cx));
        cx.simulate_mouse_move(to, None, none);
        rest(cx);
        assert!(plain(cx));

        // The keys go to the model after that, so Ctrl+Z works.
        let focus = view.read_with(cx, |v, _| v.screen.focus.clone());
        assert!(cx.update(|window, _| focus.is_focused(window)));

        // Its corners are not those of the next model, and that has no weights to paint.
        assert_eq!(uv.read_with(cx, |u, _| u.selected.len()), 3);
        view.update(cx, |v, cx| {
            v.show(man, cx);
            v.set_does(Does::Weights, cx);
            assert!(v.does == Does::Weights);
        });
        rest(cx);
        assert_eq!(uv.read_with(cx, |u, _| u.selected.len()), 0);
        view.update(cx, |v, cx| {
            v.show(other, cx);
            assert!(v.does != Does::Weights);
        });
    }

    #[gpui_kit::test]
    fn weights_are_painted_and_characters_stand_on_the_map(cx: &mut TestAppContext) {
        use model_view::Does;
        start(cx);
        let folder = Folder::new("studio-weights");
        let path = folder.people();
        folder.tables();
        let of = path.clone();
        let (page, cx) =
            cx.add_window_view(|window, cx| model_page::ModelPage::new(of, window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        cx.run_until_parked();
        let (map, view, _) =
            page.read_with(cx, |p, _| p.open.clone().expect("the package is open"));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        map.read_with(cx, |m, _| {
            let crowd = &m.notes.as_ref().expect("the tables are read").crowd;
            assert_eq!(crowd.figures.len(), 1);
            assert!(crowd.figures[0].pieces.len() > 1);
        });
        view.update(cx, |v, cx| {
            v.set_does(Does::Weights, cx);
            assert!(v.does != Does::Weights, "a crate has no bones");
            let man = model_view::Named {
                archive: "CLIB_MDL.ZED".into(),
                name: "MESH_man".into(),
            };
            v.show(man, cx);
        });
        rest(cx);
        view.update(cx, |v, cx| {
            v.set_does(Does::Weights, cx);
            assert!(v.does == Does::Weights);
            (v.way, v.brush.radius) = (map_editor::weights::Way::Less, 3.);
        });
        rest(cx);
        // Over what is drawn, wherever that is.
        let at = view.read_with(cx, |v, _| {
            let s = &v.screen;
            let (b, frame) = (s.bounds.get().unwrap(), s.frame.as_ref().unwrap());
            let [w, h] = s.size();
            let scale = frame.size[0] as f32 / w as f32;
            let on = (0..h)
                .step_by(4)
                .flat_map(|y| (0..w).step_by(4).map(move |x| (x, y)));
            let on: Vec<_> = on
                .filter(|(x, y)| {
                    frame
                        .item_at(*x as f32 * scale, *y as f32 * scale)
                        .is_some()
                })
                .collect();
            let (x, y) = on[on.len() / 2];
            b.origin + point(px(x as f32), px(y as f32))
        });
        cx.simulate_mouse_move(at, None, Modifiers::default());
        rest(cx);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        rest(cx);
        map.read_with(cx, |m, _| {
            let label = m.session.undo_label().unwrap_or("nothing");
            assert!(label.starts_with("Weigh"), "{label}");
        });
    }

    /// A disc image with a map and one of each other thing.
    fn disc(folder: &Folder) -> PathBuf {
        use map_editor::media::{card, movie, program, sound};
        let zdb = std::fs::read(folder.people()).unwrap();
        folder.tables();
        let tables = |name: &str| std::fs::read(folder.0.join(name)).unwrap();
        let made = map_editor::disc::sample::disc(&[
            ("SCUS_972.75", program::sample::module()),
            ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SCUS_972.75;1\r\n".to_vec()),
            ("RUN/TST.ZDB", zdb),
            ("RUN/READERC.ZAR", tables("READERC.ZAR")),
            ("RUN/ZWEAPON.ZAR", tables("ZWEAPON.ZAR")),
            ("RUN/A.VAG", sound::sample::vag()),
            ("RUN/B.PSS", movie::sample::film()),
            ("RUN/icon.sys", card::sample::title()),
            ("RUN/C.ICO", card::sample::icon(true)),
        ]);
        let iso = folder.0.join("game.iso");
        std::fs::write(&iso, made).unwrap();
        iso
    }

    #[gpui_kit::test]
    fn a_disc_is_gone_through_and_edited(cx: &mut TestAppContext) {
        use asset_look::Show;
        use map_editor::places::Kind;
        start(cx);
        let folder = Folder::new("studio-assets");
        let iso = disc(&folder);
        let (page, cx) =
            cx.add_window_view(|window, cx| asset_page::AssetPage::new(iso.clone(), window, cx));
        cx.simulate_resize(size(px(1300.), px(800.)));
        let rest = |cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(500));
            cx.run_until_parked();
        };
        rest(cx);
        // What is listed, opened by its name, or looked at.
        let entry = |cx: &mut VisualTestContext, name: &str| {
            page.read_with(cx, |p, _| {
                let found = p.entries.iter().find(|e| e.name == name).cloned();
                found.unwrap_or_else(|| panic!("{name} is in {:?}", p.entries))
            })
        };
        let go = |cx: &mut VisualTestContext, name: &str| {
            let e = entry(cx, name);
            page.update(cx, |p, cx| p.go(e.place, cx));
            rest(cx);
        };
        let choose = |cx: &mut VisualTestContext, name: &str| {
            let e = entry(cx, name);
            page.update(cx, |p, cx| p.choose(Some((e.place, e.thing)), cx));
            rest(cx);
            page.read_with(cx, |p, _| {
                assert_eq!(p.look_problem, None);
                p.shown.as_ref().expect("it is shown").look.kind
            })
        };
        assert_eq!(choose(cx, "SCUS_972.75"), Kind::Program);
        assert_eq!(choose(cx, "SYSTEM.CNF"), Kind::Text);
        page.read_with(cx, |p, _| assert!(p.shown.as_ref().unwrap().text.is_some()));
        go(cx, "RUN");
        for (name, kind) in [
            ("A.VAG", Kind::Sound),
            ("B.PSS", Kind::Movie),
            ("C.ICO", Kind::Icon),
            ("ICON.SYS", Kind::SaveTitle),
            ("ZWEAPON.ZAR", Kind::Archive),
        ] {
            assert_eq!(choose(cx, name), kind);
        }
        // Into a table, whose value is changed; the disc image itself is not written to.
        go(cx, "ZWEAPON.ZAR");
        assert_eq!(choose(cx, "zweapon.rdr"), Kind::Table);
        page.update(cx, |p, cx| {
            let place = p.chosen.clone().unwrap().0;
            let Some(shown) = &p.shown else { panic!() };
            let map_editor::places::View::Table(r) = &shown.look.view else {
                panic!("a table is shown")
            };
            let word = (0..r.len()).find(|a| r.text(*a).is_some()).unwrap();
            p.at = Some(word);
            let edit = json!({ "kind": "tableSet", "atom": word, "value": "changed" });
            p.edit_record(place, "editRecord", json!({ "edit": edit }), cx);
        });
        rest(cx);
        page.update(cx, |p, cx| {
            assert!(p.is_dirty(cx));
            let map_editor::places::View::Table(r) = &p.shown.as_ref().unwrap().look.view else {
                panic!("a table is shown")
            };
            assert_eq!(r.text(p.at.unwrap()).as_deref(), Some("changed"));
        });
        cx.update(|window, cx| page.read(cx).focus_handle(cx).focus(window, cx));
        cx.simulate_keystrokes("ctrl-z");
        rest(cx);
        assert!(!page.read_with(cx, |p, cx| p.is_dirty(cx)));
        // Back out, and into the map, whose models, textures and clips are its own.
        cx.simulate_keystrokes("backspace");
        rest(cx);
        go(cx, "TST.ZDB");
        let all: Vec<_> = page.read_with(cx, |p, _| p.entries.as_ref().clone());
        for e in &all {
            assert_eq!(choose(cx, &e.name), e.kind, "{}", e.name);
        }
        for (within, kind) in [
            (Kind::Models, Kind::Model),
            (Kind::Textures, Kind::Texture),
            (Kind::Palettes, Kind::Palette),
            (Kind::Clips, Kind::Clip),
        ] {
            let e = all.iter().find(|e| e.kind == within).unwrap();
            go(cx, &e.name);
            let of = page.read_with(cx, |p, _| p.entries[0].name.clone());
            assert_eq!(choose(cx, &of), kind);
            page.read_with(cx, |p, _| {
                let shown = p.shown.as_ref().unwrap();
                assert!(match kind {
                    Kind::Model => matches!(shown.show, Show::Solid(_)),
                    Kind::Texture => matches!(shown.show, Show::Picture { .. }),
                    Kind::Palette => matches!(shown.show, Show::Palette { .. }),
                    _ => matches!(shown.show, Show::Clip(_)),
                });
            });
            cx.simulate_keystrokes("alt-left");
            rest(cx);
        }
        // Where the page goes, the packages it opened are closed.
        cx.simulate_keystrokes("backspace backspace");
        rest(cx);
        cx.update(|_, cx| assert_eq!(maps::list(cx).len(), 0));
    }

    #[gpui_kit::test]
    fn claude_goes_through_a_disc(cx: &mut TestAppContext) {
        start(cx);
        let folder = Folder::new("studio-asset-tools");
        let iso = disc(&folder);
        let inside = |name: &str| iso.join("RUN").join(name);
        let top = json(call(cx, "assets_browse", json!({ "path": iso })));
        assert_eq!(top["entries"][0]["name"], "RUN");
        let found = call(
            cx,
            "assets_browse",
            json!({ "path": inside("ZWEAPON.ZAR") }),
        );
        let table = json(found)["entries"][0].clone();
        assert_eq!(
            (&table["kind"], &table["inner"]),
            (&json!("table"), &json!([0]))
        );
        let at = json!({ "path": table["path"], "inner": table["inner"] });
        let seen = json(call(cx, "assets_preview", at));
        assert_eq!(
            seen["record"],
            json!({ "file": "ZWEAPON.ZAR", "inner": [0] })
        );
        assert_eq!(seen["tree"][1], "list");
        for name in ["C.ICO", "A.VAG", "icon.sys"] {
            let a = call(cx, "assets_preview", json!({ "path": inside(name) })).unwrap();
            assert_eq!(a.png.is_some(), name == "C.ICO");
        }
        let wav = folder.0.join("a.wav");
        let ask = json!({ "path": inside("A.VAG"), "outputPath": wav, "format": "wav" });
        call(cx, "assets_extract", ask).unwrap();
        assert!(std::fs::read(&wav).unwrap().starts_with(b"RIFF"));
        // An edit is made in a session, and goes to a new disc image.
        let session = json(call(
            cx,
            "assets_open",
            json!({ "path": inside("TST.ZDB") }),
        ));
        let moved = json!({ "op": "moveClutter", "clutterIndex": 0, "yaw": 90 });
        let id = &session["session"];
        call(cx, "assets_edit", json!({ "session": id, "op": moved })).unwrap();
        let none = call(cx, "assets_save", json!({ "session": id }));
        assert!(none.unwrap_err().contains("disc image"));
        let to = folder.0.join("new.iso");
        let ask = json!({ "session": id, "mode": "iso", "outputPath": to });
        let wrote = json(call(cx, "assets_save", ask));
        assert_eq!(wrote["files"].as_array().unwrap().len(), 1, "{wrote}");
        assert!(to.is_file());
    }
}
