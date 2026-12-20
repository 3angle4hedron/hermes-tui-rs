//! `/sessions` — saved-session management for the TUI.
//!
//! `list`, `rename`, `delete` and `export` run the matching `lobotomy sessions`
//! verb as an argv child (never a shell), the same contract the CLI documents.
//! `search`, `branch` and `undo` have no CLI verb, so they read and write the
//! profile's `state.db` directly with `rusqlite`: search matches titles and
//! active message text, branch copies the parent row and its active messages
//! into a child session, and undo soft-deletes (`active = 0`) every active
//! message from the N-th-newest user turn onward — the same shape Lobotomy Labs's own
//! `/branch` and `/undo` write. `resume` is handled by the app (it only sets
//! `--resume` on the next turn).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value as JsonValue;

/// Time limit for one CLI-backed sessions command.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// Longest output shown, in lines.
const MAX_LINES: usize = 200;
/// Longest output read per stream, in bytes.
const MAX_BYTES: u64 = 256 * 1024;

/// One parsed `/sessions` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/sessions [list] [limit]`.
    List {
        /// Maximum rows to show (1..=500).
        limit: usize,
    },
    /// `/sessions search <query>`.
    Search {
        /// Text matched against titles and active messages.
        query: String,
    },
    /// `/sessions resume <id|latest>`.
    Resume {
        /// Session id, unique prefix, or `latest`.
        target: String,
    },
    /// `/sessions rename <id> <title...>`.
    Rename {
        /// Session id or unique prefix.
        id: String,
        /// New title.
        title: String,
    },
    /// `/sessions delete <id>`.
    Delete {
        /// Session id or unique prefix.
        id: String,
    },
    /// `/sessions branch [name]`.
    Branch {
        /// Optional branch title.
        name: Option<String>,
    },
    /// `/sessions undo [N]`.
    Undo {
        /// User turns to undo (default 1).
        turns: usize,
    },
    /// `/sessions export <id> [format] [output]`.
    Export {
        /// Session id or unique prefix.
        id: String,
        /// Output format (default jsonl).
        format: String,
        /// Output path; `-` for stdout.
        output: Option<String>,
    },
}

/// Usage line for every `/sessions` verb.
pub const USAGE: &str = "usage: /sessions [list [limit]|search <q>|resume <id|latest>|rename <id> <title>|delete <id>|branch [name]|undo [N]|export <id> [jsonl|md|qmd|html|trace] [output]]";

/// Parse the text after `/sessions`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(Action::List { limit: 20 });
    }
    let (verb, rest) = match arg.split_once(char::is_whitespace) {
        Some((v, r)) => (v, r.trim()),
        None => (arg, ""),
    };
    match verb {
        "list" => {
            if rest.is_empty() {
                return Ok(Action::List { limit: 20 });
            }
            let limit: usize = rest.parse().map_err(|_| format!("usage: /sessions list [1..=500]\n{USAGE}"))?;
            if !(1..=500).contains(&limit) {
                return Err(format!("usage: /sessions list [1..=500]\n{USAGE}"));
            }
            Ok(Action::List { limit })
        }
        "search" => {
            if rest.is_empty() {
                return Err(format!("usage: /sessions search <query>\n{USAGE}"));
            }
            Ok(Action::Search { query: rest.to_string() })
        }
        "resume" => {
            if rest.is_empty() {
                return Err(format!("usage: /sessions resume <id|latest>\n{USAGE}"));
            }
            Ok(Action::Resume { target: rest.to_string() })
        }
        "rename" => {
            let (id, title) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let title = title.trim();
            if id.is_empty() || title.is_empty() {
                return Err(format!("usage: /sessions rename <id> <title>\n{USAGE}"));
            }
            if title.contains('\n') || title.contains('\r') {
                return Err("title cannot contain newlines".to_string());
            }
            Ok(Action::Rename { id: id.to_string(), title: title.to_string() })
        }
        "delete" => {
            if rest.is_empty() || rest.contains(char::is_whitespace) {
                return Err(format!("usage: /sessions delete <id>\n{USAGE}"));
            }
            Ok(Action::Delete { id: rest.to_string() })
        }
        "branch" => Ok(Action::Branch { name: if rest.is_empty() { None } else { Some(rest.to_string()) } }),
        "undo" => {
            if rest.is_empty() {
                return Ok(Action::Undo { turns: 1 });
            }
            let turns: usize = rest.parse().map_err(|_| format!("usage: /sessions undo [N]\n{USAGE}"))?;
            if turns == 0 {
                return Err(format!("usage: /sessions undo [N] (N >= 1)\n{USAGE}"));
            }
            Ok(Action::Undo { turns })
        }
        "export" => {
            let mut parts = rest.split_whitespace();
            let Some(id) = parts.next() else {
                return Err(format!("usage: /sessions export <id> [format] [output]\n{USAGE}"));
            };
            let format = parts.next().unwrap_or("jsonl").to_string();
            if !matches!(format.as_str(), "jsonl" | "md" | "qmd" | "html" | "trace") {
                return Err(format!("usage: /sessions export <id> [jsonl|md|qmd|html|trace] [output]\n{USAGE}"));
            }
            let output = parts.next().map(str::to_string);
            if format == "html" && output.is_none() {
                return Err("html export needs an output path: /sessions export <id> html <file>".to_string());
            }
            Ok(Action::Export { id: id.to_string(), format, output })
        }
        _ => Err(format!("unknown /sessions verb {verb}\n{USAGE}")),
    }
}

/// `lobotomy` argv for the CLI-backed verbs; `None` for the native ones.
pub fn cli_argv(profile: &str, action: &Action) -> Result<Option<Vec<String>>, String> {
    let mut argv = vec!["-p".to_string(), profile.to_string(), "sessions".to_string()];
    match action {
        Action::List { limit } => {
            argv.push("list".to_string());
            argv.push("--limit".to_string());
            argv.push(limit.to_string());
        }
        Action::Rename { id, title } => {
            argv.push("rename".to_string());
            argv.push(id.clone());
            argv.push(title.clone());
        }
        Action::Delete { id } => {
            argv.push("delete".to_string());
            argv.push("--yes".to_string());
            argv.push(id.clone());
        }
        Action::Export { id, format, output } => {
            argv.push("export".to_string());
            argv.push("--session-id".to_string());
            argv.push(id.clone());
            argv.push("--format".to_string());
            argv.push(format.clone());
            match output {
                Some(path) => argv.push(path.clone()),
                None if format == "jsonl" || format == "trace" => argv.push("-".to_string()),
                None => {}
            }
        }
        Action::Search { .. } | Action::Resume { .. } | Action::Branch { .. } | Action::Undo { .. } => return Ok(None),
    }
    Ok(Some(argv))
}

/// Drop ANSI escape sequences and control characters except newline and tab.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                let _ = chars.find(|c| ('@'..='~').contains(c));
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = (&mut pipe).take(MAX_BYTES).read_to_end(&mut buf);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// Run `binary` with `args` and return its output as plain text; `Err` on a
/// spawn failure, a non-zero exit or a timeout.
pub fn run_cli(binary: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe and touches no parent state. A
        // new session has no controlling terminal and is its own process group.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = command.spawn().map_err(|e| format!("could not start lobotomy: {e}"))?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                #[cfg(unix)]
                // SAFETY: signals only the process group created for this child above.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("lobotomy timed out after {timeout:?}"));
            }
            Err(e) => return Err(format!("waiting for lobotomy: {e}")),
        }
    };
    let text =
        plain(&format!("{}\n{}", out.join().unwrap_or_default().trim_end(), err.join().unwrap_or_default().trim_end()));
    let lines: Vec<&str> = text.trim_matches('\n').lines().collect();
    let mut shown = lines[..lines.len().min(MAX_LINES)].join("\n");
    if lines.len() > MAX_LINES {
        shown.push_str(&format!("\n… {} more lines", lines.len() - MAX_LINES));
    }
    if status.success() {
        Ok(if shown.is_empty() { "done (no output)".to_string() } else { shown })
    } else {
        let code = status.code().map_or_else(|| "signal".to_string(), |c| c.to_string());
        Err(format!("lobotomy exited ({code})\n{shown}"))
    }
}

// ---------------------------------------------------------------- state.db

/// The profile's `state.db` path: `<root>/state.db` for `default`,
/// `<root>/profiles/<profile>/state.db` for a named profile. `<root>` is
/// `$LOBOTOMY_HOME` when set, else `~/.lobotomy`.
pub fn state_db_path(home: &Path, profile: &str) -> PathBuf {
    let root = match std::env::var_os("LOBOTOMY_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home.join(".lobotomy"),
    };
    if profile == "default" { root.join("state.db") } else { root.join("profiles").join(profile).join("state.db") }
}

pub(crate) fn open_db(path: &Path, read_only: bool) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("no session store at {}", path.display()));
    }
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(path, flags).map_err(|e| format!("open {}: {e}", path.display()))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    Ok(conn)
}

/// Resolve an exact id, a unique prefix, or `latest` to one session id.
fn resolve_id(conn: &Connection, wanted: &str) -> Result<String, String> {
    if wanted == "latest" {
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM sessions WHERE hidden = 0 ORDER BY COALESCE(last_activity_at, started_at) DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok();
        return id.ok_or_else(|| "no sessions found".to_string());
    }
    let exact: Option<String> = conn.query_row("SELECT id FROM sessions WHERE id = ?1", [wanted], |r| r.get(0)).ok();
    if let Some(id) = exact {
        return Ok(id);
    }
    let mut stmt = conn
        .prepare("SELECT id FROM sessions WHERE id LIKE ?1 ESCAPE '\\' ORDER BY started_at DESC LIMIT 2")
        .map_err(|e| e.to_string())?;
    let like = format!("{}%", escape_like(wanted));
    let rows: Vec<String> = stmt.query_map([like], |r| r.get(0)).map_err(|e| e.to_string())?.flatten().collect();
    match rows.len() {
        0 => Err(format!("no session matches {wanted}")),
        1 => Ok(rows.into_iter().next().unwrap_or_default()),
        _ => Err(format!("session id prefix {wanted} is ambiguous")),
    }
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Decode a stored message body: JSON string when it is one, else the raw text.
fn content_text(raw: &str) -> String {
    match serde_json::from_str::<JsonValue>(raw) {
        Ok(JsonValue::String(s)) => s,
        _ => raw.to_string(),
    }
}

fn clip(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        let mut out: String = line.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn tool_calls_len(raw: Option<&str>) -> u64 {
    raw.and_then(|s| serde_json::from_str::<JsonValue>(s).ok())
        .and_then(|v| v.as_array().map(|a| a.len() as u64))
        .unwrap_or(0)
}

/// Search session titles and active message bodies; newest matches first.
pub fn search(home: &Path, profile: &str, query: &str) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("usage: /sessions search <query>".to_string());
    }
    let path = state_db_path(home, profile);
    let conn = open_db(&path, true)?;
    let like = format!("%{}%", escape_like(query));
    let mut stmt = conn
        .prepare(
            "SELECT s.id, COALESCE(s.title, ''), COALESCE(s.last_activity_at, s.started_at), \
             COALESCE((SELECT m.content FROM messages m WHERE m.session_id = s.id AND m.active = 1 AND m.role = 'user' \
                       ORDER BY m.id LIMIT 1), '') \
             FROM sessions s WHERE s.hidden = 0 \
             AND (COALESCE(s.title, '') LIKE ?1 ESCAPE '\\' \
                  OR EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id AND m.active = 1 \
                             AND COALESCE(m.content, '') LIKE ?1 ESCAPE '\\')) \
             ORDER BY COALESCE(s.last_activity_at, s.started_at) DESC LIMIT 20",
        )
        .map_err(|e| format!("search sessions: {e}"))?;
    let rows: Vec<(String, String, f64, String)> = stmt
        .query_map([&like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| format!("search sessions: {e}"))?
        .filter_map(Result::ok)
        .collect();
    if rows.is_empty() {
        return Ok(format!("no sessions match \"{query}\""));
    }
    let mut lines = vec![format!("sessions matching \"{query}\" — {}", rows.len())];
    for (id, title, _, body) in rows {
        let label = if title.is_empty() { clip(&content_text(&body), 60) } else { clip(&title, 60) };
        lines.push(format!("  {id}  {label}"));
    }
    Ok(lines.join("\n"))
}

/// Result of a branch operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchOutcome {
    /// New child session id.
    pub id: String,
    /// Child title.
    pub title: String,
    /// Active messages copied from the parent.
    pub messages: usize,
}

fn set_value(vals: &mut [Value], cols: &[String], name: &str, value: Value) {
    if let Some(i) = cols.iter().position(|c| c == name) {
        vals[i] = value;
    }
}

fn get_text(vals: &[Value], cols: &[String], name: &str) -> Option<String> {
    let i = cols.iter().position(|c| c == name)?;
    match &vals[i] {
        Value::Text(s) => Some(s.clone()),
        _ => None,
    }
}

/// Next title in a lineage: `base` when unused, else `base #2`, `base #3`, …
fn next_title(conn: &Connection, base_title: &str) -> Result<String, String> {
    let base = match base_title.rsplit_once(" #") {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head.to_string(),
        _ => base_title.to_string(),
    };
    let mut stmt = conn
        .prepare("SELECT title FROM sessions WHERE title = ?1 OR title LIKE ?2 ESCAPE '\\'")
        .map_err(|e| e.to_string())?;
    let like = format!("{} #%", escape_like(&base));
    let rows: Vec<String> =
        stmt.query_map([&base, &like], |r| r.get(0)).map_err(|e| e.to_string())?.flatten().collect();
    if rows.is_empty() {
        return Ok(base);
    }
    let mut max = 1u64;
    for title in rows {
        if let Some((_, tail)) = title.rsplit_once(" #")
            && let Ok(n) = tail.parse::<u64>()
        {
            max = max.max(n);
        }
    }
    Ok(format!("{base} #{}", max + 1))
}

pub(crate) fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub(crate) fn new_session_id() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (y, mo, d, h, mi, s) = civil_utc(secs);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) as u64;
    let mut state = nanos ^ ((std::process::id() as u64) << 32) ^ 0x9e37_79b9_7f4a_7c15;
    let mut hex = String::with_capacity(16);
    for _ in 0..16 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let nib = (state >> 32) & 0xf;
        hex.push(char::from_digit(nib as u32, 16).unwrap_or('0'));
    }
    format!("{y:04}{mo:02}{d:02}_{h:02}{mi:02}{s:02}_{hex}")
}

/// Civil UTC date from Unix seconds (Howard Hinnant's algorithm).
fn civil_utc(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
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
    let (h, mi, s) = ((rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32);
    (year, m, d, h, mi, s)
}

/// Branch `parent` into a new child session copying its active transcript.
pub fn branch(home: &Path, profile: &str, parent: &str, name: Option<&str>) -> Result<BranchOutcome, String> {
    let path = state_db_path(home, profile);
    let mut conn = open_db(&path, false)?;
    let parent_id = resolve_id(&conn, parent)?;
    let tx = conn.transaction().map_err(|e| format!("begin branch: {e}"))?;
    let (cols, mut vals) = {
        let mut stmt = tx.prepare("SELECT * FROM sessions WHERE id = ?1").map_err(|e| e.to_string())?;
        let cols: Vec<String> = stmt.column_names().iter().map(|s| (*s).to_string()).collect();
        let mut rows = stmt.query([&parent_id]).map_err(|e| e.to_string())?;
        let row = rows.next().map_err(|e| e.to_string())?.ok_or_else(|| format!("no session {parent_id}"))?;
        let mut vals: Vec<Value> = Vec::with_capacity(cols.len());
        for i in 0..cols.len() {
            vals.push(row.get::<_, Value>(i).map_err(|e| e.to_string())?);
        }
        (cols, vals)
    };
    let title = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => {
            let taken: bool = tx.query_row("SELECT 1 FROM sessions WHERE title = ?1", [n], |_| Ok(())).is_ok();
            if taken {
                return Err(format!("title '{n}' is already in use"));
            }
            n.to_string()
        }
        None => {
            let base =
                get_text(&vals, &cols, "title").filter(|t| !t.is_empty()).unwrap_or_else(|| "branch".to_string());
            next_title(&tx, &base)?
        }
    };
    let new_id = new_session_id();
    let now = now_secs();
    let model_config = match get_text(&vals, &cols, "model_config")
        .and_then(|s| serde_json::from_str::<JsonValue>(&s).ok())
    {
        Some(JsonValue::Object(mut obj)) => {
            obj.insert("_branched_from".to_string(), JsonValue::String(parent_id.clone()));
            Value::Text(JsonValue::Object(obj).to_string())
        }
        _ => Value::Text(format!("{{\"_branched_from\":{}}}", serde_json::to_string(&parent_id).unwrap_or_default())),
    };
    set_value(&mut vals, &cols, "id", Value::Text(new_id.clone()));
    set_value(&mut vals, &cols, "parent_session_id", Value::Text(parent_id.clone()));
    set_value(&mut vals, &cols, "title", Value::Text(title.clone()));
    set_value(&mut vals, &cols, "title_source", Value::Text("user".to_string()));
    set_value(&mut vals, &cols, "started_at", Value::Real(now));
    set_value(&mut vals, &cols, "ended_at", Value::Null);
    set_value(&mut vals, &cols, "end_reason", Value::Null);
    set_value(&mut vals, &cols, "last_activity_at", Value::Real(now));
    set_value(&mut vals, &cols, "runtime_revision", Value::Integer(0));
    set_value(&mut vals, &cols, "runtime_generation", Value::Integer(0));
    set_value(&mut vals, &cols, "rewind_count", Value::Integer(0));
    set_value(&mut vals, &cols, "archived", Value::Integer(0));
    set_value(&mut vals, &cols, "auto_archived", Value::Integer(0));
    set_value(&mut vals, &cols, "pinned", Value::Integer(0));
    set_value(&mut vals, &cols, "hidden", Value::Integer(0));
    set_value(&mut vals, &cols, "transcript_revision", Value::Integer(0));
    set_value(&mut vals, &cols, "last_read_at", Value::Null);
    set_value(&mut vals, &cols, "model_config", model_config);
    let placeholders = vec!["?"; cols.len()].join(",");
    let sql = format!("INSERT INTO sessions ({}) VALUES ({placeholders})", cols.join(","));
    tx.execute(&sql, rusqlite::params_from_iter(vals.iter())).map_err(|e| format!("insert branch session: {e}"))?;

    let copy: Vec<String> = {
        let mut mstmt = tx.prepare("PRAGMA table_info(messages)").map_err(|e| e.to_string())?;
        let mcols: Vec<String> =
            mstmt.query_map([], |r| r.get::<_, String>(1)).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
        let skip = ["id", "session_id", "active", "compacted", "display_order"];
        mcols.into_iter().filter(|c| !skip.contains(&c.as_str())).collect()
    };
    let copy_list = copy.join(", ");
    let copy_sql = format!(
        "INSERT INTO messages (session_id, {copy_list}, active, compacted) \
         SELECT ?1, {copy_list}, 1, 0 FROM messages WHERE session_id = ?2 AND active = 1 ORDER BY id"
    );
    let copied =
        tx.execute(&copy_sql, rusqlite::params![new_id, parent_id]).map_err(|e| format!("copy messages: {e}"))?;

    let tool_calls: u64 = {
        let mut tstmt = tx
            .prepare("SELECT tool_calls FROM messages WHERE session_id = ?1 AND active = 1")
            .map_err(|e| e.to_string())?;
        let rows: Vec<Option<String>> = tstmt
            .query_map([&new_id], |r| r.get::<_, Option<String>>(0))
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        rows.iter().map(|v| tool_calls_len(v.as_deref())).sum()
    };
    tx.execute(
        "UPDATE sessions SET message_count = ?1, tool_call_count = ?2 WHERE id = ?3",
        rusqlite::params![copied as i64, tool_calls as i64, new_id],
    )
    .map_err(|e| format!("update branch counts: {e}"))?;
    tx.execute(
        "UPDATE sessions SET ended_at = ?1, end_reason = 'branched' WHERE id = ?2 AND ended_at IS NULL",
        rusqlite::params![now, parent_id],
    )
    .map_err(|e| format!("end parent session: {e}"))?;
    tx.commit().map_err(|e| format!("commit branch: {e}"))?;
    Ok(BranchOutcome { id: new_id, title, messages: copied })
}

/// Result of an undo operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOutcome {
    /// Resolved session id.
    pub id: String,
    /// User turns removed.
    pub turns: usize,
    /// Active messages soft-deleted.
    pub messages: usize,
    /// First line of the removed user turn.
    pub preview: String,
}

/// Undo the last `turns` user turns of `session` (`active = 0` from that turn on).
pub fn undo(home: &Path, profile: &str, session: &str, turns: usize) -> Result<UndoOutcome, String> {
    let path = state_db_path(home, profile);
    let mut conn = open_db(&path, false)?;
    let id = resolve_id(&conn, session)?;
    let tx = conn.transaction().map_err(|e| format!("begin undo: {e}"))?;
    let user_rows: Vec<(i64, Option<String>)> = {
        let mut stmt = tx
            .prepare(
                "SELECT id, content FROM messages WHERE session_id = ?1 AND active = 1 AND role = 'user' \
                 AND (display_kind IS NULL OR display_kind = '' OR display_kind = 'steer') ORDER BY id DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows: Vec<(i64, Option<String>)> = stmt
            .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        rows
    };
    if user_rows.is_empty() {
        return Err(format!("no user turn to undo in session {id}"));
    }
    let turns = turns.min(user_rows.len());
    let (target_id, target_content) = user_rows[turns - 1].clone();
    let removed = tx
        .execute(
            "UPDATE messages SET active = 0 WHERE session_id = ?1 AND id >= ?2 AND active = 1",
            rusqlite::params![id, target_id],
        )
        .map_err(|e| format!("undo messages: {e}"))?;
    let active: Vec<Option<String>> = {
        let mut astmt = tx
            .prepare("SELECT tool_calls FROM messages WHERE session_id = ?1 AND active = 1")
            .map_err(|e| e.to_string())?;
        let rows: Vec<Option<String>> =
            astmt.query_map([&id], |r| r.get(0)).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
        rows
    };
    let count = active.len() as i64;
    let tool_calls: i64 = active.iter().map(|v| tool_calls_len(v.as_deref()) as i64).sum();
    tx.execute(
        "UPDATE sessions SET rewind_count = COALESCE(rewind_count, 0) + 1, message_count = ?1, tool_call_count = ?2 WHERE id = ?3",
        rusqlite::params![count, tool_calls, id],
    )
    .map_err(|e| format!("update undo counts: {e}"))?;
    tx.commit().map_err(|e| format!("commit undo: {e}"))?;
    let preview = clip(&content_text(target_content.as_deref().unwrap_or("")), 60);
    Ok(UndoOutcome { id, turns, messages: removed, preview })
}

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) struct LobotomyLabsHomeGuard {
    previous: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl LobotomyLabsHomeGuard {
    /// Point `LOBOTOMY_HOME` at `home/.lobotomy` for the guard's lifetime.
    pub(crate) fn set(home: &Path) -> Self {
        let previous = std::env::var_os("LOBOTOMY_HOME");
        // SAFETY: callers hold `ENV_LOCK` for the whole test, so no other test thread
        // reads or writes the environment concurrently.
        unsafe { std::env::set_var("LOBOTOMY_HOME", home.join(".lobotomy")) };
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for LobotomyLabsHomeGuard {
    fn drop(&mut self) {
        // SAFETY: the guard is dropped while the test still holds `ENV_LOCK`.
        unsafe {
            match &self.previous {
                Some(v) => std::env::set_var("LOBOTOMY_HOME", v),
                None => std::env::remove_var("LOBOTOMY_HOME"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(home: &Path) -> Connection {
        let path = state_db_path(home, "default");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, source TEXT, model TEXT, model_config TEXT, parent_session_id TEXT,
                started_at REAL NOT NULL, ended_at REAL, end_reason TEXT, title TEXT, title_source TEXT,
                last_activity_at REAL, message_count INTEGER DEFAULT 0, tool_call_count INTEGER DEFAULT 0,
                rewind_count INTEGER DEFAULT 0, archived INTEGER DEFAULT 0, auto_archived INTEGER DEFAULT 0,
                pinned INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0, runtime_revision INTEGER DEFAULT 0,
                runtime_generation INTEGER DEFAULT 0, transcript_revision INTEGER DEFAULT 0, last_read_at REAL,
                profile_name TEXT);
             CREATE TABLE messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
                content TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, timestamp REAL NOT NULL,
                active INTEGER NOT NULL DEFAULT 1, compacted INTEGER NOT NULL DEFAULT 0, display_order INTEGER,
                display_kind TEXT, display_metadata TEXT, message_uid TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, source, model, model_config, started_at, title, last_activity_at, message_count, profile_name) \
             VALUES ('s1', 'cli', 'm', '{\"x\":1}', 100.0, 'Parent chat', 100.0, 3, 'default')",
            [],
        )
        .unwrap();
        for (role, content) in [("user", "first question"), ("assistant", "first answer"), ("user", "second question")]
        {
            conn.execute(
                "INSERT INTO messages (session_id, role, content, timestamp) VALUES ('s1', ?1, ?2, 101.0)",
                rusqlite::params![role, content],
            )
            .unwrap();
        }
        conn
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-sessions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_every_verb() {
        assert_eq!(parse("").unwrap(), Action::List { limit: 20 });
        assert_eq!(parse("list 5").unwrap(), Action::List { limit: 5 });
        assert_eq!(parse("search pricing").unwrap(), Action::Search { query: "pricing".to_string() });
        assert_eq!(parse("resume latest").unwrap(), Action::Resume { target: "latest".to_string() });
        assert_eq!(
            parse("rename s1 New title here").unwrap(),
            Action::Rename { id: "s1".to_string(), title: "New title here".to_string() }
        );
        assert_eq!(parse("delete s1").unwrap(), Action::Delete { id: "s1".to_string() });
        assert_eq!(parse("branch").unwrap(), Action::Branch { name: None });
        assert_eq!(parse("branch try two").unwrap(), Action::Branch { name: Some("try two".to_string()) });
        assert_eq!(parse("undo").unwrap(), Action::Undo { turns: 1 });
        assert_eq!(parse("undo 3").unwrap(), Action::Undo { turns: 3 });
        assert_eq!(
            parse("export s1 jsonl -").unwrap(),
            Action::Export { id: "s1".to_string(), format: "jsonl".to_string(), output: Some("-".to_string()) }
        );
        assert!(parse("bogus").unwrap_err().contains("unknown /sessions verb"));
        assert!(parse("list 0").is_err());
        assert!(parse("undo 0").is_err());
        assert!(parse("rename s1").is_err());
        assert!(parse("export s1 html").is_err());
    }

    #[test]
    fn cli_argv_maps_supported_verbs() {
        assert_eq!(
            cli_argv("dev", &Action::List { limit: 5 }).unwrap().unwrap(),
            ["-p", "dev", "sessions", "list", "--limit", "5"]
        );
        assert_eq!(
            cli_argv("dev", &Action::Rename { id: "s1".into(), title: "New".into() }).unwrap().unwrap(),
            ["-p", "dev", "sessions", "rename", "s1", "New"]
        );
        assert_eq!(
            cli_argv("dev", &Action::Delete { id: "s1".into() }).unwrap().unwrap(),
            ["-p", "dev", "sessions", "delete", "--yes", "s1"]
        );
        assert_eq!(
            cli_argv("dev", &Action::Export { id: "s1".into(), format: "jsonl".into(), output: None })
                .unwrap()
                .unwrap(),
            ["-p", "dev", "sessions", "export", "--session-id", "s1", "--format", "jsonl", "-"]
        );
        assert!(cli_argv("dev", &Action::Undo { turns: 1 }).unwrap().is_none());
    }

    #[test]
    fn search_branch_and_undo_work_on_the_store() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("store");
        let _guard = LobotomyLabsHomeGuard::set(&home);
        let conn = db(&home);
        drop(conn);
        let found = search(&home, "default", "second").unwrap();
        assert!(found.contains("s1"), "{found}");
        assert!(found.contains("Parent chat"), "{found}");
        assert!(search(&home, "default", "nothing-here").unwrap().contains("no sessions match"));

        let out = branch(&home, "default", "s1", Some("Feature branch")).unwrap();
        assert_eq!(out.title, "Feature branch");
        assert_eq!(out.messages, 3);
        let conn = Connection::open(state_db_path(&home, "default")).unwrap();
        let (parent, cfg): (Option<String>, Option<String>) = conn
            .query_row("SELECT parent_session_id, model_config FROM sessions WHERE id = ?1", [&out.id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(parent.as_deref(), Some("s1"));
        assert!(cfg.unwrap().contains("_branched_from"));
        let (reason, copied): (Option<String>, i64) = conn
            .query_row(
                "SELECT (SELECT end_reason FROM sessions WHERE id='s1'), (SELECT COUNT(*) FROM messages WHERE session_id=?1 AND active=1)",
                [&out.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(reason.as_deref(), Some("branched"));
        assert_eq!(copied, 3);
        drop(conn);

        let undone = undo(&home, "default", &out.id, 1).unwrap();
        assert_eq!(undone.turns, 1);
        assert_eq!(undone.messages, 1);
        assert_eq!(undone.preview, "second question");
        let conn = Connection::open(state_db_path(&home, "default")).unwrap();
        let (active, rewinds): (i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM messages WHERE session_id=?1 AND active=1), \
                        (SELECT rewind_count FROM sessions WHERE id=?1)",
                [&out.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(active, 2);
        assert_eq!(rewinds, 1);
        let again = undo(&home, "default", &out.id, 1).unwrap();
        assert_eq!(again.preview, "first question");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn branch_default_title_increments_in_lineage() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("titles");
        let _guard = LobotomyLabsHomeGuard::set(&home);
        let conn = db(&home);
        drop(conn);
        let first = branch(&home, "default", "s1", None).unwrap();
        assert_eq!(first.title, "Parent chat #2");
        let second = branch(&home, "default", "s1", None).unwrap();
        assert_eq!(second.title, "Parent chat #3");
        assert!(branch(&home, "default", "s1", Some("Parent chat")).unwrap_err().contains("already in use"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
