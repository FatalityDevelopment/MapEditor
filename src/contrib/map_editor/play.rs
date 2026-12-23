//! Play in the Emulator: starts the console's emulator, as the settings have it, on a disc image.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use gpui_kit::{App, Window};

use super::viewport;
use crate::platform::{commands, configuration, host, notifications};

/// Ps2Emulator's.
pub const PS2_ARGUMENTS: &str = "bios ${bios} --window --fast-boot --disc ${disc}";

/// The words of a command line; quotes keep one with spaces together.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => out.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// The program and what it is started with, or what is missing in the settings.
fn command(console: &str, disc: &Path, cx: &App) -> Result<(PathBuf, Vec<String>), String> {
    let get = |key: &str| {
        let value = configuration::get_string(cx, &format!("play.{console}{key}"));
        value.trim().to_owned()
    };
    let name = console.to_uppercase();
    let program = get("Program");
    if program.is_empty() {
        return Err(format!("Choose the {name} emulator to play in."));
    }
    if !Path::new(&program).is_file() {
        return Err(format!("The {name} emulator is not at {program}."));
    }
    let line = get("Arguments");
    let bios = match line.contains("${bios}") {
        true => get("Bios"),
        false => String::new(),
    };
    if bios.is_empty() && line.contains("${bios}") {
        return Err(format!(
            "Choose the {name}'s BIOS, which its emulator needs."
        ));
    }
    let disc = disc.to_string_lossy();
    let args = words(&line)
        .into_iter()
        .map(|w| w.replace("${disc}", &disc).replace("${bios}", &bios))
        .collect();
    Ok((program.into(), args))
}

/// Runs it to its end; an error is what it said last when it ended with one.
fn run(program: &Path, args: &[String]) -> Result<(), String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(dir) = program.parent() {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("{} did not start: {e}", program.display()))?;
    // Read as it comes, or a full pipe stops the emulator; the last of it is enough.
    let mut last = Vec::new();
    if let Some(mut errors) = child.stderr.take() {
        let mut part = [0; 4096];
        while let Ok(n @ 1..) = errors.read(&mut part) {
            last.extend_from_slice(&part[..n]);
            let from = last.len().saturating_sub(4096);
            last.drain(..from);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&last);
    let said = text.lines().rfind(|l| !l.trim().is_empty());
    Err(format!(
        "The emulator ended with an error: {}",
        said.unwrap_or(&status.to_string())
    ))
}

pub fn start(disc: &Path, window: &mut Window, cx: &mut App) {
    let console = match map_editor::store::disc(disc) {
        Ok(d) => d.console(),
        Err(e) => {
            return notifications::error(cx, format!("{}: {e}", disc.display()), viewport::CHANNEL);
        }
    };
    if let Some(host) = host::get(cx) {
        return (host.play)(console, disc, window, cx);
    }
    let (program, args) = match command(console, disc, cx) {
        Ok(c) => c,
        Err(e) => {
            return notifications::with_action(cx, e, "Open Settings", |window, cx| {
                commands::execute("workbench.action.openSettings", window, cx)
            });
        }
    };
    // A thread of its own: it lasts as long as the game is played.
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || tx.send(run(&program, &args)));
    cx.spawn(async move |cx| {
        if let Ok(Err(e)) = rx.await {
            cx.update(|cx| notifications::error(cx, e, viewport::CHANNEL));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[gpui_kit::test]
    fn the_emulator_is_started_as_the_settings_have_it(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            super::super::preferences::register(cx);
            let disc = Path::new("C:\\My Games\\S2.iso");
            let set =
                |cx: &mut App, key: &str, v: &str| configuration::set_unsaved(cx, key, json!(v));
            assert!(
                command("ps2", disc, cx)
                    .unwrap_err()
                    .contains("Choose the PS2 emulator")
            );
            set(cx, "play.ps2Program", "C:\\not\\there.exe");
            assert!(command("ps2", disc, cx).unwrap_err().contains("is not at"));
            let exe = std::env::current_exe().unwrap();
            set(cx, "play.ps2Program", &exe.to_string_lossy());
            assert!(command("ps2", disc, cx).unwrap_err().contains("BIOS"));
            set(cx, "play.ps2Bios", "C:\\My Bios\\b.bin");
            let args = [
                "bios",
                "C:\\My Bios\\b.bin",
                "--window",
                "--fast-boot",
                "--disc",
            ];
            let made = command("ps2", disc, cx).unwrap();
            assert_eq!(made.0, exe);
            assert_eq!(made.1[..5], args);
            assert_eq!(made.1[5], "C:\\My Games\\S2.iso");
        });
        assert_eq!(words("a \"b c\"  \"\" d"), ["a", "b c", "", "d"]);
    }
}
