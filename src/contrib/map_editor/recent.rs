//! What was opened last, newest first, kept per user: the Welcome page and Open Recent… list it.

use std::path::{Path, PathBuf};

use gpui_kit::{App, SharedString};
use serde_json::{Value, json};

use crate::{base::storage, platform::contributions};

const KEY: &str = "mapEditor.recent";
const MOST: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Recent {
    /// The editor it was open in.
    pub editor: String,
    pub path: PathBuf,
}

pub fn list() -> Vec<Recent> {
    storage::get(KEY)
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(Recent {
                editor: r["editor"].as_str()?.to_owned(),
                path: r["path"].as_str()?.into(),
            })
        })
        .collect()
}

fn save(list: &[Recent]) {
    let list: Vec<Value> = list
        .iter()
        .map(|r| json!({ "editor": r.editor, "path": r.path }))
        .collect();
    storage::set(KEY, list);
}

/// Puts it first: it was opened now.
pub fn opened(editor: &str, path: &Path) {
    let new = Recent {
        editor: editor.to_owned(),
        path: path.to_owned(),
    };
    let mut list = list();
    list.retain(|r| *r != new);
    list.insert(0, new);
    list.truncate(MOST);
    save(&list);
}

pub fn clear(cx: &mut App) {
    save(&[]);
    cx.refresh_windows();
}

impl Recent {
    /// As its tab says it, and the folder (or the disc) it is in.
    pub fn name_and_place(&self, cx: &App) -> (SharedString, SharedString) {
        match contributions::named_editor(cx, &self.editor) {
            Some(input) => {
                let input = input(&self.path);
                (input.title, input.description.unwrap_or_default())
            }
            None => (self.path.display().to_string().into(), "".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_each_once_the_newest_first() {
        for i in 0..MOST + 3 {
            opened("mapEditor.map", &PathBuf::from(format!("C:/maps/{i}.ZDB")));
        }
        opened("mapEditor.map", Path::new("C:/maps/10.ZDB"));
        opened("mapEditor.model", Path::new("C:/maps/10.ZDB"));
        let list = list();
        assert_eq!(list.len(), MOST);
        assert_eq!(list[0].editor, "mapEditor.model");
        assert_eq!(list[1].path, Path::new("C:/maps/10.ZDB"));
        assert_eq!(list.iter().filter(|r| r.path == list[0].path).count(), 2);
    }
}
