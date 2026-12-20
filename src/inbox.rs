//! `/inbox` — cron delivery to the inbox.
//!
//! Native: reads the profile's `state.db` with `rusqlite` — the same store the
//! Lobotomy Labs scheduler files a finished run into (`cron/inbox.py` stamps a
//! `cron_inbox` marker on the run session's `model_config`, `gateway/
//! session_inbox.py` lists it). No child process, no Python gateway. `list` and
//! `show` are read-only; `read`, `unread` and `read-all` are dry-run unless
//! `--apply` is given, and `--apply` is the only write path (it moves the
//! session's `last_read_at` watermark, the same field every client shares).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::Value;

use crate::sessions;

/// Default rows listed.
pub const DEFAULT_LIMIT: usize = 20;
/// Largest window read; the server-side listing window is the same 200.
pub const LIST_MAX: usize = 200;
/// The official no-preview line (`en_inbox.ts`).
pub const NO_PREVIEW: &str = "Finished without a response.";

/// Usage line for every `/inbox` verb.
pub const USAGE: &str =
    "usage: /inbox [list [limit]|show <n|id>|read <n|id> [--apply]|unread <n|id> [--apply]|read-all [--apply]]";

/// One parsed `/inbox` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/inbox` or `/inbox list [limit]`.
    List {
        /// Maximum rows to show (1..=200).
        limit: usize,
    },
    /// `/inbox show <n|id>`.
    Show {
        /// 1-based list index, session id or unique prefix.
        target: String,
    },
    /// `/inbox read <n|id>` or `/inbox unread <n|id>`.
    Mark {
        /// 1-based list index, session id or unique prefix.
        target: String,
        /// True marks read, false marks unread.
        read: bool,
        /// Write the watermark (without it: dry run).
        apply: bool,
    },
    /// `/inbox read-all`.
    ReadAll {
        /// Write the watermarks (without it: dry run).
        apply: bool,
    },
}

/// One inbox item: a finished (or still running) cron run filed with `deliver=inbox`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The run's session id.
    pub session_id: String,
    /// Cron job id from the marker.
    pub job_id: String,
    /// Cron job name from the marker (or the job id).
    pub job_name: String,
    /// Unix seconds the run was delivered.
    pub delivered_at: f64,
    /// Bounded preview of the final response.
    pub preview: String,
    /// Unread watermark says the result has not been seen.
    pub unread: bool,
    /// Run session has not ended yet.
    pub running: bool,
}

/// Parse the text after `/inbox`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(Action::List { limit: DEFAULT_LIMIT });
    }
    let (verb, rest) = match arg.split_once(char::is_whitespace) {
        Some((v, r)) => (v, r.trim()),
        None => (arg, ""),
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    match verb {
        "list" | "ls" => {
            if tokens.len() > 1 {
                return Err(format!("usage: /inbox list [1..={LIST_MAX}]\n{USAGE}"));
            }
            let limit = match tokens.first() {
                Some(tok) => tok
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=LIST_MAX).contains(n))
                    .ok_or_else(|| format!("bad /inbox list limit {tok} (1..={LIST_MAX})\n{USAGE}"))?,
                None => DEFAULT_LIMIT,
            };
            Ok(Action::List { limit })
        }
        "show" | "get" => {
            if tokens.len() != 1 {
                return Err(format!("usage: /inbox show <n|id>\n{USAGE}"));
            }
            Ok(Action::Show { target: tokens[0].to_string() })
        }
        "read" | "unread" => {
            let read = verb == "read";
            let (apply, positional): (Vec<&str>, Vec<&str>) = tokens.iter().partition(|t| **t == "--apply");
            if positional.len() != 1 || apply.len() > 1 {
                return Err(format!("usage: /inbox {verb} <n|id> [--apply]\n{USAGE}"));
            }
            Ok(Action::Mark { target: positional[0].to_string(), read, apply: !apply.is_empty() })
        }
        "read-all" | "mark-all-read" => {
            let apply: Vec<&str> = tokens.iter().copied().filter(|t| *t == "--apply").collect();
            if tokens.len() != apply.len() || apply.len() > 1 {
                return Err(format!("usage: /inbox read-all [--apply]\n{USAGE}"));
            }
            Ok(Action::ReadAll { apply: !apply.is_empty() })
        }
        other => Err(format!("unknown /inbox verb {other}\n{USAGE}")),
    }
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// "now", "5m", "3h", "2d" like the desktop relative time; empty for a missing stamp.
fn rel_time(now: f64, then: f64) -> String {
    if then <= 0.0 {
        return String::new();
    }
    let s = (now - then).max(0.0) as u64;
    match s {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// The stored `cron_inbox` marker of one `model_config` JSON document, if present.
fn marker(cfg: &Value) -> Option<&Value> {
    let v = cfg.get("cron_inbox")?;
    if v.is_object() { Some(v) } else { None }
}

/// Unread watermark rule (`session_unread` in Lobotomy Labs): NULL = read; unread when
/// activity postdates `last_read_at`. A continued item (now a chat) is unread
/// only when an explicit mark-unread wrote the 0 watermark.
fn is_unread(last_read_at: Option<f64>, last_active: f64, continued: bool) -> bool {
    match last_read_at {
        None => false,
        Some(v) if continued => v == 0.0,
        Some(v) => last_active > v,
    }
}

fn item_from_row(
    session_id: String,
    model_config: Option<String>,
    last_read_at: Option<f64>,
    ended_at: Option<f64>,
    last_activity_at: Option<f64>,
    started_at: f64,
) -> Option<Item> {
    let cfg: Value = model_config.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Value::Null);
    let marker = marker(&cfg)?;
    let continued = cfg.get("cron_inbox_continued").and_then(Value::as_bool).unwrap_or(false);
    let job_id = marker.get("job_id").and_then(Value::as_str).unwrap_or("").to_string();
    let job_name = marker
        .get("job_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Some(job_id.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("Scheduled run")
        .to_string();
    let last_active = last_activity_at.unwrap_or(started_at);
    Some(Item {
        session_id,
        job_id,
        job_name,
        delivered_at: marker.get("delivered_at").and_then(Value::as_f64).unwrap_or(0.0),
        preview: marker.get("preview").and_then(Value::as_str).unwrap_or("").trim().to_string(),
        unread: is_unread(last_read_at, last_active, continued),
        running: ended_at.is_none() && !continued,
    })
}

/// The newest live marked rows (newest `started_at` first, bounded to 200),
/// sorted by delivery time newest first and cut to `limit`.
fn load_items(conn: &Connection, limit: usize) -> Result<Vec<Item>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, model_config, last_read_at, ended_at, last_activity_at, started_at \
             FROM sessions \
             WHERE json_extract(CASE WHEN json_valid(model_config) THEN model_config ELSE json_object() END, '$.cron_inbox') IS NOT NULL \
               AND COALESCE(end_reason, '') != 'compression' \
             ORDER BY started_at DESC LIMIT ?1",
        )
        .map_err(|e| format!("read inbox: {e}"))?;
    let rows: Vec<Item> = stmt
        .query_map([LIST_MAX as i64], |r| {
            let id: String = r.get(0)?;
            let cfg: Option<String> = r.get(1)?;
            let last_read: Option<f64> = r.get(2)?;
            let ended: Option<f64> = r.get(3)?;
            let last_active: Option<f64> = r.get(4)?;
            let started: f64 = r.get(5)?;
            Ok(item_from_row(id, cfg, last_read, ended, last_active, started))
        })
        .map_err(|e| format!("read inbox: {e}"))?
        .filter_map(Result::ok)
        .flatten()
        .collect();
    let mut items = rows;
    items.sort_by(|a, b| b.delivered_at.partial_cmp(&a.delivered_at).unwrap_or(std::cmp::Ordering::Equal));
    items.truncate(limit);
    Ok(items)
}

fn open_read(home: &Path, profile: &str) -> Result<Option<Connection>, String> {
    let path = sessions::state_db_path(home, profile);
    if !path.is_file() {
        return Ok(None);
    }
    sessions::open_db(&path, true).map(Some)
}

/// Resolve a 1-based list index, an exact session id or a unique prefix.
fn resolve(items: &[Item], target: &str) -> Result<Item, String> {
    if let Ok(n) = target.parse::<usize>() {
        if (1..=items.len()).contains(&n) {
            return Ok(items[n - 1].clone());
        }
        return Err(format!("no inbox item {n} (1..={})\n{USAGE}", items.len()));
    }
    if let Some(it) = items.iter().find(|i| i.session_id == target) {
        return Ok(it.clone());
    }
    let matches: Vec<&Item> = items.iter().filter(|i| i.session_id.starts_with(target)).collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(format!("no inbox item '{target}' · /inbox lists items")),
        _ => Err(format!("inbox id prefix '{target}' is ambiguous — matches {}", matches.len())),
    }
}

/// Format the inbox listing.
pub fn format_list(items: &[Item], profile: &str, now: f64) -> String {
    if items.is_empty() {
        return format!(
            "Inbox — no results yet · cron jobs with --deliver inbox file their runs here · profile {profile}"
        );
    }
    let unread = items.iter().filter(|i| i.unread).count();
    let mut lines = vec![format!("Inbox — {} item(s) · {unread} unread · profile {profile}", items.len())];
    for (i, it) in items.iter().enumerate() {
        let dot = if it.unread { '●' } else { '○' };
        let age = rel_time(now, it.delivered_at);
        let mut line = format!("  {dot} {}  {}", i + 1, it.job_name);
        if it.running {
            line.push_str("  · Running");
        }
        if !age.is_empty() {
            line.push_str(&format!("  · {age}"));
        }
        let preview = if it.preview.is_empty() { NO_PREVIEW } else { it.preview.as_str() };
        line.push_str(&format!("  · {}", clip(preview, 100)));
        lines.push(line);
    }
    lines.push(
        "/inbox show <n|id> · read/unread <n|id> [--apply] · read-all [--apply] · open with /sessions resume <id>"
            .to_string(),
    );
    lines.join("\n")
}

/// Format one item's details.
pub fn format_show(it: &Item, now: f64) -> String {
    let mut lines = vec![format!("inbox item {} · {}", it.session_id, it.job_name)];
    let state = if it.unread { "unread" } else { "read" };
    let run = if it.running { "running" } else { "finished" };
    let age = rel_time(now, it.delivered_at);
    lines.push(format!("  delivered: {}  ·  {state}  ·  {run}", if age.is_empty() { "?".to_string() } else { age }));
    if !it.job_id.is_empty() {
        lines.push(format!("  job: {}", it.job_id));
    }
    let preview = if it.preview.is_empty() { NO_PREVIEW } else { it.preview.as_str() };
    lines.push(format!("  preview: {preview}"));
    lines.push(format!("  continue: /sessions resume {}", it.session_id));
    lines.join("\n")
}

fn clip(s: &str, max: usize) -> String {
    let line: String = s.lines().next().unwrap_or("").trim().to_string();
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        line
    }
}

/// Set (or clear) one session's `last_read_at` watermark.
fn set_read(conn: &Connection, session_id: &str, read: bool, now: f64) -> Result<(), String> {
    let value = if read { now } else { 0.0 };
    let changed = conn
        .execute("UPDATE sessions SET last_read_at = ?1 WHERE id = ?2", rusqlite::params![value, session_id])
        .map_err(|e| format!("mark inbox: {e}"))?;
    if changed == 0 {
        return Err(format!("no session {session_id}"));
    }
    Ok(())
}

/// Run one parsed `/inbox` action against the profile's session store.
pub fn run(home: &Path, profile: &str, action: &Action) -> Result<String, String> {
    let now = now_secs();
    match action {
        Action::List { limit } => {
            let Some(conn) = open_read(home, profile)? else {
                return Ok(format!(
                    "Inbox — no results yet (no session store at {}) · profile {profile}",
                    sessions::state_db_path(home, profile).display()
                ));
            };
            let items = load_items(&conn, *limit)?;
            Ok(format_list(&items, profile, now))
        }
        Action::Show { target } => {
            let Some(conn) = open_read(home, profile)? else {
                return Err(format!("no session store at {}", sessions::state_db_path(home, profile).display()));
            };
            let items = load_items(&conn, LIST_MAX)?;
            let it = resolve(&items, target)?;
            Ok(format_show(&it, now))
        }
        Action::Mark { target, read, apply } => {
            let path = sessions::state_db_path(home, profile);
            if !path.is_file() {
                return Err(format!("no session store at {}", path.display()));
            }
            let conn = sessions::open_db(&path, !apply)?;
            let items = load_items(&conn, LIST_MAX)?;
            let it = resolve(&items, target)?;
            let verb = if *read { "read" } else { "unread" };
            if !apply {
                return Ok(format!("dry run: would mark {} ({}) {verb} · add --apply", it.session_id, it.job_name));
            }
            set_read(&conn, &it.session_id, *read, now)?;
            Ok(format!("marked {} ({}) {verb}", it.session_id, it.job_name))
        }
        Action::ReadAll { apply } => {
            let path = sessions::state_db_path(home, profile);
            if !path.is_file() {
                return Err(format!("no session store at {}", path.display()));
            }
            let conn = sessions::open_db(&path, !apply)?;
            let items = load_items(&conn, LIST_MAX)?;
            let unread: Vec<&Item> = items.iter().filter(|i| i.unread).collect();
            if unread.is_empty() {
                return Ok("Inbox — nothing unread".to_string());
            }
            if !apply {
                return Ok(format!("dry run: would mark {} item(s) read · add --apply", unread.len()));
            }
            for it in &unread {
                set_read(&conn, &it.session_id, true, now)?;
            }
            Ok(format!("marked {} item(s) read", unread.len()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-inbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Hold `ENV_LOCK` and point `LOBOTOMY_HOME` at `home/.lobotomy` so concurrent
    /// tests that set `LOBOTOMY_HOME` cannot redirect the store.
    fn env(home: &Path) -> (std::sync::MutexGuard<'static, ()>, sessions::LobotomyLabsHomeGuard) {
        let lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let guard = sessions::LobotomyLabsHomeGuard::set(home);
        (lock, guard)
    }

    fn seed_db(home: &Path) -> PathBuf {
        let path = sessions::state_db_path(home, "default");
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
                profile_name TEXT);",
        )
        .unwrap();
        let cfg = r#"{"cron_inbox":{"job_id":"j1","job_name":"Daily Digest","delivered_at":1700000100.0,"preview":"  morning summary  "}}"#;
        conn.execute(
            "INSERT INTO sessions (id, source, model_config, started_at, ended_at, last_activity_at, last_read_at) \
             VALUES ('s1', 'cron', ?1, 1700000000.0, 1700000050.0, 1700000050.0, 1700000060.0)",
            [cfg],
        )
        .unwrap();
        let cfg2 = r#"{"cron_inbox":{"job_id":"j2","job_name":"","delivered_at":1700000200.0,"preview":""},"cron_inbox_continued":true}"#;
        conn.execute(
            "INSERT INTO sessions (id, source, model_config, started_at, ended_at, last_activity_at, last_read_at) \
             VALUES ('s2', 'cron', ?1, 1700000100.0, NULL, 1700000200.0, 0.0)",
            [cfg2],
        )
        .unwrap();
        // A compressed root carries the marker too and must not be listed.
        let cfg3 = r#"{"cron_inbox":{"job_id":"j1","job_name":"Daily Digest","delivered_at":1700000300.0,"preview":"old root"}}"#;
        conn.execute(
            "INSERT INTO sessions (id, source, model_config, started_at, ended_at, end_reason, last_activity_at, last_read_at) \
             VALUES ('s3', 'cron', ?1, 1700000300.0, 1700000350.0, 'compression', 1700000350.0, 0.0)",
            [cfg3],
        )
        .unwrap();
        // A plain chat with no marker is not an inbox item.
        conn.execute(
            "INSERT INTO sessions (id, source, model_config, started_at, last_activity_at) \
             VALUES ('s4', 'cli', '{\"x\":1}', 1700000400.0, 1700000400.0)",
            [],
        )
        .unwrap();
        path
    }

    #[test]
    fn parses_every_verb() {
        assert_eq!(parse("").unwrap(), Action::List { limit: DEFAULT_LIMIT });
        assert_eq!(parse("list").unwrap(), Action::List { limit: DEFAULT_LIMIT });
        assert_eq!(parse("list 5").unwrap(), Action::List { limit: 5 });
        assert_eq!(parse("show 1").unwrap(), Action::Show { target: "1".to_string() });
        assert_eq!(parse("read 2 --apply").unwrap(), Action::Mark { target: "2".to_string(), read: true, apply: true });
        assert_eq!(parse("unread s1").unwrap(), Action::Mark { target: "s1".to_string(), read: false, apply: false });
        assert_eq!(parse("read-all").unwrap(), Action::ReadAll { apply: false });
        assert_eq!(parse("read-all --apply").unwrap(), Action::ReadAll { apply: true });
        assert!(parse("bogus").unwrap_err().contains("unknown /inbox verb"));
        assert!(parse("list 0").is_err());
        assert!(parse("list 201").is_err());
        assert!(parse("read").is_err());
        assert!(parse("read 1 2").is_err());
        assert!(parse("show").is_err());
        assert!(parse("read-all --nope").is_err());
    }

    #[test]
    fn lists_newest_delivered_and_skips_compressed_roots() {
        let home = scratch("list");
        let _env = env(&home);
        seed_db(&home);
        let out = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(out.contains("Inbox — 2 item(s) · 1 unread"), "{out}");
        assert!(out.contains("Daily Digest"), "{out}");
        assert!(out.contains("j2"), "empty job_name falls back to the job id: {out}");
        assert!(!out.contains("old root"), "compressed root dropped: {out}");
        // s2 delivered later, so it is listed first.
        let pos_s2 = out.find("j2").unwrap();
        let pos_s1 = out.find("Daily Digest").unwrap();
        assert!(pos_s2 < pos_s1, "newest delivered first: {out}");
        assert!(out.contains("morning summary"), "{out}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn unread_watermark_rules() {
        assert!(!is_unread(None, 100.0, false), "NULL watermark = read");
        assert!(is_unread(Some(10.0), 100.0, false));
        assert!(!is_unread(Some(100.0), 100.0, false));
        assert!(is_unread(Some(0.0), 100.0, true), "continued item: explicit 0 is unread");
        assert!(!is_unread(Some(50.0), 100.0, true), "continued item ignores activity");
        assert!(!is_unread(None, 100.0, true));
    }

    #[test]
    fn read_unread_and_read_all_write_with_apply_only() {
        let home = scratch("read");
        let _env = env(&home);
        seed_db(&home);
        let dry = run(&home, "default", &Action::Mark { target: "1".into(), read: true, apply: false }).unwrap();
        assert!(dry.contains("dry run: would mark"), "{dry}");
        let listed = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(listed.contains("1 unread"), "dry run wrote nothing: {listed}");

        let applied = run(&home, "default", &Action::Mark { target: "1".into(), read: true, apply: true }).unwrap();
        assert!(applied.contains("marked") && applied.contains("read"), "{applied}");
        let listed = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(listed.contains("0 unread"), "{listed}");

        let unread = run(&home, "default", &Action::Mark { target: "s1".into(), read: false, apply: true }).unwrap();
        assert!(unread.contains("unread"), "{unread}");
        let listed = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(listed.contains("1 unread"), "{listed}");

        let dry_all = run(&home, "default", &Action::ReadAll { apply: false }).unwrap();
        assert!(dry_all.contains("dry run: would mark 1 item(s) read"), "{dry_all}");
        let all = run(&home, "default", &Action::ReadAll { apply: true }).unwrap();
        assert!(all.contains("marked 1 item(s) read"), "{all}");
        let listed = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(listed.contains("0 unread"), "{listed}");
        assert_eq!(run(&home, "default", &Action::ReadAll { apply: true }).unwrap(), "Inbox — nothing unread");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn show_and_target_resolution() {
        let home = scratch("show");
        let _env = env(&home);
        seed_db(&home);
        let out = run(&home, "default", &Action::Show { target: "1".into() }).unwrap();
        assert!(out.contains("inbox item s2"), "{out}");
        assert!(out.contains("preview: Finished without a response."), "{out}");
        assert!(out.contains("continue: /sessions resume s2"), "{out}");
        let by_id = run(&home, "default", &Action::Show { target: "s1".into() }).unwrap();
        assert!(by_id.contains("Daily Digest") && by_id.contains("read"), "{by_id}");
        let by_prefix = run(&home, "default", &Action::Show { target: "s".into() }).unwrap_err();
        assert!(by_prefix.contains("ambiguous"), "{by_prefix}");
        let missing = run(&home, "default", &Action::Show { target: "99".into() }).unwrap_err();
        assert!(missing.contains("no inbox item 99"), "{missing}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn empty_and_missing_store() {
        let home = scratch("empty");
        let _env = env(&home);
        let out = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(out.contains("Inbox — no results yet"), "{out}");
        assert!(out.contains("no session store at"), "{out}");
        seed_db(&home);
        let out = run(&home, "default", &Action::List { limit: DEFAULT_LIMIT }).unwrap();
        assert!(out.contains("Inbox — 2 item(s)"), "{out}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn relative_times() {
        assert_eq!(rel_time(100.0, 100.0), "now");
        assert_eq!(rel_time(400.0, 100.0), "5m");
        assert_eq!(rel_time(100.0 + 3.0 * 3600.0, 100.0), "3h");
        assert_eq!(rel_time(100.0 + 2.0 * 86400.0, 100.0), "2d");
        assert_eq!(rel_time(100.0, 0.0), "");
        assert_eq!(rel_time(50.0, 100.0), "now");
    }
}
