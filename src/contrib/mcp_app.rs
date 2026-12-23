//! The app's side of its MCP server (mcp.rs): a listener on loopback that takes the tool calls it passes on (each with
//! this run's token, so no other program can drive the window) and carries them out: those of the map editor, and the
//! ui_* ones in the window the user is looking at: what it shows, a screenshot of it, clicks, keys and text at the
//! screenshot's positions, commands, opening and closing editors. Every action is written to the Output's Claude
//! channel, so the user can see what Claude did.

use std::{
    hash::{BuildHasher, Hasher},
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    time::Duration,
};

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, Global, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, Window, point, px,
};
use serde_json::{Value, json};

use super::map_editor;
use crate::{
    base::base64::encode as base64,
    platform::{
        ai_tools::{self, boolean, number, object, string},
        commands, keybindings, output,
    },
    workbench,
};

const CHANNEL: &str = "Claude";
/// The call of a second MapEditor, for this one to show its files and come to the front.
pub const SHOW: &str = "show";

/// The longest call read: a program without the token must not fill the memory.
const LONGEST_CALL: u64 = 16 << 20;

/// Where the app listens, and the token a call must carry.
struct Server {
    /// Logical pixels per screenshot pixel, of the last screenshot: positions come in its pixels.
    scale: f32,
}

impl Global for Server {}

fn server(cx: &App) -> Option<&Server> {
    cx.try_global::<Server>()
}

/// A token nobody else can guess: two hashes keyed by the process's random hasher seeds.
fn token() -> String {
    let part = || {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        h.write_u32(std::process::id());
        h.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

struct Call {
    tool: String,
    args: Value,
    reply: oneshot::Sender<Reply>,
}

#[derive(Default)]
pub struct Reply {
    text: String,
    error: bool,
    png: Option<String>,
}

impl Reply {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
    fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
            png: None,
        }
    }
}

/// Starts listening on loopback (once).
pub fn start(cx: &mut App) {
    if server(cx).is_some() {
        return;
    }
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        output::append(
            cx,
            CHANNEL,
            "The MCP server is off: no loopback port could be opened.",
        );
        return;
    };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else {
        return;
    };
    let token = token();
    if let Err(e) = super::mcp::remember(port, &token) {
        output::append(cx, CHANNEL, format!("The MCP server is off: {e}."));
        return;
    }
    cx.set_global(Server { scale: 1. });
    let (tx, mut rx) = mpsc::unbounded::<Call>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (tx, token) = (tx.clone(), token.clone());
            std::thread::spawn(move || {
                let mut line = String::new();
                if BufReader::new((&stream).take(LONGEST_CALL))
                    .read_line(&mut line)
                    .is_err()
                {
                    return;
                }
                let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                let reply = if request.get("token").and_then(Value::as_str) != Some(token.as_str())
                {
                    Reply::err("Refused: wrong token.")
                } else {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    let call = Call {
                        tool: request
                            .get("tool")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        args: request.get("args").cloned().unwrap_or(json!({})),
                        reply: reply_tx,
                    };
                    if tx.unbounded_send(call).is_err() {
                        Reply::err("MapEditor is closing.")
                    } else {
                        futures::executor::block_on(reply_rx)
                            .unwrap_or_else(|_| Reply::err("The call was dropped."))
                    }
                };
                let answer =
                    json!({ "text": reply.text, "isError": reply.error, "png": reply.png });
                let mut stream = stream;
                let _ = writeln!(stream, "{answer}");
            });
        }
    });
    // Calls that act take turns, those in the window apart from those on the open packages; the rest run
    // beside them, so one chat's long call does not hold up another's.
    let (window_tx, window_rx) = mpsc::unbounded::<Call>();
    let (data_tx, data_rx) = mpsc::unbounded::<Call>();
    for mut turns in [window_rx, data_rx] {
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Some(call) = turns.next().await {
                let reply = run(&call.tool, &call.args, cx).await;
                let _ = call.reply.send(reply);
            }
        })
        .detach();
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(call) = rx.next().await {
            let feature = cx.update(|cx| ai_tools::find(cx, &call.tool).map(|t| t.exclusive));
            let looks = matches!(
                call.tool.as_str(),
                "ui_screenshot" | "ui_state" | "ui_read_output" | "ui_wait" | "ui_commands"
            );
            let turn = match feature {
                Some(true) => Some(&data_tx),
                Some(false) => None,
                None if looks => None,
                None => Some(&window_tx),
            };
            if let Some(turn) = turn {
                let _ = turn.unbounded_send(call);
                continue;
            }
            cx.spawn(async move |cx: &mut AsyncApp| {
                let reply = run(&call.tool, &call.args, cx).await;
                let _ = call.reply.send(reply);
            })
            .detach();
        }
    })
    .detach();
}

fn window(cx: &mut AsyncApp) -> Option<AnyWindowHandle> {
    cx.update(|cx| cx.active_window().or_else(|| cx.windows().first().copied()))
}

fn log(cx: &mut AsyncApp, text: String) {
    cx.update(|cx| output::append(cx, CHANNEL, text));
}

fn s(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn f(args: &Value, key: &str) -> Option<f32> {
    args.get(key).and_then(Value::as_f64).map(|v| v as f32)
}

/// Lets the window draw what an action changed before answering.
async fn settle(cx: &mut AsyncApp) {
    cx.background_executor()
        .timer(Duration::from_millis(250))
        .await;
}

/// A tool a feature registered: run on the UI thread, answered when it is done.
async fn run_feature(tool: ai_tools::AiTool, args: Value, cx: &mut AsyncApp) -> Reply {
    let (tx, rx) = oneshot::channel();
    cx.update(|cx| {
        (tool.run)(
            args,
            cx,
            Box::new(move |result, _| {
                let _ = tx.send(result);
            }),
        )
    });
    match rx.await {
        Ok(Ok(ai_tools::Answer { text, png })) => {
            if tool.risk == ai_tools::Risk::Write {
                let first = text.lines().next().unwrap_or_default().to_owned();
                log(cx, format!("Claude: {} — {first}", tool.name));
            }
            Reply {
                text,
                png,
                error: false,
            }
        }
        Ok(Err(e)) => Reply::err(e),
        Err(_) => Reply::err(format!("{} gave no answer.", tool.name)),
    }
}

async fn run(tool: &str, args: &Value, cx: &mut AsyncApp) -> Reply {
    if let Some(feature) = cx.update(|cx| ai_tools::find(cx, tool)) {
        return run_feature(feature, args.clone(), cx).await;
    }
    let Some(handle) = window(cx) else {
        return Reply::err("MapEditor has no window open.");
    };
    // Runs `f` in the window; an error when the window is gone.
    macro_rules! in_window {
        ($f:expr) => {
            match handle.update(cx, |_, window, cx| $f(window, cx)) {
                Ok(r) => r,
                Err(_) => return Reply::err("The MapEditor window is gone."),
            }
        };
    }
    match tool {
        "ui_state" => Reply::ok(in_window!(|window: &mut Window, cx: &mut App| state(
            window, cx
        ))),
        "ui_screenshot" => {
            let target = in_window!(|window: &mut Window, _: &mut App| (
                workbench::title_bar::hwnd(window),
                window.scale_factor()
            ));
            let (Some(hwnd), scale) = target else {
                return Reply::err("The window cannot be captured.");
            };
            let task = cx.background_executor().spawn(async move { capture(hwnd) });
            match task.await {
                Some((png, width, ratio)) => {
                    // Screenshot pixels to the window's logical pixels.
                    let logical_per_pixel = 1. / (ratio * scale);
                    cx.update(|cx| {
                        if cx.has_global::<Server>() {
                            cx.global_mut::<Server>().scale = logical_per_pixel;
                        }
                    });
                    log(cx, "Claude looked at the window.".into());
                    Reply {
                        text: format!("The MapEditor window, {width} pixels wide."),
                        error: false,
                        png: Some(png),
                    }
                }
                None => Reply::err(
                    "The window could not be captured: it is minimised (ui_window restore brings it back).",
                ),
            }
        }
        "ui_click" | "ui_scroll" => {
            let (Some(x), Some(y)) = (f(args, "x"), f(args, "y")) else {
                return Reply::err("Pass x and y (the screenshot's pixels).");
            };
            let scale = cx.update(|cx| server(cx).map(|s| s.scale).unwrap_or(1.));
            let at = point(px(x * scale), px(y * scale));
            if tool == "ui_scroll" {
                let dy = f(args, "dy").unwrap_or(0.) * scale;
                in_window!(|window: &mut Window, cx: &mut App| {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: at,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: at,
                            delta: ScrollDelta::Pixels(point(px(0.), px(-dy))),
                            ..Default::default()
                        }),
                        cx,
                    );
                });
                log(
                    cx,
                    format!("Claude scrolled {dy:.0} px at ({x:.0}, {y:.0})."),
                );
            } else {
                let right = args.get("right").and_then(Value::as_bool).unwrap_or(false);
                let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
                let held = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
                let modifiers = Modifiers {
                    shift: held("shift"),
                    control: held("ctrl"),
                    alt: held("alt"),
                    ..Default::default()
                };
                let button = if right {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                in_window!(|window: &mut Window, cx: &mut App| {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: at,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                    for count in 1..=(if double { 2 } else { 1 }) {
                        window.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count: count,
                                first_mouse: false,
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: at,
                                modifiers,
                                click_count: count,
                            }),
                            cx,
                        );
                    }
                });
                log(
                    cx,
                    format!(
                        "Claude {} at ({x:.0}, {y:.0}).",
                        if right {
                            "right-clicked"
                        } else if double {
                            "double-clicked"
                        } else {
                            "clicked"
                        }
                    ),
                );
            }
            settle(cx).await;
            Reply::ok(format!(
                "Done. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_hover" | "ui_drag" => {
            let (Some(x), Some(y)) = (f(args, "x"), f(args, "y")) else {
                return Reply::err("Pass x and y.");
            };
            let scale = cx.update(|cx| server(cx).map(|s| s.scale).unwrap_or(1.));
            let at = point(px(x * scale), px(y * scale));
            let to = (f(args, "to_x"), f(args, "to_y"));
            let drag = tool == "ui_drag";
            if drag && to.0.is_none() {
                return Reply::err("Pass to_x and to_y.");
            }
            let end = point(px(to.0.unwrap_or(x) * scale), px(to.1.unwrap_or(y) * scale));
            in_window!(|window: &mut Window, cx: &mut App| {
                let none = Modifiers::default();
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: at,
                        pressed_button: None,
                        modifiers: none,
                    }),
                    cx,
                );
                if drag {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: at,
                            modifiers: none,
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    // In steps, as a hand moves, so what follows the pointer sees it move.
                    for step in 1..=8 {
                        let t = step as f32 / 8.;
                        let p = point(at.x + (end.x - at.x) * t, at.y + (end.y - at.y) * t);
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: p,
                                pressed_button: Some(MouseButton::Left),
                                modifiers: none,
                            }),
                            cx,
                        );
                    }
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: end,
                            modifiers: none,
                            click_count: 1,
                        }),
                        cx,
                    );
                }
            });
            if drag {
                log(
                    cx,
                    format!(
                        "Claude dragged from ({x:.0}, {y:.0}) to ({:.0}, {:.0}).",
                        to.0.unwrap_or(x),
                        to.1.unwrap_or(y)
                    ),
                );
            }
            // Tooltips show after a pause.
            cx.background_executor()
                .timer(Duration::from_millis(if drag { 250 } else { 800 }))
                .await;
            Reply::ok(format!(
                "Done. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_dialog_answer" => {
            use crate::platform::dialogs::{self, Answer};
            let answer = if args.get("cancel").and_then(Value::as_bool).unwrap_or(false) {
                Answer::Cancel
            } else if let Some(p) = s(args, "path") {
                Answer::Path(p.into())
            } else if let Some(b) = s(args, "button") {
                Answer::Button(b)
            } else {
                return Reply::err("Pass path, button or cancel: true.");
            };
            let text = format!(
                "The next dialog (within a minute) takes {answer:?}: now click what opens it."
            );
            cx.update(|cx| dialogs::preset(cx, answer));
            log(cx, text.clone());
            Reply::ok(text)
        }
        "ui_window" => {
            let action = s(args, "action").unwrap_or_default();
            if !matches!(action.as_str(), "minimize" | "maximize" | "restore") {
                return Reply::err("action is minimize, maximize or restore.");
            }
            let a = action.clone();
            in_window!(
                |window: &mut Window, _: &mut App| workbench::title_bar::set_window_state(
                    window, &a
                )
            );
            log(cx, format!("Claude: {action} the window."));
            settle(cx).await;
            Reply::ok(format!("Done: {action}."))
        }
        "ui_read_output" => Reply::ok(cx.update(|cx| {
            let channels = cx
                .try_global::<output::Channels>()
                .map(|c| c.channels.clone())
                .unwrap_or_default();
            let names = channels
                .iter()
                .map(|c| c.0.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            match s(args, "channel") {
                None => format!("Output channels: {names}"),
                Some(name) => match channels.iter().find(|c| c.0.eq_ignore_ascii_case(&name)) {
                    None => format!("No channel {name}. There are: {names}"),
                    Some((_, lines)) => {
                        let last = args
                            .get("last")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .unwrap_or(lines.len());
                        let from = lines.len().saturating_sub(last);
                        if lines.is_empty() {
                            format!("{name} is empty.")
                        } else {
                            lines[from..]
                                .iter()
                                .map(|l| l.to_string())
                                .collect::<Vec<_>>()
                                .join("\n")
                        }
                    }
                },
            }
        })),
        "ui_type" => {
            let Some(text) = args.get("text").and_then(Value::as_str).map(str::to_owned) else {
                return Reply::err("Pass text.");
            };
            let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
            in_window!(|window: &mut Window, cx: &mut App| {
                for ch in text.chars() {
                    window.dispatch_keystroke(char_keystroke(ch), cx);
                }
                if submit {
                    window.dispatch_keystroke(char_keystroke('\n'), cx);
                }
            });
            log(
                cx,
                format!(
                    "Claude typed {:?}{}.",
                    text,
                    if submit { " and pressed Enter" } else { "" }
                ),
            );
            settle(cx).await;
            Reply::ok(format!(
                "Typed. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_key" => {
            let Some(keys) = s(args, "keys") else {
                return Reply::err("Pass keys, e.g. ctrl-shift-p.");
            };
            let repeat = args
                .get("repeat")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 50);
            let os = cx.update(|cx| cx.platform_info().os);
            let spec = keys
                .to_lowercase()
                .replace('+', "-")
                .replace("arrow", "")
                .replace("return", "enter")
                .replace("esc-", "escape-");
            let strokes: Result<Vec<Keystroke>, _> = spec
                .split_whitespace()
                .map(|k| Keystroke::parse_with_os(k, os))
                .collect();
            let Ok(strokes) = strokes else {
                return Reply::err(format!(
                    "{keys} is not a key I know (try enter, escape, down, f9, ctrl-g)."
                ));
            };
            in_window!(|window: &mut Window, cx: &mut App| {
                for _ in 0..repeat {
                    for k in &strokes {
                        window.dispatch_keystroke(k.clone(), cx);
                    }
                }
            });
            log(
                cx,
                format!(
                    "Claude pressed {keys}{}.",
                    if repeat > 1 {
                        format!(" ×{repeat}")
                    } else {
                        String::new()
                    }
                ),
            );
            settle(cx).await;
            Reply::ok(format!(
                "Pressed. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_commands" => {
            let query = s(args, "query").map(|q| q.to_lowercase());
            Reply::ok(cx.update(|cx| {
                let mut lines: Vec<String> = commands::all(cx)
                    .into_iter()
                    .filter(|c| {
                        query.as_ref().is_none_or(|q| {
                            let hay = format!("{} {}", c.id, c.label()).to_lowercase();
                            q.split_whitespace().all(|w| hay.contains(w))
                        })
                    })
                    .map(|c| {
                        let key = keybindings::label(cx, &c.id)
                            .map(|k| format!(" [{k}]"))
                            .unwrap_or_default();
                        let off = if c.is_enabled(cx) { "" } else { " (not now)" };
                        format!("{} — {}{key}{off}", c.id, c.label())
                    })
                    .collect();
                lines.sort();
                if lines.is_empty() {
                    "No commands match.".into()
                } else {
                    lines.join("\n")
                }
            }))
        }
        "ui_run_command" => {
            let Some(id) = s(args, "id") else {
                return Reply::err("Pass id (from ui_commands).");
            };
            let arg = s(args, "arg").or_else(|| {
                args.get("args")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
            });
            let known = cx.update(|cx| commands::get(cx, &id).map(|c| c.is_enabled(cx)));
            match known {
                None => return Reply::err(format!("No command {id}: ui_commands lists them.")),
                Some(false) => return Reply::err(format!("{id} cannot run now.")),
                Some(true) => {}
            }
            let (run_id, run_arg) = (id.clone(), arg.clone());
            in_window!(|window: &mut Window, cx: &mut App| commands::execute_with(
                run_id,
                run_arg.map(Into::into),
                window,
                cx
            ));
            log(
                cx,
                format!(
                    "Claude ran {id}{}.",
                    arg.map(|a| format!(" ({a})")).unwrap_or_default()
                ),
            );
            settle(cx).await;
            Reply::ok(format!(
                "Ran {id}. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        SHOW => {
            let paths: Vec<PathBuf> = args["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(Into::into))
                .collect();
            in_window!(|window: &mut Window, cx: &mut App| {
                for path in &paths {
                    map_editor::open_path(path, window, cx);
                }
                workbench::title_bar::bring_to_front(window);
            });
            Reply::ok("Shown.")
        }
        "ui_open" => {
            let Some(path) = s(args, "path") else {
                return Reply::err("Pass path.");
            };
            in_window!(|window: &mut Window, cx: &mut App| map_editor::open_path(
                path.as_ref(),
                window,
                cx
            ));
            log(cx, format!("Claude opened {path}."));
            settle(cx).await;
            Reply::ok(format!(
                "Opened. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_close" => {
            let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
            let id = if all {
                "workbench.action.closeAllEditors"
            } else {
                "workbench.action.closeActiveEditor"
            };
            in_window!(|window: &mut Window, cx: &mut App| commands::execute(id, window, cx));
            log(
                cx,
                format!(
                    "Claude closed {}.",
                    if all {
                        "every editor"
                    } else {
                        "the active editor"
                    }
                ),
            );
            settle(cx).await;
            Reply::ok(format!(
                "Closed. {}",
                in_window!(|window: &mut Window, cx: &mut App| brief(window, cx))
            ))
        }
        "ui_wait" => {
            let ms = args
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(500)
                .min(10_000);
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await;
            Reply::ok(format!("Waited {ms} ms."))
        }
        other => Reply::err(format!("No tool {other}.")),
    }
}

/// A character as the keystroke that types it.
fn char_keystroke(ch: char) -> Keystroke {
    let (key, text) = match ch {
        '\n' | '\r' => ("enter".to_owned(), None),
        '\t' => ("tab".to_owned(), None),
        ' ' => ("space".to_owned(), Some(" ".to_owned())),
        c => (c.to_lowercase().to_string(), Some(c.to_string())),
    };
    Keystroke {
        modifiers: Modifiers {
            shift: ch.is_uppercase(),
            ..Default::default()
        },
        key,
        key_char: text,
    }
}

/// One line on where things stand after an action.
fn brief(_: &mut Window, cx: &mut App) -> String {
    let active = workbench::read(cx, |wb, _| {
        wb.groups
            .get(wb.active_group)
            .and_then(|g| g.active_editor())
            .map(|e| e.input.title.to_string())
    })
    .flatten();
    let quick = workbench::read(cx, |wb, _| wb.quick_input.is_some()).unwrap_or(false);
    format!(
        "Active editor: {}{}",
        active.unwrap_or_else(|| "none".into()),
        if quick { "; a quick pick is open" } else { "" }
    )
}

/// What the workbench shows, as ui_state answers it.
fn state(window: &mut Window, cx: &mut App) -> String {
    let size = window.viewport_size();
    let mut lines = vec![format!(
        "window: {:.0}×{:.0} (logical pixels)",
        f32::from(size.width),
        f32::from(size.height)
    )];
    if let Some(layout) = workbench::read(cx, |wb, _| {
        let mut l = Vec::new();
        for (i, g) in wb.groups.iter().enumerate() {
            let tabs: Vec<String> = g
                .editors
                .iter()
                .enumerate()
                .map(|(t, e)| {
                    format!(
                        "{}{}",
                        if g.active == Some(t) { "*" } else { "" },
                        e.input.title
                    )
                })
                .collect();
            l.push(format!(
                "editor group {}{}: {}",
                i + 1,
                if i == wb.active_group {
                    " (active)"
                } else {
                    ""
                },
                if tabs.is_empty() {
                    "empty".into()
                } else {
                    tabs.join(" | ")
                }
            ));
        }
        let shown = |visible: bool, what: &str| {
            if visible {
                what.to_owned()
            } else {
                "hidden".to_owned()
            }
        };
        l.push(format!(
            "panel: {}",
            shown(wb.panel_visible, wb.panel_container)
        ));
        if wb.quick_input.is_some() {
            l.push("a quick pick / command palette is open".into());
        }
        l
    }) {
        lines.extend(layout);
    }
    if let Some(a) = crate::platform::dialogs::pending(cx) {
        lines.push(format!("the next dialog will take {a:?}"));
    }
    if let Some(d) = crate::platform::dialogs::last(cx) {
        lines.push(format!("last Windows dialog: {d}"));
    }
    lines.join("\n")
}

/// The ui_* tools, as `tools/list` has them.
pub fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, input: Value| json!({ "name": name, "description": description, "inputSchema": input });
    vec![
        tool(
            "ui_state",
            "What the MapEditor window shows now: the editor groups and their tabs (the active one marked), the panel, any open quick pick, and the window's size.",
            object(json!({}), &[]),
        ),
        tool(
            "ui_screenshot",
            "A picture of the MapEditor window as the user sees it. ui_click, ui_scroll and the other pointer tools take positions in this picture's pixels.",
            object(json!({}), &[]),
        ),
        tool(
            "ui_click",
            "Clicks at a position in the last screenshot's pixels, as the user would (mouse down, up). right: true opens a context menu; double: true double-clicks; shift, ctrl and alt hold those keys during the click.",
            object(
                json!({
                    "x": number("Pixels from the screenshot's left edge."), "y": number("Pixels from its top edge."),
                    "right": boolean("A right click (context menu)."), "double": boolean("A double click."),
                    "shift": boolean("Hold Shift (Shift-click)."), "ctrl": boolean("Hold Ctrl (Ctrl-click)."),
                    "alt": boolean("Hold Alt (Alt-click)."),
                }),
                &["x", "y"],
            ),
        ),
        tool(
            "ui_hover",
            "Moves the pointer to a position (the screenshot's pixels): tooltips and hover states show.",
            object(
                json!({
                    "x": number("Pixels from the left."), "y": number("Pixels from the top."),
                }),
                &["x", "y"],
            ),
        ),
        tool(
            "ui_drag",
            "Drags with the left button held from one position to another (the screenshot's pixels): sashes between parts, scroll bars.",
            object(
                json!({
                    "x": number("Start, from the left."), "y": number("Start, from the top."),
                    "to_x": number("End, from the left."), "to_y": number("End, from the top."),
                }),
                &["x", "y", "to_x", "to_y"],
            ),
        ),
        tool(
            "ui_type",
            "Types text where the keyboard focus is (click a field first). submit: true presses Enter after.",
            object(
                json!({
                    "text": string("What to type."), "submit": boolean("Press Enter after typing."),
                }),
                &["text"],
            ),
        ),
        tool(
            "ui_key",
            "Presses a key or shortcut where the focus is: \"enter\", \"escape\", \"down\", \"tab\", \"f9\", \"ctrl-g\", \"ctrl-shift-p\". Keybindings are VS Code's.",
            object(
                json!({
                    "keys": string("The key, with modifiers joined by - (ctrl-shift-p); + works too."), "repeat": number("Times to press it (default 1)."),
                }),
                &["keys"],
            ),
        ),
        tool(
            "ui_scroll",
            "Scrolls what is at a position (the screenshot's pixels) by dy pixels down (negative: up).",
            object(
                json!({
                    "x": number("Pixels from the left."), "y": number("Pixels from the top."), "dy": number("Pixels down."),
                }),
                &["x", "y", "dy"],
            ),
        ),
        tool(
            "ui_commands",
            "The workbench's commands, as the command palette lists them: id, title, keybinding, and whether it can run now. query filters by words.",
            object(
                json!({
                    "query": string("Words to look for in titles and ids."),
                }),
                &[],
            ),
        ),
        tool(
            "ui_run_command",
            "Runs a command by id (from ui_commands), with an argument for commands that take one, as the command palette would.",
            object(
                json!({
                    "id": string("The command id, e.g. mapEditor.toggleBlueprint."), "arg": string("The argument, for commands that take one (a path)."),
                }),
                &["id"],
            ),
        ),
        tool(
            "ui_open",
            "Opens a file, a folder or a disc image in the page that fits it. assets_open opens a map and answers what it holds.",
            object(json!({ "path": string("What to open.") }), &["path"]),
        ),
        tool(
            "ui_close",
            "Closes the active editor, or every editor (all: true).",
            object(json!({ "all": boolean("Close every editor.") }), &[]),
        ),
        tool(
            "ui_dialog_answer",
            "Windows' own dialogs (file pickers, save-as, questions such as \"Save changes?\") cannot be clicked: answer the next one ahead, then click what opens it. Within a minute, the next dialog takes path (a file or folder), or button (a question's button by its label), or cancel.",
            object(
                json!({
                    "path": string("For a file picker or save-as: the file or folder."),
                    "button": string("For a question: the button's label (Save, Don't Save, Delete...)."),
                    "cancel": boolean("Cancel the next dialog."),
                }),
                &[],
            ),
        ),
        tool(
            "ui_window",
            "Minimises, maximises or restores the MapEditor window.",
            object(
                json!({
                    "action": { "type": "string", "enum": ["minimize", "maximize", "restore"], "description": "What to do." },
                }),
                &["action"],
            ),
        ),
        tool(
            "ui_read_output",
            "The text of an Output channel (the whole of it, beyond what a screenshot shows): MapEditor, Claude... Without channel, lists the channels.",
            object(
                json!({
                    "channel": string("The channel's name."), "last": number("Only the last this many lines."),
                }),
                &[],
            ),
        ),
        tool(
            "ui_wait",
            "Waits for the UI (a load) before looking again: ms milliseconds, at most 10000.",
            object(json!({ "ms": number("Milliseconds to wait.") }), &["ms"]),
        ),
    ]
}

// ── The screenshot ──────────────────────────────────────────────────────────

/// Screenshots wider than this are scaled down (they cost Claude tokens).
const MAX_WIDTH: u32 = 1600;

/// The window's client area as a PNG (base64), its width, and screenshot pixels per physical pixel.
#[cfg(windows)]
fn capture(hwnd: isize) -> Option<(String, u32, f32)> {
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn GetDC(hwnd: isize) -> isize;
        fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
        fn PrintWindow(hwnd: isize, hdc: isize, flags: u32) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
        fn SelectObject(hdc: isize, obj: isize) -> isize;
        fn GetDIBits(
            hdc: isize,
            bmp: isize,
            start: u32,
            lines: u32,
            bits: *mut u8,
            info: *mut BitmapInfoHeader,
            usage: u32,
        ) -> i32;
        fn DeleteObject(obj: isize) -> i32;
        fn DeleteDC(hdc: isize) -> i32;
    }
    const PW_CLIENTONLY_RENDERFULLCONTENT: u32 = 1 | 2;
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let (w, h, bgra) = unsafe {
        if GetClientRect(hwnd, &mut rect) == 0 {
            return None;
        }
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let screen = GetDC(hwnd);
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp);
        let printed = PrintWindow(hwnd, dc, PW_CLIENTONLY_RENDERFULLCONTENT);
        let mut info = BitmapInfoHeader {
            size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            width: w,
            height: -h, // top-down
            planes: 1,
            bit_count: 32,
            compression: 0,
            size_image: 0,
            x_ppm: 0,
            y_ppm: 0,
            clr_used: 0,
            clr_important: 0,
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let read = GetDIBits(dc, bmp, 0, h as u32, pixels.as_mut_ptr(), &mut info, 0);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(hwnd, screen);
        if printed == 0 || read == 0 {
            return None;
        }
        (w as u32, h as u32, pixels)
    };
    let mut rgba = bgra;
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    let mut picture = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut ratio = 1.;
    if w > MAX_WIDTH {
        ratio = MAX_WIDTH as f32 / w as f32;
        let nh = (h as f32 * ratio).round() as u32;
        picture = image::imageops::resize(
            &picture,
            MAX_WIDTH,
            nh,
            image::imageops::FilterType::Triangle,
        );
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some((base64(&png), (w as f32 * ratio).round() as u32, ratio))
}

#[cfg(not(windows))]
fn capture(_: isize) -> Option<(String, u32, f32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_characters() {
        let a = char_keystroke('A');
        assert_eq!(
            (a.key.as_str(), a.key_char.as_deref(), a.modifiers.shift),
            ("a", Some("A"), true)
        );
        assert_eq!(char_keystroke(' ').key, "space");
        assert_eq!(char_keystroke('\n').key, "enter");
        assert_eq!(token().len(), 32);
    }
}
