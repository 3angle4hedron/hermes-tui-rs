//! Parser for the newline-delimited JSON stream emitted by
//! `lobotomy chat -q … --format stream-json`.
//!
//! The protocol is `system/init` → `text` deltas / `tool_use` / `tool_result`
//! → one terminal `result`. Unknown event types and non-JSON lines are
//! tolerated (ignored) so a stray diagnostic on stdout never breaks a turn.

use serde_json::Value;

/// Token counts reported by the terminal `result` event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Prompt tokens.
    pub input: u64,
    /// Completion tokens.
    pub output: u64,
    /// Total tokens as reported by the engine.
    pub total: u64,
    /// Prompt tokens served from cache.
    pub cache_read: u64,
    /// Prompt tokens written to cache.
    pub cache_write: u64,
}

impl Tokens {
    /// Sum two token reports.
    pub fn added(&self, other: &Tokens) -> Tokens {
        Tokens {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            total: self.total.saturating_add(other.total),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
        }
    }
}

/// An approval request emitted by the child process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// Request id used to pair the decision with the prompt.
    pub id: Option<String>,
    /// Command or tool call waiting for a decision.
    pub command: String,
    /// Human explanation of what is being approved.
    pub description: String,
    /// Whether "allow for this session" is offered.
    pub allow_session: bool,
    /// Whether "always allow" is offered.
    pub allow_permanent: bool,
}

/// A clarify question emitted by the child process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClarifyRequest {
    /// Prompt id used to pair the answer with the question.
    pub id: Option<String>,
    /// The question text.
    pub question: String,
    /// Suggested answers, when the agent offered choices.
    pub choices: Vec<String>,
    /// Whether several choices may be picked.
    pub multi_select: bool,
}

/// One parsed stream event.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `{"type":"system","subtype":"init",...}`.
    Init {
        /// Model name if the stream reported one.
        model: Option<String>,
        /// Session id if the stream reported one.
        session_id: Option<String>,
    },
    /// `{"type":"text","text":"…"}` delta. Concatenating deltas reproduces the reply.
    Text(String),
    /// `{"type":"tool_use","name":…,"tool_call_id":…,"input":{…}}`.
    ToolUse {
        /// Tool name.
        name: String,
        /// Call id when present.
        id: Option<String>,
        /// Tool arguments, when they were a JSON object.
        input: Option<Value>,
    },
    /// `{"type":"tool_result","name":…,"output":…,"duration_ms":…,"is_error":…}`.
    ToolResult {
        /// Tool name.
        name: String,
        /// Call id when present.
        id: Option<String>,
        /// Tool output (already capped by Lobotomy Labs at 5000 chars).
        output: String,
        /// Wall-clock duration of the tool call.
        duration_ms: Option<u64>,
        /// Whether the tool call failed.
        is_error: bool,
    },
    /// Terminal `{"type":"result",…}` envelope.
    Result {
        /// Session id to resume.
        session_id: Option<String>,
        /// Process exit code reported by the envelope.
        exit_code: Option<i32>,
        /// Final reply text.
        text: Option<String>,
        /// Token counts, when reported.
        tokens: Option<Tokens>,
        /// Run duration in milliseconds, when reported.
        duration_ms: Option<u64>,
        /// Error text, when the run failed.
        error: Option<String>,
        /// Cost in USD, when the stream reported one.
        cost_usd: Option<f64>,
    },
    /// `{"type":"reasoning","text":"…"}` thinking delta.
    Reasoning(String),
    /// `{"type":"approval",…}` approval request.
    Approval(ApprovalRequest),
    /// `{"type":"clarify",…}` question waiting for an answer.
    Clarify(ClarifyRequest),
    /// A JSON object of a type this front-end does not model.
    Other,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn non_empty(v: &Value, key: &str) -> Option<String> {
    str_field(v, key).filter(|s| !s.is_empty())
}

fn u64_field(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn i32_field(v: &Value, key: &str) -> Option<i32> {
    v.get(key).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok())
}

fn bool_field(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

/// Parse a JSON number or numeric string, including nested `{usd: …}` shapes.
fn number_like(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<f64>().ok();
    }
    for key in ["usd", "total_cost_usd", "total"] {
        if let Some(n) = v.get(key).and_then(Value::as_f64) {
            return Some(n);
        }
    }
    None
}

fn cost_of(v: &Value) -> Option<f64> {
    for key in ["cost_usd", "cost"] {
        if let Some(x) = v.get(key)
            && let Some(n) = number_like(x)
        {
            return Some(n);
        }
    }
    for parent in ["usage", "stats"] {
        if let Some(p) = v.get(parent) {
            for key in ["cost_usd", "cost"] {
                if let Some(n) = p.get(key).and_then(number_like) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn tokens_of(v: &Value) -> Option<Tokens> {
    let t = v.get("tokens").or_else(|| v.get("usage"))?;
    if !t.is_object() && t.as_u64().is_none() {
        return None;
    }
    let get = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
    let input = get("input");
    let output = get("output");
    let mut total = get("total");
    if total == 0 {
        total = input.saturating_add(output);
    }
    Some(Tokens { input, output, total, cache_read: get("cache_read"), cache_write: get("cache_write") })
}

fn id_field(v: &Value) -> Option<String> {
    ["request_id", "id", "prompt_id", "tool_call_id"].iter().find_map(|k| non_empty(v, k))
}

fn text_field(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| str_field(v, k)).filter(|s| !s.is_empty())
}

fn command_field(v: &Value) -> String {
    match v.get("command") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            items.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>().join(" ")
        }
        _ => v
            .get("tool")
            .and_then(Value::as_str)
            .or_else(|| v.get("name").and_then(Value::as_str))
            .unwrap_or("")
            .to_string(),
    }
}

fn string_list(v: &Value, key: &str) -> Vec<String> {
    let Some(arr) = v.get(key).and_then(Value::as_array) else { return Vec::new() };
    arr.iter()
        .filter_map(|x| match x {
            Value::String(s) => Some(s.clone()),
            Value::Object(_) => ["label", "value", "text", "title"]
                .iter()
                .find_map(|k| x.get(*k).and_then(Value::as_str))
                .map(str::to_string),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn approval_of(v: &Value) -> ApprovalRequest {
    ApprovalRequest {
        id: id_field(v),
        command: command_field(v),
        description: text_field(v, &["description", "reason", "message", "detail"]).unwrap_or_default(),
        allow_session: bool_field(v, "allow_session").unwrap_or(true),
        allow_permanent: bool_field(v, "allow_permanent").unwrap_or(true),
    }
}

fn clarify_of(v: &Value) -> ClarifyRequest {
    // Either a single question object or a `questions: [{…}]` batch; the
    // first question is the one a single answer resolves.
    let first = v.get("questions").and_then(Value::as_array).and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let pick = |key: &str| v.get(key).filter(|x| !x.is_null()).or_else(|| first.get(key));
    let question = pick("question")
        .or_else(|| pick("text"))
        .or_else(|| pick("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // `choices` may live on the envelope or on the nested question object.
    let choices = {
        let from_envelope = string_list(v, "choices");
        if from_envelope.is_empty() { string_list(&first, "choices") } else { from_envelope }
    };
    let multi_select = bool_field(v, "multi_select")
        .or_else(|| bool_field(v, "multiSelect"))
        .or_else(|| first.get("multi_select").and_then(Value::as_bool))
        .unwrap_or(false);
    ClarifyRequest { id: id_field(v), question, choices, multi_select }
}

/// Parse one stdout line. Returns `None` for blank lines and non-JSON junk.
pub fn parse_event_line(line: &str) -> Option<Event> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(trimmed).ok()?;
    if !v.is_object() {
        return None;
    }
    let ty = v.get("type")?.as_str()?;
    match ty {
        "system" => match v.get("subtype").and_then(Value::as_str) {
            Some("init") | None => {
                Some(Event::Init { model: non_empty(&v, "model"), session_id: non_empty(&v, "session_id") })
            }
            Some(_) => Some(Event::Other),
        },
        "text" => Some(Event::Text(str_field(&v, "text").unwrap_or_default())),
        "reasoning" | "thinking" => {
            Some(Event::Reasoning(text_field(&v, &["text", "delta", "thinking", "content"]).unwrap_or_default()))
        }
        "approval" | "approval_request" | "approval_required" => Some(Event::Approval(approval_of(&v))),
        "clarify" | "clarify_request" | "clarify_question" => Some(Event::Clarify(clarify_of(&v))),
        "tool_use" => Some(Event::ToolUse {
            name: str_field(&v, "name").unwrap_or_else(|| "unknown".to_string()),
            id: non_empty(&v, "tool_call_id").or_else(|| non_empty(&v, "id")),
            input: v.get("input").cloned(),
        }),
        "tool_result" => {
            let output = match v.get("output") {
                Some(Value::String(s)) => s.clone(),
                Some(other) if !other.is_null() => other.to_string(),
                _ => String::new(),
            };
            Some(Event::ToolResult {
                name: str_field(&v, "name").unwrap_or_else(|| "unknown".to_string()),
                id: non_empty(&v, "tool_call_id").or_else(|| non_empty(&v, "id")),
                output,
                duration_ms: u64_field(&v, "duration_ms"),
                is_error: bool_field(&v, "is_error").unwrap_or(false),
            })
        }
        "result" => Some(Event::Result {
            session_id: non_empty(&v, "session_id"),
            exit_code: i32_field(&v, "exit_code"),
            text: str_field(&v, "text"),
            tokens: tokens_of(&v),
            duration_ms: u64_field(&v, "duration_ms"),
            error: non_empty(&v, "error"),
            cost_usd: cost_of(&v),
        }),
        _ => Some(Event::Other),
    }
}

/// Extract the session id from one stderr line, matching `session_id: <id>` or
/// `Session: <id>` as printed by Lobotomy Labs after a run.
pub fn session_id_from_stderr(line: &str) -> Option<String> {
    let t = line.trim();
    for prefix in ["session_id:", "Session:"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let id = rest.trim();
            if !id.is_empty() {
                return Some(id.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_init_event() {
        let ev = parse_event_line(
            r#"{"type": "system", "subtype": "init", "model": "deepseek/x", "session_id": "", "timestamp": 1}"#,
        )
        .unwrap();
        assert_eq!(ev, Event::Init { model: Some("deepseek/x".to_string()), session_id: None });
    }

    #[test]
    fn parses_text_delta() {
        let ev = parse_event_line(r#"{"type": "text", "text": "hel", "timestamp": 2}"#).unwrap();
        assert_eq!(ev, Event::Text("hel".to_string()));
    }

    #[test]
    fn parses_tool_use() {
        let ev = parse_event_line(
            r#"{"type": "tool_use", "name": "read_file", "tool_call_id": "call-1", "input": {"path": "README.md"}}"#,
        )
        .unwrap();
        match ev {
            Event::ToolUse { name, id, input } => {
                assert_eq!(name, "read_file");
                assert_eq!(id.as_deref(), Some("call-1"));
                let input = input.unwrap();
                assert_eq!(input["path"], "README.md");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_tool_result() {
        let ev = parse_event_line(
            r#"{"type": "tool_result", "name": "read_file", "tool_call_id": "call-1", "output": "line one\n", "duration_ms": 12, "is_error": false}"#,
        )
        .unwrap();
        match ev {
            Event::ToolResult { name, id, output, duration_ms, is_error } => {
                assert_eq!(name, "read_file");
                assert_eq!(id.as_deref(), Some("call-1"));
                assert_eq!(output, "line one\n");
                assert_eq!(duration_ms, Some(12));
                assert!(!is_error);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_result_with_tokens() {
        let ev = parse_event_line(
            r#"{"type": "result", "session_id": "local-abc", "exit_code": 0, "text": "ok", "tokens": {"input": 47800, "output": 5, "total": 47805, "cache_read": 8448, "cache_write": 0}, "duration_ms": 7739}"#,
        )
        .unwrap();
        match ev {
            Event::Result { session_id, exit_code, text, tokens, duration_ms, error, cost_usd } => {
                assert_eq!(session_id.as_deref(), Some("local-abc"));
                assert_eq!(exit_code, Some(0));
                assert_eq!(text.as_deref(), Some("ok"));
                assert_eq!(duration_ms, Some(7739));
                assert!(error.is_none());
                assert!(cost_usd.is_none());
                let t = tokens.unwrap();
                assert_eq!(t.input, 47800);
                assert_eq!(t.output, 5);
                assert_eq!(t.total, 47805);
                assert_eq!(t.cache_read, 8448);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_result_error_and_cost() {
        let ev = parse_event_line(
            r#"{"type": "result", "session_id": "s1", "exit_code": 1, "text": "", "error": "provider down", "cost_usd": 0.0125, "tokens": {"input": 10, "output": 0}}"#,
        )
        .unwrap();
        match ev {
            Event::Result { exit_code, error, cost_usd, tokens, .. } => {
                assert_eq!(exit_code, Some(1));
                assert_eq!(error.as_deref(), Some("provider down"));
                assert_eq!(cost_usd, Some(0.0125));
                let t = tokens.unwrap();
                assert_eq!(t.total, 10, "total falls back to input + output");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_reasoning_deltas() {
        assert_eq!(
            parse_event_line(r#"{"type": "reasoning", "text": "weighing options"}"#),
            Some(Event::Reasoning("weighing options".to_string()))
        );
        assert_eq!(
            parse_event_line(r#"{"type": "thinking", "delta": "step 2"}"#),
            Some(Event::Reasoning("step 2".to_string()))
        );
    }

    #[test]
    fn parses_approval_request() {
        let ev = parse_event_line(
            r#"{"type": "approval", "request_id": "req-7", "command": ["rm", "-rf", "tmp/x"], "description": "delete temp files", "allow_session": true, "allow_permanent": false}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            Event::Approval(ApprovalRequest {
                id: Some("req-7".to_string()),
                command: "rm -rf tmp/x".to_string(),
                description: "delete temp files".to_string(),
                allow_session: true,
                allow_permanent: false,
            })
        );
        // Alias event type, string command, defaults for the flags.
        match parse_event_line(r#"{"type": "approval_required", "id": "r1", "tool": "terminal"}"#).unwrap() {
            Event::Approval(req) => {
                assert_eq!(req.id.as_deref(), Some("r1"));
                assert_eq!(req.command, "terminal");
                assert!(req.allow_session && req.allow_permanent);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_clarify_single_and_batch() {
        let ev = parse_event_line(
            r#"{"type": "clarify", "prompt_id": "q-1", "question": "Which branch?", "choices": ["main", "dev"], "multi_select": false}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            Event::Clarify(ClarifyRequest {
                id: Some("q-1".to_string()),
                question: "Which branch?".to_string(),
                choices: vec!["main".to_string(), "dev".to_string()],
                multi_select: false,
            })
        );
        match parse_event_line(
            r#"{"type": "clarify_request", "id": "q-2", "questions": [{"question": "Pick targets", "choices": [{"label": "api"}, {"label": "web"}], "multi_select": true}]}"#,
        )
        .unwrap()
        {
            Event::Clarify(req) => {
                assert_eq!(req.question, "Pick targets");
                assert_eq!(req.choices, vec!["api".to_string(), "web".to_string()]);
                assert!(req.multi_select);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn tolerance_for_junk_and_unknown_types() {
        assert!(parse_event_line("").is_none());
        assert!(parse_event_line("not json at all").is_none());
        assert!(parse_event_line("[1,2,3]").is_none());
        assert!(parse_event_line(r#"{"no_type": true}"#).is_none());
        assert_eq!(parse_event_line(r#"{"type": "ping", "text": "..."}"#), Some(Event::Other));
        assert_eq!(parse_event_line(r#"{"type": "system", "subtype": "other"}"#), Some(Event::Other));
    }

    #[test]
    fn stderr_session_id() {
        assert_eq!(session_id_from_stderr("session_id: local-123"), Some("local-123".to_string()));
        assert_eq!(session_id_from_stderr("Session: local-456\n"), Some("local-456".to_string()));
        assert_eq!(session_id_from_stderr("other line"), None);
        assert_eq!(session_id_from_stderr("session_id:"), None);
    }

    #[test]
    fn token_addition() {
        let a = Tokens { input: 10, output: 2, total: 12, cache_read: 1, cache_write: 0 };
        let b = Tokens { input: 5, output: 3, total: 8, cache_read: 0, cache_write: 1 };
        let c = a.added(&b);
        assert_eq!(c.input, 15);
        assert_eq!(c.output, 5);
        assert_eq!(c.total, 20);
        assert_eq!(c.cache_read, 1);
        assert_eq!(c.cache_write, 1);
    }
}
