//! The program the editor is in, when that is not MapEditor itself: Code Designer Studio shows it in tabs of its own
//! window. What the editor asks of its window (open a tab, say something, a setting) then goes to that program.
//! Without a host, the default, all of it is answered here.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{App, Global, SharedString, Window};
use serde_json::Value;

use super::{
    contributions::EditorInput,
    dialogs::Answer,
    notifications::{Run, Severity},
};
use crate::workbench::quick_input::QuickPickItem;

pub type Submit = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// A button in a notification: what it says and does.
pub type Button = (&'static str, Run);
/// Shows a notification: what it says, the output channel with more, and a button.
pub type Notify = fn(&mut App, Severity, SharedString, Option<&'static str>, Option<Button>);

#[derive(Clone)]
pub struct Host {
    /// Opens a tab; its editor type is one the editor registered.
    pub open_editor: fn(EditorInput, bool, &mut Window, &mut App),
    pub run_command: fn(SharedString, Option<SharedString>, &mut Window, &mut App),
    /// A list to pick from; its items run commands.
    pub pick: fn(SharedString, Vec<QuickPickItem>, &mut Window, &mut App),
    /// Asks for a line of text, starting from the second.
    pub ask: fn(SharedString, SharedString, Submit, &mut Window, &mut App),
    pub notify: Notify,
    pub log: fn(&mut App, String),
    pub setting: fn(&App, &str) -> Value,
    pub set_setting: fn(&mut App, &str, Value),
    /// Told of a Windows dialog about to open; an answer given ahead takes its place.
    pub dialog: fn(&mut App, String) -> Option<Answer>,
    /// Starts a console's ("ps2", "psp") emulator on a disc image.
    pub play: fn(&str, &Path, &mut Window, &mut App),
    /// Where unsaved edits are kept: each program has its own, or one would offer the other's as lost.
    pub autosave: PathBuf,
}

impl Global for Host {}

pub fn get(cx: &App) -> Option<Host> {
    cx.try_global::<Host>().cloned()
}
