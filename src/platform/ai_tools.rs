//! Tools features give an AI agent: each a name, what it does, the JSON schema of its input, whether it only reads or
//! also changes something, and what runs it. The MCP server (contrib/mcp.rs) lists them. A tool answers once, with
//! text (and a picture) or an error, on the UI thread.

use std::rc::Rc;

use gpui_kit::{App, Global};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Only looks.
    Read,
    /// Changes what is open, or files.
    Write,
}

/// What Claude gets back: text, and a picture (a PNG, in base64) where one says more.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    pub png: Option<String>,
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self { text, png: None }
    }
}

/// What a tool answers: the text Claude reads, or why it could not.
pub type Done = Box<dyn FnOnce(Result<String, String>, &mut App)>;
/// The same, for tools that may answer with a picture.
pub type Answered = Box<dyn FnOnce(Result<Answer, String>, &mut App)>;
pub type Run = Rc<dyn Fn(Value, &mut App, Answered)>;

#[derive(Clone)]
pub struct AiTool {
    pub name: &'static str,
    pub description: &'static str,
    pub input: Value,
    pub risk: Risk,
    /// Uses something there is one of, so one call at a time though it only reads.
    pub exclusive: bool,
    pub run: Run,
}

impl AiTool {
    pub fn new(
        name: &'static str,
        risk: Risk,
        description: &'static str,
        input: Value,
        run: impl Fn(Value, &mut App, Done) + 'static,
    ) -> Self {
        Self::pictured(name, risk, description, input, move |args, cx, done| {
            let text = |r: Result<String, String>, cx: &mut App| done(r.map(Answer::from), cx);
            run(args, cx, Box::new(text))
        })
    }

    /// A tool that may answer with a picture.
    pub fn pictured(
        name: &'static str,
        risk: Risk,
        description: &'static str,
        input: Value,
        run: impl Fn(Value, &mut App, Answered) + 'static,
    ) -> Self {
        Self {
            name,
            description,
            input,
            risk,
            exclusive: risk == Risk::Write,
            run: Rc::new(run),
        }
    }

    /// A tool that answers at once.
    pub fn sync(
        name: &'static str,
        risk: Risk,
        description: &'static str,
        input: Value,
        run: impl Fn(&Value, &mut App) -> Result<String, String> + 'static,
    ) -> Self {
        Self::new(name, risk, description, input, move |args, cx, done| {
            let result = run(&args, cx);
            done(result, cx)
        })
    }

    /// As MCP's `tools/list` describes it.
    pub fn listing(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input,
            "annotations": { "readOnlyHint": self.risk == Risk::Read },
        })
    }
}

#[derive(Default)]
struct Registry(Vec<AiTool>);
impl Global for Registry {}

/// Adds a tool, in the place of one with its name.
pub fn register(cx: &mut App, tool: AiTool) {
    let list = &mut cx.default_global::<Registry>().0;
    list.retain(|t| t.name != tool.name);
    list.push(tool);
}

pub fn find(cx: &App, name: &str) -> Option<AiTool> {
    let list = &cx.try_global::<Registry>()?.0;
    list.iter().find(|t| t.name == name).cloned()
}

// ── Schemas and arguments ───────────────────────────────────────────────────

pub fn string(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}
pub fn number(description: &str) -> Value {
    json!({ "type": "number", "description": description })
}
pub fn boolean(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}
pub fn array(description: &str, items: Value) -> Value {
    json!({ "type": "array", "description": description, "items": items })
}
pub fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// A string argument, trimmed; None when missing or empty.
pub fn arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// A string argument that must be there.
pub fn need(args: &Value, key: &str) -> Result<String, String> {
    arg(args, key).ok_or_else(|| format!("Pass {key}."))
}

pub fn flag(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

/// A count argument (a number, or digits in a string), else `default`.
pub fn count(args: &Value, key: &str, default: u64) -> u64 {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_counts_and_their_defaults() {
        assert_eq!(count(&json!({ "n": "7" }), "n", 1), 7);
        assert_eq!(count(&json!({}), "n", 3), 3);
    }
}
