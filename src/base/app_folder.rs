//! Where MapEditor keeps what is the user's: `%APPDATA%\MapEditor`, with the settings, the layout, prefabs, character
//! presets and unsaved edits. What the editor kept while it was part of Code Designer Studio is copied there once.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use super::jsonc;

fn app_data() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

pub fn folder() -> Option<PathBuf> {
    app_data().map(|d| d.join("MapEditor"))
}

/// Copies what Studio's Map Editor kept, when MapEditor starts for the first time. Studio's files stay as they are.
pub fn bring_from_studio() {
    if let Some((data, to)) = app_data().zip(folder())
        && !to.exists()
    {
        bring(&data.join("CodeDesignerStudio"), &to);
    }
}

fn bring(studio: &Path, to: &Path) {
    for name in ["map-prefabs", "character-presets", "map-autosave"] {
        let _ = copy_folder(&studio.join(name), &to.join(name));
    }
    let Ok(text) = fs::read_to_string(studio.join("settings.json")) else {
        return;
    };
    let own = settings_from(&jsonc::parse(&text).unwrap_or_default());
    if !own.is_empty()
        && fs::create_dir_all(to).is_ok()
        && let Ok(text) = serde_json::to_string_pretty(&own)
    {
        let _ = fs::write(to.join("settings.json"), text + "\n");
    }
}

/// The editor's settings among Studio's, and its PS2 emulator to play maps in.
fn settings_from(studio: &Value) -> Map<String, Value> {
    let mut own = Map::new();
    for (key, value) in studio.as_object().into_iter().flatten() {
        let key = match key.as_str() {
            "ps2Emulator.path" => "play.ps2Program",
            "ps2Emulator.bios" => "play.ps2Bios",
            k if k.starts_with("mapEditor.") => k,
            _ => continue,
        };
        if *value != json!("") {
            own.insert(key.to_owned(), value.clone());
        }
    }
    own
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else {
            fs::create_dir_all(to.parent().unwrap_or(&to))?;
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_studio_kept_is_copied_with_the_editors_settings() {
        let dir = std::env::temp_dir().join(format!("mapeditor-bring-{}", std::process::id()));
        let (studio, to) = (dir.join("studio"), dir.join("own"));
        fs::create_dir_all(studio.join("map-prefabs/yard")).unwrap();
        fs::write(studio.join("map-prefabs/yard/wall.json"), "{}").unwrap();
        fs::write(
            studio.join("settings.json"),
            r#"{ // comments are fine
                "mapEditor.moveSpeed": 80, "editor.fontSize": 20, "mapEditor.socom2": "",
                "ps2Emulator.path": "C:\\ps2.exe" }"#,
        )
        .unwrap();
        bring(&studio, &to);
        assert!(to.join("map-prefabs/yard/wall.json").is_file());
        let own: Value =
            serde_json::from_str(&fs::read_to_string(to.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            own,
            json!({ "mapEditor.moveSpeed": 80, "play.ps2Program": "C:\\ps2.exe" })
        );
        assert!(studio.join("map-prefabs/yard/wall.json").is_file());
        fs::remove_dir_all(dir).unwrap();
    }
}
