//! Models of one game for another: SOCOM II's for Combined Assault, the others' for SOCOM II.

use std::path::PathBuf;

use gpui_kit::{App, Entity, Window};
use map_editor::convert;
use serde_json::{Value, json};

use super::{maps::Map, model_view::Named, viewport::CHANNEL};
use crate::platform::{configuration, dialogs, notifications};

/// Where SOCOM II is.
const SOCOM2: &str = "mapEditor.socom2";

/// SOCOM II's disc image or folder, as it is set.
pub fn socom2(cx: &App) -> Option<PathBuf> {
    let set = configuration::get_string(cx, SOCOM2);
    Some(PathBuf::from(set.trim())).filter(|p| !p.as_os_str().is_empty())
}

/// What the menu calls it.
pub fn label(map: &Entity<Map>, cx: &App) -> &'static str {
    if convert::is_for_socom2(&map.read(cx).session.package) {
        "Export to SOCOM II…"
    } else {
        "Export to Combined Assault…"
    }
}

/// Makes the package off the UI thread, and writes it into `dir`; `then` gets its path and what it holds.
pub fn export(
    map: &Entity<Map>,
    model: Named,
    args: Value,
    dir: PathBuf,
    cx: &mut App,
    then: impl FnOnce(Result<(PathBuf, Value), String>, &mut App) + 'static,
) {
    let package = map.read(cx).session.package.clone();
    let disc = socom2(cx);
    let made = cx.background_executor().spawn(async move {
        let m = model.find(&package).ok_or("The model is gone.")?;
        let o = convert::options(&package, m, &args);
        let made = convert::export(&package, m, &o, disc.as_deref())?;
        let mut about = made.json();
        about["model"] = json!(o.name);
        Ok((made.write(&dir)?, about))
    });
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| then(made, cx));
    })
    .detach();
}

/// Asks where to, and for SOCOM II's disc when it is needed and not known, then writes the package.
pub fn ask(map: &Entity<Map>, model: Named, clips: Vec<String>, window: &mut Window, cx: &mut App) {
    let map = map.clone();
    let needs = convert::is_for_socom2(&map.read(cx).session.package) && socom2(cx).is_none();
    let args = json!({ "clips": clips });
    window
        .spawn(cx, async move |cx| {
            if needs {
                let title = "The Disc Image of SOCOM II, to Build On";
                let ask = cx.update(|window, cx| {
                    dialogs::open_file(window, cx, title, &super::disc_types())
                });
                let Ok(ask) = ask else { return };
                let Some(disc) = ask.await else { return };
                if let Err(e) = convert::socom2::Templates::open(&disc) {
                    let _ = cx.update(|_, cx| notifications::error(cx, e, CHANNEL));
                    return;
                }
                let disc = json!(disc.to_string_lossy());
                let _ = cx.update(|_, cx| configuration::update(cx, SOCOM2, disc));
            }
            let Ok(dir) = cx.update(|_, cx| super::pick_folder("Export the Package Here", cx))
            else {
                return;
            };
            let Some(dir) = dir.await else { return };
            let _ = cx.update(|_, cx| export(&map, model, args, dir, cx, said));
        })
        .detach();
}

fn said(made: Result<(PathBuf, Value), String>, cx: &mut App) {
    match made {
        Ok((path, about)) => {
            let mut text = format!("Wrote {}.", path.display());
            for w in about["warnings"].as_array().into_iter().flatten() {
                text.push(' ');
                text.push_str(w.as_str().unwrap_or_default());
            }
            notifications::info(cx, text);
        }
        Err(e) => notifications::error(cx, e, CHANNEL),
    }
}
