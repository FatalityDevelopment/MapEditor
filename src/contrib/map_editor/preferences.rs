//! The editor's settings.

use gpui_kit::App;
use serde_json::json;

use crate::platform::configuration::{self, Browse, Kind, Section, Setting};

fn number(min: f64, max: f64) -> Kind {
    Kind::Number {
        min: Some(min),
        max: Some(max),
        integer: false,
    }
}

pub fn register(cx: &mut App) {
    configuration::register(
        cx,
        Section {
            parent: None,
            id: "mapEditor",
            title: "Map Editor",
            order: 1,
            settings: vec![
                Setting::new(
                    "mapEditor.background",
                    Kind::Enum(vec![
                        ("dark", Some("Dark grey.")),
                        ("blueprint", Some("Blue paper with a grid: dark models are easier to see on it.")),
                    ]),
                    json!("dark"),
                    "What is behind the 3D views of maps, models, animations and assets. Their View menus have it too.",
                )
                .order(1)
                .common(),
                Setting::new(
                    "mapEditor.moveSpeed",
                    number(1., 1000.),
                    json!(40),
                    "How fast W, A, S and D fly, in units a second. Shift is four times as fast.",
                )
                .order(2)
                .common(),
                Setting::new(
                    "mapEditor.fieldOfView",
                    number(20., 110.),
                    json!(60),
                    "How much the 3D view takes in from top to bottom, in degrees.",
                )
                .order(3),
                Setting::new(
                    "mapEditor.autosaveMinutes",
                    number(0., 60.),
                    json!(3),
                    "Keeps unsaved edits every so many minutes, to put back if MapEditor ends before they are saved. The map's own files are not touched. 0 does not keep them.",
                )
                .order(4),
                Setting::new(
                    "mapEditor.folderCard",
                    Kind::String,
                    json!(""),
                    "The emulator's folder memory card (a folder) that Save as Memory Card Pack also puts packs on.",
                )
                .order(5)
                .browse(Browse::Folder)
                .common(),
                Setting::new(
                    "mapEditor.socom2",
                    Kind::String,
                    json!(""),
                    "SOCOM II's disc image, or its RUN folder: models of other games are exported to SOCOM II on pieces from it.",
                )
                .order(6)
                .browse(Browse::File),
            ],
        },
    );
    let file = |key, description| {
        Setting::new(key, Kind::String, json!(""), description).browse(Browse::File)
    };
    configuration::register(
        cx,
        Section {
            parent: None,
            id: "play",
            title: "Play in the Emulator",
            order: 2,
            settings: vec![
                file("play.ps2Program", "The PS2 emulator that Play in the Emulator starts (ps2.exe).")
                    .order(1)
                    .common(),
                file("play.ps2Bios", "The PS2's BIOS, for ${bios} in the arguments.").order(2).common(),
                Setting::new(
                    "play.ps2Arguments",
                    Kind::String,
                    json!(super::play::PS2_ARGUMENTS),
                    "What the PS2 emulator is started with: ${disc} is the disc image, ${bios} the BIOS. Quote what has spaces of its own.",
                )
                .order(3),
                file("play.pspProgram", "The PSP emulator that Play in the Emulator starts (PPSSPP).").order(4),
                Setting::new(
                    "play.pspArguments",
                    Kind::String,
                    json!("${disc}"),
                    "What the PSP emulator is started with: ${disc} is the disc image.",
                )
                .order(5),
            ],
        },
    );
}
