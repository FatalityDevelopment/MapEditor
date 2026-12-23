//! MapEditor: the maps, models, textures and animations of the SOCOM games and others, drawn with GPUI (Zed's UI
//! framework) in one process.
//!
//! `base` has no workbench knowledge, `platform` holds the registries, `workbench` renders what is registered, and
//! every feature lives in `contrib`. The file formats, the edits and the 3D renderer are the crate `map-editor`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod base;
mod contrib;
mod platform;
mod theme;
mod workbench;

use std::path::PathBuf;

use contrib::{map_editor, mcp, settings};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // An AI agent starts this executable as an MCP server: serve that, with no window.
    if args.first().is_some_and(|a| a == "mcp") {
        return mcp::serve();
    }
    // The files, folders and disc images to open: the program was given them by Explorer or by another program.
    let paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .filter_map(|a| std::path::absolute(a).ok())
        .collect();
    // One MapEditor runs at a time, so its settings and kept edits have one owner: it opens them.
    if mcp::hand_over(&paths) {
        return;
    }
    base::app_folder::bring_from_studio();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::apply(cx);
            contrib::activate_contributions(cx);
            cx.on_app_quit(|_| {
                base::storage::flush();
                mcp::forget();
                async {}
            })
            .detach();
            workbench::title_bar::install_menus(cx);
            workbench::open_window(cx, move |window, cx| {
                settings::follow_files(window, cx);
                map_editor::open_at_start(&paths, window, cx);
                // Once there is a window to work in.
                mcp::listen(cx);
            });
            cx.activate(true);
        });
}
