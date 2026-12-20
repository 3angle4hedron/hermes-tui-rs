//! `/import` — session import from Claude Code / Codex.
//!
//! Foreign histories are read-only: Claude Code session logs under
//! `~/.claude/projects/*/*.jsonl` (`CLAUDE_CONFIG_DIR` relocates the root) and
//! Codex CLI rollouts under `~/.codex/sessions/**/rollout-*.jsonl`
//! (`CODEX_HOME` relocates the root). Listing and preview are dry-run; the only
//! write path is `/import --apply`, which inserts one session row and its
//! messages into the profile's `state.db` with `origin_json.imported_from`
//! provenance — the same shape Hermes's own foreign import writes, so a re-import
//! is recognised and returns the existing id.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::types::Value;
use serde_json::{Value as JsonValue, json};

use crate::sessions;

/// Largest foreign log read (32 MB, the same limit the desktop importer uses).
const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;
/// Longest title line kept in the session title.
const TITLE_MAX: usize = 60;
/// Longest preview message body shown.
const PREVIEW_CLIP: usize = 300;
/// Most preview messages shown.
const PREVIEW_MESSAGES: usize = 40;

/// Usage line for every `/import` form.
pub const USAGE: &str =
    "usage: /import [list [claude|codex] [limit]|preview <n>|<n>|--apply <n>|--apply <claude|codex> <path>]";

/// Which foreign agent wrote the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Claude Code (`~/.claude/projects`).
    Claude,
    /// Codex CLI (`~/.codex/sessions`).
    Codex,
}

impl Source {
    /// Parse a source name (`claude` or `codex`).
    pub fn parse(s: &str) -> Option<Source> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Source::Claude),
            "codex" | "codex-cli" => Some(Source::Codex),
            _ => None,
        }
    }

    /// Short source key (`claude` / `codex`).
    pub fn key(self) -> &'static str {
        match self {
            Source::Claude => "claude",
            Source::Codex => "codex",
        }
    }

    /// Human label shown in listings and titles.
    pub fn label(self) -> &'static str {
        match self {
            Source::Claude => "Claude Code",
            Source::Codex => "Codex CLI",
        }
    }

    /// `source` / `imported_from.tool` value written to `state.db`.
    pub fn tool(self) -> &'static str {
        match self {
            Source::Claude => "claude-code",
            Source::Codex => "codex-cli",
        }
    }
}

/// One normalized conversation turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// `user` or `assistant`.
    pub role: String,
    /// Plain-text body.
    pub content: String,
}

/// One discovered foreign session.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeignSession {
    /// Originating tool.
    pub source: Source,
    /// Path to the read-only foreign log.
    pub path: PathBuf,
    /// File mtime (Unix seconds).
    pub mtime: f64,
    /// Working directory recorded in the log, if any.
    pub cwd: Option<String>,
    /// Summary/title guess from the log, if any.
    pub title: Option<String>,
    /// The foreign tool's own session id, if recorded.
    pub foreign_id: Option<String>,
    /// Normalized, alternating turns.
    pub turns: Vec<Turn>,
}

impl ForeignSession {
    /// Readable title: the log's summary, else its first user line, else the file stem.
    pub fn display_title(&self) -> String {
        if let Some(t) = self.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            return t.to_string();
        }
        if let Some(line) = first_user_line(&self.turns) {
            return line;
        }
        self.path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| self.source.label().to_string())
    }
}

/// Where a preview/import points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// 1-based position in the newest-first foreign list.
    Index(usize),
    /// An explicit foreign log path (source optional: inferred from the path).
    File {
        /// Explicit source when given; otherwise inferred.
        source: Option<Source>,
        /// Log path (may start with `~`).
        path: PathBuf,
    },
}

/// One parsed `/import` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/import [list] [claude|codex] [limit]`.
    List {
        /// Optional source filter.
        source: Option<Source>,
        /// Maximum rows shown (1..=500).
        limit: usize,
    },
    /// `/import preview <n>` or `/import <n>`: dry-run preview.
    Preview {
        /// Session target.
        target: Target,
    },
    /// `/import --apply ...`: write the imported session.
    Import {
        /// Session target.
        target: Target,
    },
}

/// Outcome of a real import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Hermes session id.
    pub id: String,
    /// Stored session title.
    pub title: String,
    /// Live messages written (0 when already imported).
    pub messages: usize,
    /// True when the foreign session had already been imported.
    pub already: bool,
}

/// Parse the text after `/import`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(Action::List { source: None, limit: 20 });
    }
    let (first, rest) = match arg.split_once(char::is_whitespace) {
        Some((f, r)) => (f, r.trim()),
        None => (arg, ""),
    };
    match first {
        "list" => {
            let mut source = None;
            let mut limit = 20usize;
            for tok in rest.split_whitespace() {
                if let Some(s) = Source::parse(tok) {
                    source = Some(s);
                } else if let Ok(n) = tok.parse::<usize>() {
                    if !(1..=500).contains(&n) {
                        return Err(format!("usage: /import list [claude|codex] [1..=500]\n{USAGE}"));
                    }
                    limit = n;
                } else {
                    return Err(format!("unknown /import list argument {tok}\n{USAGE}"));
                }
            }
            Ok(Action::List { source, limit })
        }
        "preview" => Ok(Action::Preview { target: parse_target(rest)? }),
        "apply" | "--apply" => Ok(Action::Import { target: parse_target(rest)? }),
        _ => {
            // `/import <n>` or `/import <path>` is a dry-run preview.
            let text = if rest.is_empty() { first.to_string() } else { arg.to_string() };
            Ok(Action::Preview { target: parse_target(&text)? })
        }
    }
}

fn parse_target(rest: &str) -> Result<Target, String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Err(format!("missing session index or path\n{USAGE}"));
    }
    if let Ok(n) = rest.parse::<usize>() {
        if n == 0 {
            return Err(format!("session index starts at 1\n{USAGE}"));
        }
        return Ok(Target::Index(n));
    }
    if let Some((first, tail)) = rest.split_once(char::is_whitespace)
        && let Some(source) = Source::parse(first)
    {
        let path = tail.trim();
        if path.is_empty() {
            return Err(format!("missing path after {first}\n{USAGE}"));
        }
        return Ok(Target::File { source: Some(source), path: PathBuf::from(expand_tilde(path)) });
    }
    Ok(Target::File { source: None, path: PathBuf::from(expand_tilde(rest)) })
}

fn expand_tilde(raw: &str) -> String {
    if raw == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| "~".to_string());
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return format!("{home}/{rest}");
    }
    raw.to_string()
}

// ---------------------------------------------------------------- discovery

fn env_override(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(expand_tilde(&s)))
}

/// The directory searched for one source's logs.
pub fn source_root(home: &Path, source: Source) -> PathBuf {
    match source {
        Source::Claude => {
            let base = env_override("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
            base.join("projects")
        }
        Source::Codex => {
            let base = env_override("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
            base.join("sessions")
        }
    }
}

fn collect_files(dir: &Path, source: Source, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if source == Source::Codex {
                collect_files(&path, source, out);
            } else if let Ok(sub) = fs::read_dir(&path) {
                for file in sub.flatten() {
                    let p = file.path();
                    if p.extension().is_some_and(|e| e == "jsonl") && p.is_file() {
                        out.push(p);
                    }
                }
            }
        }
    }
}

fn codex_logs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            codex_logs(&path, out);
        } else if ft.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                out.push(path);
            }
        }
    }
}

/// Every foreign log path for one source, newest first.
pub fn log_paths(home: &Path, source: Source) -> Vec<PathBuf> {
    let root = source_root(home, source);
    let mut paths = Vec::new();
    match source {
        Source::Claude => collect_files(&root, source, &mut paths),
        Source::Codex => codex_logs(&root, &mut paths),
    }
    paths
}

fn mtime_of(path: &Path) -> f64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn read_lines(path: &Path) -> Vec<JsonValue> {
    let Ok(meta) = fs::metadata(path) else { return Vec::new() };
    if meta.len() > MAX_LOG_BYTES {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(line) {
            out.push(JsonValue::Object(obj));
        }
    }
    out
}

fn json_str(v: &JsonValue, key: &str) -> Option<String> {
    v.get(key).and_then(JsonValue::as_str).map(str::to_string)
}

fn block_text(block: &JsonValue) -> String {
    match block {
        JsonValue::String(s) => s.clone(),
        JsonValue::Object(o) => match o.get("type").and_then(JsonValue::as_str) {
            Some("text") | Some("input_text") | Some("output_text") => {
                o.get("text").and_then(JsonValue::as_str).unwrap_or("").to_string()
            }
            Some("tool_use") => {
                format!("[ran tool: {}]", o.get("name").and_then(JsonValue::as_str).unwrap_or("tool"))
            }
            Some("image") => "[image]".to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn flatten_blocks(content: &JsonValue) -> String {
    match content {
        JsonValue::String(s) => s.clone(),
        JsonValue::Array(items) => items
            .iter()
            .map(|b| block_text(b).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// User messages that are injected context wrappers, not typed input.
fn is_wrapper_tag(text: &str) -> bool {
    let trimmed = text.trim_start();
    let lower: String = trimmed.chars().take(48).collect::<String>().to_ascii_lowercase();
    const TAGS: &[&str] = &[
        "<user_instructions",
        "<environment_context",
        "<recommended_plugins",
        "<skills_instructions",
        "<turn_context",
        "<command-name",
        "<command-message",
        "<local-command-stdout",
        "<system-reminder",
    ];
    for tag in TAGS {
        if let Some(rest) = lower.strip_prefix(tag)
            && !rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return true;
        }
    }
    for tag in ["<permissions_instructions", "<permissions-instructions"] {
        if let Some(rest) = lower.strip_prefix(tag)
            && !rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return true;
        }
    }
    false
}

fn message_turn(message: &JsonValue) -> Option<(String, String)> {
    let role = message.get("role").and_then(JsonValue::as_str)?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let text = flatten_blocks(message.get("content").unwrap_or(&JsonValue::Null));
    if text.trim().is_empty() {
        return None;
    }
    if role == "user" && is_wrapper_tag(&text) {
        return None;
    }
    Some((role.to_string(), text))
}

/// Merge consecutive same-role turns and guarantee strict alternation.
fn merge_turns(raw: Vec<(String, String)>) -> Vec<Turn> {
    let mut merged: Vec<Turn> = Vec::new();
    for (role, text) in raw {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.role == role
        {
            last.content.push_str("\n\n");
            last.content.push_str(text);
        } else {
            merged.push(Turn { role, content: text.to_string() });
        }
    }
    if merged.first().map(|t| t.role.as_str()) == Some("assistant") {
        merged.insert(
            0,
            Turn {
                role: "user".to_string(),
                content: "(imported conversation begins with an assistant reply)".to_string(),
            },
        );
    }
    merged
}

fn first_user_line(turns: &[Turn]) -> Option<String> {
    for t in turns {
        if t.role == "user" {
            let line = t.content.trim().split('\n').next().unwrap_or("").trim();
            if !line.is_empty() {
                return Some(clip(line, TITLE_MAX));
            }
        }
    }
    None
}

fn parse_claude(path: &Path) -> ForeignSession {
    let mut raw = Vec::new();
    let mut cwd = None;
    let mut foreign_id = None;
    let mut summary = None;
    for obj in read_lines(path) {
        match obj.get("type").and_then(JsonValue::as_str) {
            Some("summary") => {
                if let Some(s) = json_str(&obj, "summary").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                    summary = Some(s);
                }
            }
            Some("user") | Some("assistant") => {
                if obj.get("isSidechain").and_then(JsonValue::as_bool) == Some(true)
                    || obj.get("isMeta").and_then(JsonValue::as_bool) == Some(true)
                {
                    continue;
                }
                if cwd.is_none() {
                    cwd = json_str(&obj, "cwd");
                }
                if foreign_id.is_none() {
                    foreign_id = json_str(&obj, "sessionId");
                }
                if let Some(message) = obj.get("message")
                    && let Some(turn) = message_turn(message)
                {
                    raw.push(turn);
                }
            }
            _ => {}
        }
    }
    let turns = merge_turns(raw);
    ForeignSession {
        source: Source::Claude,
        path: path.to_path_buf(),
        mtime: mtime_of(path),
        cwd,
        title: summary,
        foreign_id,
        turns,
    }
}

fn parse_codex(path: &Path) -> ForeignSession {
    let mut raw = Vec::new();
    let mut cwd = None;
    let mut foreign_id = None;
    for obj in read_lines(path) {
        let Some(payload) = obj.get("payload").filter(|p| p.is_object()) else { continue };
        match obj.get("type").and_then(JsonValue::as_str) {
            Some("session_meta") => {
                if let Some(c) = json_str(payload, "cwd") {
                    cwd = Some(c);
                }
                if let Some(id) = json_str(payload, "session_id").or_else(|| json_str(payload, "id")) {
                    foreign_id = Some(id);
                }
            }
            Some("response_item") => match payload.get("type").and_then(JsonValue::as_str) {
                Some("message") => {
                    if let Some(turn) = message_turn(payload) {
                        raw.push(turn);
                    }
                }
                Some("custom_tool_call") | Some("function_call") | Some("local_shell_call") => {
                    let name = json_str(payload, "name")
                        .or_else(|| json_str(payload, "tool"))
                        .unwrap_or_else(|| "tool".to_string());
                    raw.push(("assistant".to_string(), format!("[ran tool: {name}]")));
                }
                _ => {}
            },
            _ => {}
        }
    }
    let turns = merge_turns(raw);
    ForeignSession {
        source: Source::Codex,
        path: path.to_path_buf(),
        mtime: mtime_of(path),
        cwd,
        title: None,
        foreign_id,
        turns,
    }
}

fn parse_file(source: Source, path: &Path) -> Result<ForeignSession, String> {
    let session = match source {
        Source::Claude => parse_claude(path),
        Source::Codex => parse_codex(path),
    };
    if session.turns.is_empty() {
        return Err(format!("no readable conversation messages in {}", path.display()));
    }
    Ok(session)
}

/// All readable foreign sessions across both tools, newest first.
pub fn gather(home: &Path, source: Option<Source>) -> Vec<ForeignSession> {
    let sources: &[Source] = match source {
        Some(Source::Claude) => &[Source::Claude],
        Some(Source::Codex) => &[Source::Codex],
        None => &[Source::Claude, Source::Codex],
    };
    let mut out = Vec::new();
    for &src in sources {
        for path in log_paths(home, src) {
            if let Ok(session) = parse_file(src, &path) {
                out.push(session);
            }
        }
    }
    out.sort_by(|a, b| {
        b.mtime.partial_cmp(&a.mtime).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.path.cmp(&b.path))
    });
    out
}

fn infer_source(path: &Path) -> Option<Source> {
    let p = path.to_string_lossy();
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut source = None;
    if p.contains("/.claude/") || (p.ends_with(".jsonl") && p.contains("claude")) {
        source = Some(Source::Claude);
    }
    if p.contains("/.codex/") || name.starts_with("rollout-") {
        source = Some(Source::Codex);
    }
    source
}

fn resolve_target(home: &Path, target: &Target) -> Result<(Option<usize>, ForeignSession), String> {
    match target {
        Target::Index(n) => {
            let all = gather(home, None);
            if *n == 0 || *n > all.len() {
                return Err(format!("no foreign session {n} (list has {}; run /import list)", all.len()));
            }
            Ok((Some(*n), all.into_iter().nth(n - 1).expect("index checked")))
        }
        Target::File { source, path } => {
            let path = PathBuf::from(expand_tilde(&path.to_string_lossy()));
            if !path.is_file() {
                return Err(format!("session file not found: {}", path.display()));
            }
            let source = source
                .or_else(|| infer_source(&path))
                .ok_or_else(|| "cannot infer source from path; use /import --apply claude|codex <path>".to_string())?;
            let session = parse_file(source, &path)?;
            Ok((None, session))
        }
    }
}

// ---------------------------------------------------------------- rendering

fn clip(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn civil_utc(secs: i64) -> (i64, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32)
}

fn format_mtime(secs: f64) -> String {
    let (y, mo, d, h, mi) = civil_utc(secs as i64);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

fn workspace_label(cwd: Option<&str>) -> String {
    match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => c.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(c).to_string(),
        None => String::new(),
    }
}

/// Render the newest-first foreign session list.
pub fn list(home: &Path, source: Option<Source>, limit: usize) -> Result<String, String> {
    let all = gather(home, source);
    if all.is_empty() {
        let where_ = match source {
            Some(s) => s.label().to_string(),
            None => "Claude Code or Codex CLI".to_string(),
        };
        return Ok(format!("No {where_} sessions found on this machine."));
    }
    let shown = all.len().min(limit);
    let mut lines = vec![format!("Foreign sessions (newest first) — {shown} of {}", all.len())];
    for (i, s) in all.iter().take(shown).enumerate() {
        let ws = workspace_label(s.cwd.as_deref());
        let ws = if ws.is_empty() { String::new() } else { format!("  ({ws})") };
        lines.push(format!(
            "  {:>2}. {}  {}{ws}  [{} turns]  {}",
            i + 1,
            format_mtime(s.mtime),
            s.source.label(),
            s.turns.len(),
            s.display_title()
        ));
    }
    lines.push("preview: /import <n> · import: /import --apply <n>".to_string());
    Ok(lines.join("\n"))
}

fn find_existing(conn: &rusqlite::Connection, session: &ForeignSession) -> Option<String> {
    let tool = session.source.tool();
    let path = session.path.to_string_lossy().to_string();
    let mut stmt =
        conn.prepare("SELECT id, origin_json FROM sessions WHERE source = ?1 AND origin_json IS NOT NULL").ok()?;
    let rows: Vec<(String, String)> =
        stmt.query_map([tool], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.filter_map(Result::ok).collect();
    for (id, origin) in rows {
        let Ok(v) = serde_json::from_str::<JsonValue>(&origin) else { continue };
        let Some(imported) = v.get("imported_from") else { continue };
        if imported.get("tool").and_then(JsonValue::as_str) != Some(tool) {
            continue;
        }
        let foreign_id = session.foreign_id.as_deref().unwrap_or("");
        let stored_id = imported.get("foreign_session_id").and_then(JsonValue::as_str).unwrap_or("");
        if (!foreign_id.is_empty() && foreign_id == stored_id)
            || (foreign_id.is_empty() && imported.get("path").and_then(JsonValue::as_str) == Some(path.as_str()))
        {
            return Some(id);
        }
    }
    None
}

fn table_columns(conn: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut stmt = match conn.prepare(&format!("PRAGMA table_info({table})")) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    cols
}

fn import_title(session: &ForeignSession) -> String {
    let first = first_user_line(&session.turns).unwrap_or_else(|| {
        session.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "session".to_string())
    });
    format!("Imported from {}: {first}", session.source.label())
}

fn message_uid(session_id: &str, index: usize) -> String {
    let mut state = 0xcbf2_9ce4_8422_2325u64 ^ index as u64;
    for b in session_id.as_bytes() {
        state ^= *b as u64;
        state = state.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{state:016x}{:016x}", state.rotate_left(29) ^ index as u64)
}

fn write_import(home: &Path, profile: &str, session: &ForeignSession) -> Result<Outcome, String> {
    let db_path = sessions::state_db_path(home, profile);
    let mut conn = sessions::open_db(&db_path, false)?;
    let title_base = import_title(session);
    if let Some(existing) = find_existing(&conn, session) {
        return Ok(Outcome { id: existing, title: title_base, messages: 0, already: true });
    }
    let tx = conn.transaction().map_err(|e| format!("begin import: {e}"))?;
    let id = sessions::new_session_id();
    let title = match tx.query_row("SELECT 1 FROM sessions WHERE title = ?1", [&title_base], |_| Ok(())) {
        Ok(()) => format!("{title_base} ({})", &id[id.len().saturating_sub(12)..]),
        Err(_) => title_base,
    };
    let now = sessions::now_secs();
    let origin = json!({
        "imported_from": {
            "tool": session.source.tool(),
            "path": session.path.to_string_lossy(),
            "foreign_session_id": session.foreign_id,
        }
    })
    .to_string();
    let cwd = session.cwd.as_deref().filter(|c| Path::new(c).is_dir()).map(str::to_string);

    let scols = table_columns(&tx, "sessions");
    let mut names: Vec<&str> = vec![
        "id",
        "source",
        "started_at",
        "last_activity_at",
        "title",
        "title_source",
        "message_count",
        "tool_call_count",
    ];
    let optional: &[(&str, Value)] = &[
        ("cwd", cwd.map(Value::Text).unwrap_or(Value::Null)),
        ("origin_json", Value::Text(origin)),
        ("profile_name", Value::Text(profile.to_string())),
        ("hidden", Value::Integer(0)),
        ("archived", Value::Integer(0)),
        ("auto_archived", Value::Integer(0)),
        ("pinned", Value::Integer(0)),
        ("runtime_revision", Value::Integer(0)),
        ("runtime_generation", Value::Integer(0)),
        ("transcript_revision", Value::Integer(0)),
        ("rewind_count", Value::Integer(0)),
    ];
    let mut vals: Vec<Value> = vec![
        Value::Text(id.clone()),
        Value::Text(session.source.tool().to_string()),
        Value::Real(now),
        Value::Real(now),
        Value::Text(title.clone()),
        Value::Text("import".to_string()),
        Value::Integer(session.turns.len() as i64),
        Value::Integer(0),
    ];
    for (name, value) in optional {
        if scols.iter().any(|c| c == name) {
            names.push(name);
            vals.push(value.clone());
        }
    }
    let placeholders = vec!["?"; names.len()].join(",");
    let sql = format!("INSERT INTO sessions ({}) VALUES ({placeholders})", names.join(","));
    tx.execute(&sql, rusqlite::params_from_iter(vals.iter())).map_err(|e| format!("insert imported session: {e}"))?;

    let mcols = table_columns(&tx, "messages");
    let mut mnames: Vec<&str> = vec!["session_id", "role", "content", "timestamp"];
    for opt in ["active", "compacted", "display_order", "message_uid"] {
        if mcols.iter().any(|c| c == opt) {
            mnames.push(opt);
        }
    }
    let mph = vec!["?"; mnames.len()].join(",");
    let msql = format!("INSERT INTO messages ({}) VALUES ({mph})", mnames.join(","));
    for (i, turn) in session.turns.iter().enumerate() {
        let mut mvals: Vec<Value> = vec![
            Value::Text(id.clone()),
            Value::Text(turn.role.clone()),
            Value::Text(turn.content.clone()),
            Value::Real(now + i as f64 * 0.001),
        ];
        for opt in ["active", "compacted", "display_order", "message_uid"] {
            if !mnames.contains(&opt) {
                continue;
            }
            match opt {
                "active" => mvals.push(Value::Integer(1)),
                "compacted" => mvals.push(Value::Integer(0)),
                "display_order" => mvals.push(Value::Integer(i as i64)),
                "message_uid" => mvals.push(Value::Text(message_uid(&id, i))),
                _ => {}
            }
        }
        tx.execute(&msql, rusqlite::params_from_iter(mvals.iter()))
            .map_err(|e| format!("insert imported message: {e}"))?;
    }
    tx.commit().map_err(|e| format!("commit import: {e}"))?;
    Ok(Outcome { id, title, messages: session.turns.len(), already: false })
}

/// Dry-run preview of one foreign session.
pub fn preview(home: &Path, profile: &str, target: &Target) -> Result<String, String> {
    let (index, session) = resolve_target(home, target)?;
    let db_path = sessions::state_db_path(home, profile);
    let existing = sessions::open_db(&db_path, true).ok().and_then(|conn| find_existing(&conn, &session));
    let mut lines = Vec::new();
    let pos = match index {
        Some(n) => format!(" #{n}"),
        None => String::new(),
    };
    lines.push(format!("Foreign session{pos} · {}", session.source.label()));
    lines.push(format!("title: {}", session.display_title()));
    lines.push(format!("path: {}", session.path.display()));
    lines.push(format!("cwd: {}", session.cwd.as_deref().filter(|s| !s.is_empty()).unwrap_or("—")));
    lines.push(format!("turns: {}", session.turns.len()));
    match &existing {
        Some(id) => lines.push(format!("state: already imported as {id}")),
        None => lines.push("state: not imported".to_string()),
    }
    lines.push("messages:".to_string());
    let start = session.turns.len().saturating_sub(PREVIEW_MESSAGES);
    for turn in &session.turns[start..] {
        lines.push(format!("  {}: {}", turn.role, clip(&turn.content, PREVIEW_CLIP)));
    }
    if start > 0 {
        lines.push(format!("  … {start} earlier message(s)"));
    }
    let apply = match target {
        Target::Index(n) => format!("/import --apply {n}"),
        Target::File { source, path } => match source {
            Some(s) => format!("/import --apply {} {}", s.key(), path.display()),
            None => format!("/import --apply {}", path.display()),
        },
    };
    lines.push(format!("dry run — {apply} writes it into {}", db_path.display()));
    Ok(lines.join("\n"))
}

/// Import one foreign session into the profile's `state.db` (the only write path).
pub fn apply(home: &Path, profile: &str, target: &Target) -> Result<Outcome, String> {
    let (_, session) = resolve_target(home, target)?;
    write_import(home, profile, &session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::ENV_LOCK;
    use std::sync::Mutex;
    use std::time::SystemTime;

    static IMPORT_ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvGuard {
        fn set(vars: &[(&'static str, Option<String>)]) -> Self {
            let mut saved = Vec::new();
            for (name, value) in vars {
                saved.push((*name, std::env::var_os(name)));
                // SAFETY: the caller holds the env locks, so no test thread races here.
                unsafe {
                    match value {
                        Some(v) => std::env::set_var(name, v),
                        None => std::env::remove_var(name),
                    }
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (name, old) in self.saved.drain(..) {
                // SAFETY: the guard drops while the env locks are still held.
                unsafe {
                    match old {
                        Some(v) => std::env::set_var(name, v),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hermes-tui-import-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_db(home: &Path) {
        let db = sessions::state_db_path(home, "default");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, source TEXT NOT NULL, model TEXT, model_config TEXT,
                parent_session_id TEXT, started_at REAL NOT NULL, ended_at REAL, end_reason TEXT,
                title TEXT, title_source TEXT, last_activity_at REAL, message_count INTEGER DEFAULT 0,
                tool_call_count INTEGER DEFAULT 0, rewind_count INTEGER DEFAULT 0,
                archived INTEGER DEFAULT 0, auto_archived INTEGER DEFAULT 0, pinned INTEGER DEFAULT 0,
                hidden INTEGER DEFAULT 0, runtime_revision INTEGER DEFAULT 0,
                runtime_generation INTEGER DEFAULT 0, transcript_revision INTEGER DEFAULT 0,
                last_read_at REAL, profile_name TEXT, cwd TEXT, origin_json TEXT);
             CREATE TABLE messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
                content TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, timestamp REAL NOT NULL,
                active INTEGER NOT NULL DEFAULT 1, compacted INTEGER NOT NULL DEFAULT 0, display_order INTEGER,
                display_kind TEXT, display_metadata TEXT, message_uid TEXT);",
        )
        .unwrap();
    }

    fn write_claude(home: &Path, dir: &str, name: &str, body: &str) -> PathBuf {
        let path = home.join(".claude").join("projects").join(dir).join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }

    fn write_codex(home: &Path, rel: &str, body: &str) -> PathBuf {
        let path = home.join(".codex").join("sessions").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }

    const CLAUDE_LOG: &str = concat!(
        "{\"type\":\"summary\",\"summary\":\"Pricing review\"}\n",
        "{\"type\":\"user\",\"cwd\":\"/tmp/proj\",\"sessionId\":\"claude-1\",\"message\":{\"role\":\"user\",\"content\":\"<system-reminder>ctx</system-reminder>\"}}\n",
        "{\"type\":\"user\",\"cwd\":\"/tmp/proj\",\"sessionId\":\"claude-1\",\"message\":{\"role\":\"user\",\"content\":\"How should we price it?\"}}\n",
        "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"hmm\"},{\"type\":\"text\",\"text\":\"Start with value.\"},{\"type\":\"tool_use\",\"name\":\"read_file\"}]}}\n",
        "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":\"meta skip\"}}\n",
        "{\"type\":\"assistant\",\"isSidechain\":true,\"message\":{\"role\":\"assistant\",\"content\":\"sidechain skip\"}}\n",
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Thanks\"}}\n",
    );

    const CODEX_LOG: &str = concat!(
        "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/x\",\"id\":\"codex-1\"}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Fix the build\"}]}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done.\"}]}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"shell\"}}\n",
    );

    #[test]
    fn parses_claude_and_codex_logs() {
        let home = scratch("parse");
        let claude = write_claude(&home, "proj", "s1.jsonl", CLAUDE_LOG);
        let codex = write_codex(&home, "2026/rollout-1.jsonl", CODEX_LOG);
        let c = parse_file(Source::Claude, &claude).unwrap();
        assert_eq!(c.title.as_deref(), Some("Pricing review"));
        assert_eq!(c.cwd.as_deref(), Some("/tmp/proj"));
        assert_eq!(c.foreign_id.as_deref(), Some("claude-1"));
        assert_eq!(c.turns.len(), 3);
        assert_eq!(c.turns[0].content, "How should we price it?");
        assert_eq!(c.turns[1].content, "Start with value.\n\n[ran tool: read_file]");
        assert_eq!(c.turns[2].content, "Thanks");

        let x = parse_file(Source::Codex, &codex).unwrap();
        assert_eq!(x.cwd.as_deref(), Some("/work/x"));
        assert_eq!(x.foreign_id.as_deref(), Some("codex-1"));
        assert_eq!(x.turns.len(), 2);
        assert_eq!(x.turns[0].content, "Fix the build");
        assert_eq!(x.turns[1].content, "Done.\n\n[ran tool: shell]");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn leading_assistant_gets_user_stub_and_wrappers_skipped() {
        let merged = merge_turns(vec![("assistant".to_string(), "Hello".to_string())]);
        assert_eq!(merged[0].role, "user");
        assert!(merged[0].content.contains("assistant reply"));
        assert_eq!(merged[1].content, "Hello");
        assert!(is_wrapper_tag("<SYSTEM-REMINDER> x"));
        assert!(is_wrapper_tag("<permissions-instructions>"));
        assert!(!is_wrapper_tag("<system-reminderX>"));
        assert!(!is_wrapper_tag("normal text"));
    }

    #[test]
    fn parses_every_form() {
        assert_eq!(parse("").unwrap(), Action::List { source: None, limit: 20 });
        assert_eq!(parse("list codex 5").unwrap(), Action::List { source: Some(Source::Codex), limit: 5 });
        assert_eq!(parse("preview 2").unwrap(), Action::Preview { target: Target::Index(2) });
        assert_eq!(parse("2").unwrap(), Action::Preview { target: Target::Index(2) });
        assert_eq!(parse("--apply 3").unwrap(), Action::Import { target: Target::Index(3) });
        assert_eq!(
            parse("--apply claude /tmp/a.jsonl").unwrap(),
            Action::Import {
                target: Target::File { source: Some(Source::Claude), path: PathBuf::from("/tmp/a.jsonl") }
            }
        );
        assert!(parse("--apply 0").is_err());
        assert!(parse("list bogus").is_err());
        assert!(parse("preview").is_err());
    }

    #[test]
    fn lists_previews_and_imports_into_state_db() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let _lock2 = IMPORT_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("flow");
        let _env = EnvGuard::set(&[("CLAUDE_CONFIG_DIR", None), ("CODEX_HOME", None)]);
        let _hermes = sessions::HermesHomeGuard::set(&home);
        seed_db(&home);
        let claude = write_claude(&home, "proj", "s1.jsonl", CLAUDE_LOG);
        write_codex(&home, "2026/rollout-1.jsonl", CODEX_LOG);
        // Make the Claude log strictly newer so index 1 is deterministic.
        let now = SystemTime::now();
        let _ = fs::File::options().write(true).open(&claude).unwrap().set_modified(now);

        let listed = list(&home, None, 20).unwrap();
        assert!(listed.contains("Claude Code"), "{listed}");
        assert!(listed.contains("Pricing review"), "{listed}");
        assert!(listed.contains("Codex CLI"), "{listed}");
        let all = gather(&home, None);
        assert_eq!(all.len(), 2);

        let prev = preview(&home, "default", &Target::Index(1)).unwrap();
        assert!(prev.contains("not imported"), "{prev}");
        assert!(prev.contains("How should we price it?"), "{prev}");
        assert!(prev.contains("dry run"), "{prev}");

        let out = apply(&home, "default", &Target::Index(1)).unwrap();
        assert!(!out.already);
        assert_eq!(out.messages, 3);
        assert!(out.title.starts_with("Imported from "), "{}", out.title);
        let conn = rusqlite::Connection::open(sessions::state_db_path(&home, "default")).unwrap();
        let (count, source, origin): (i64, String, String) = conn
            .query_row("SELECT message_count, source, origin_json FROM sessions WHERE id = ?1", [&out.id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(source, "claude-code");
        assert!(origin.contains("imported_from"), "{origin}");
        let msgs: Vec<(String, String)> = conn
            .prepare("SELECT role, content FROM messages WHERE session_id = ?1 ORDER BY display_order")
            .unwrap()
            .query_map([&out.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(msgs[0], ("user".into(), "How should we price it?".into()));
        assert_eq!(msgs[1].0, "assistant");
        drop(conn);

        let again = apply(&home, "default", &Target::Index(1)).unwrap();
        assert!(again.already);
        assert_eq!(again.id, out.id);
        let after = preview(&home, "default", &Target::Index(1)).unwrap();
        assert!(after.contains("already imported"), "{after}");

        // A second session with the same title gets the id suffix.
        let dup_body = CLAUDE_LOG.replace("claude-1", "claude-2");
        let dup_path = write_claude(&home, "proj", "s2.jsonl", &dup_body);
        let dup = apply(&home, "default", &Target::File { source: None, path: dup_path }).unwrap();
        assert!(!dup.already);
        assert!(dup.title.ends_with(&format!("({})", &dup.id[dup.id.len() - 12..])), "{}", dup.title);
        let _ = fs::remove_dir_all(&home);
    }
}
