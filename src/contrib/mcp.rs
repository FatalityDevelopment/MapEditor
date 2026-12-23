//! MapEditor's MCP server: `MapEditor.exe mcp`, which an AI agent (Claude Code, Code Designer Studio's chat) starts. It
//! serves MCP over stdio (newline-delimited JSON-RPC) and passes each tool call over loopback to the MapEditor that
//! is open (mcp_app.rs), so what the AI does shows in the user's window. Listing the tools needs no window; the
//! first call opens MapEditor when it is not running.

use std::{
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

pub use super::mcp_app::start as listen;
use super::{map_editor, mcp_app};
use crate::{base::app_folder, platform::ai_tools::AiTool};

/// How long MapEditor may take to open.
const START: Duration = Duration::from_secs(40);
/// A disc image written, or a big package read, takes a while.
const ANSWER: Duration = Duration::from_secs(600);

/// Where the open MapEditor listens, and the word it wants to hear, in a file of the user's own.
fn info_file() -> Option<PathBuf> {
    app_folder::folder().map(|d| d.join("mcp.json"))
}

pub fn remember(port: u16, token: &str) -> io::Result<()> {
    let Some(file) = info_file() else {
        return Ok(());
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let info = json!({ "port": port, "token": token, "pid": std::process::id() });
    std::fs::write(file, info.to_string())
}

/// MapEditor closes: takes its file away, unless another one wrote it since.
pub fn forget() {
    let Some(file) = info_file() else { return };
    if read_info(&file).is_some_and(|i| i["pid"] == std::process::id()) {
        let _ = std::fs::remove_file(file);
    }
}

fn read_info(file: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// A connection to the open MapEditor, and its token.
fn connect() -> Option<(TcpStream, String)> {
    let info = read_info(&info_file()?)?;
    let port = u16::try_from(info["port"].as_u64()?).ok()?;
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&at, Duration::from_secs(2)).ok()?;
    Some((stream, info["token"].as_str()?.to_owned()))
}

/// The same, after opening MapEditor when it is not.
fn connect_or_open() -> Result<(TcpStream, String), String> {
    if let Some(open) = connect() {
        return Ok(open);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("MapEditor could not be opened: {e}"))?;
    let from = Instant::now();
    while from.elapsed() < START {
        std::thread::sleep(Duration::from_millis(200));
        if let Some(open) = connect() {
            return Ok(open);
        }
    }
    Err("MapEditor was started, but does not answer.".into())
}

/// One call to the open MapEditor: `{text, png, isError}`.
fn ask(
    (stream, token): (TcpStream, String),
    tool: &str,
    args: &Value,
    wait: Duration,
) -> Result<Value, String> {
    let _ = stream.set_read_timeout(Some(wait));
    let request = json!({ "token": token, "tool": tool, "args": args });
    writeln!(&stream, "{request}").map_err(|_| "MapEditor closed the connection.")?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| format!("MapEditor did not answer: {e}"))?;
    serde_json::from_str(&line).map_err(|_| "MapEditor did not answer.".into())
}

/// Has the MapEditor that is open show these files and come to the front. False when none is open.
pub fn hand_over(paths: &[PathBuf]) -> bool {
    let Some(open) = connect() else { return false };
    allow_front();
    let args = json!({ "paths": paths });
    ask(open, mcp_app::SHOW, &args, Duration::from_secs(5)).is_ok_and(|a| a["isError"] == false)
}

/// Windows lets only the program the user started come to the front, unless that one lets others.
fn allow_front() {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn AllowSetForegroundWindow(process: u32) -> i32;
        }
        const ANY: u32 = u32::MAX;
        unsafe { AllowSetForegroundWindow(ANY) };
    }
}

fn tools() -> Vec<Value> {
    let mut list: Vec<Value> = map_editor::ai_tools().iter().map(AiTool::listing).collect();
    list.extend(mcp_app::tools());
    list
}

/// Answers one JSON-RPC message (None for notifications); `call` runs a tool.
fn handle(message: &Value, call: impl Fn(&str, &Value) -> Result<Value, String>) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let reply = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let error = |code: i32, text: String| {
        Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } }))
    };
    match message["method"].as_str().unwrap_or_default() {
        "initialize" => reply(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "map-editor", "version": env!("CARGO_PKG_VERSION") },
            "instructions": map_editor::AI_INSTRUCTIONS,
        })),
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !tools().iter().any(|t| t["name"] == name) {
                return error(-32602, format!("No tool {name}"));
            }
            let none = json!({});
            let answer = call(name, params.get("arguments").unwrap_or(&none))
                .unwrap_or_else(|e| json!({ "text": e, "isError": true }));
            let mut content = vec![
                json!({ "type": "text", "text": answer["text"].as_str().unwrap_or_default() }),
            ];
            if let Some(png) = answer["png"].as_str() {
                content.push(json!({ "type": "image", "data": png, "mimeType": "image/png" }));
            }
            reply(json!({ "content": content, "isError": answer["isError"] == true }))
        }
        method => error(-32601, format!("No method {method}")),
    }
}

/// Serves MCP on stdin and stdout until stdin closes.
pub fn serve() {
    let mut out = io::stdout();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let answer = handle(&message, |tool, args| {
            ask(connect_or_open()?, tool, args, ANSWER)
        });
        if let Some(answer) = answer {
            let _ = writeln!(out, "{answer}");
            let _ = out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_its_tools_without_a_window_and_answers_calls() {
        let call = |tool: &str, args: &Value| match tool {
            "assets_view" => {
                Ok(json!({ "text": format!("{args}"), "png": "iVBO", "isError": false }))
            }
            _ => Err("It is closed.".into()),
        };
        let ask = |method: &str, params: Value| {
            handle(
                &json!({ "id": 1, "method": method, "params": params }),
                call,
            )
            .unwrap()
        };
        let init = ask("initialize", json!({ "protocolVersion": "2025-06-18" }));
        assert_eq!(init["result"]["serverInfo"]["name"], "map-editor");
        assert!(
            init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("assets_open")
        );
        let list = ask("tools/list", json!({}));
        let names: Vec<_> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"assets_open") && names.contains(&"ui_screenshot"));
        assert!(!names.contains(&mcp_app::SHOW));
        let seen = ask(
            "tools/call",
            json!({ "name": "assets_view", "arguments": { "yaw": 1 } }),
        );
        assert_eq!(seen["result"]["content"][0]["text"], r#"{"yaw":1}"#);
        assert_eq!(seen["result"]["content"][1]["mimeType"], "image/png");
        let failed = ask("tools/call", json!({ "name": "assets_open" }));
        assert_eq!(failed["result"]["isError"], true);
        assert_eq!(
            ask("tools/call", json!({ "name": "nope" }))["error"]["code"],
            -32602
        );
        assert!(handle(&json!({ "method": "notifications/initialized" }), call).is_none());
    }
}
