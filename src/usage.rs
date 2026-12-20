//! `/usage` — the TUI command center: overview, pause/resume, usage analytics,
//! insights.
//!
//! Pause/resume read and write the same ESTOP sentinel `lobotomy pause` /
//! `lobotomy resume` use (`$LOBOTOMY_HOME/ESTOP`, plus the fleet root
//! `~/.lobotomy/ESTOP` when they differ): the body is optional JSON
//! `{"reason", "engaged_at"}` and any existing file counts as engaged (fail
//! safe, like `agent/estop.py`). Usage analytics and insights read the
//! profile's `state.db` directly with `rusqlite` — no child process, no Python
//! gateway.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::Value;

use crate::app::{fmt_cost, fmt_int};
use crate::sessions;

/// Default analytics/insights window, in days.
pub const DEFAULT_DAYS: u32 = 30;
/// Largest accepted window, in days.
pub const MAX_DAYS: u32 = 3650;

/// Usage line for every `/usage` verb.
pub const USAGE: &str = "usage: /usage [overview|analytics [days]|insights [days]|pause [reason]|resume]";

/// One parsed `/usage` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/usage` or `/usage overview`: the command-center overview.
    Overview,
    /// `/usage analytics [days]`: token/cost/model/day totals.
    Analytics {
        /// Window in days.
        days: u32,
    },
    /// `/usage insights [days]`: derived highlights.
    Insights {
        /// Window in days.
        days: u32,
    },
    /// `/usage pause [reason]`: engage the global emergency stop.
    Pause {
        /// Optional reason stored in the sentinel.
        reason: Option<String>,
    },
    /// `/usage resume`: lift the emergency stop.
    Resume,
}

/// Parse the text after `/usage`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(Action::Overview);
    }
    let (verb, rest) = match arg.split_once(char::is_whitespace) {
        Some((v, r)) => (v, r.trim()),
        None => (arg, ""),
    };
    match verb {
        "overview" => {
            if rest.is_empty() {
                Ok(Action::Overview)
            } else {
                Err(format!("usage: /usage overview\n{USAGE}"))
            }
        }
        "analytics" => Ok(Action::Analytics { days: parse_days(rest, "analytics")? }),
        "insights" => Ok(Action::Insights { days: parse_days(rest, "insights")? }),
        "pause" => Ok(Action::Pause { reason: if rest.is_empty() { None } else { Some(rest.to_string()) } }),
        "resume" => {
            if rest.is_empty() {
                Ok(Action::Resume)
            } else {
                Err(format!("usage: /usage resume\n{USAGE}"))
            }
        }
        _ => Err(format!("unknown /usage verb {verb}\n{USAGE}")),
    }
}

fn parse_days(rest: &str, verb: &str) -> Result<u32, String> {
    if rest.is_empty() {
        return Ok(DEFAULT_DAYS);
    }
    let days: u32 = rest.parse().map_err(|_| format!("usage: /usage {verb} [days]\n{USAGE}"))?;
    if days == 0 || days > MAX_DAYS {
        return Err(format!("usage: /usage {verb} [1..={MAX_DAYS}]\n{USAGE}"));
    }
    Ok(days)
}

// ---------------------------------------------------------------- ESTOP sentinel

/// `$LOBOTOMY_HOME` when set, else `~/.lobotomy` — the same root `sessions` uses.
fn lobotomy_root(home: &Path) -> PathBuf {
    match std::env::var_os("LOBOTOMY_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home.join(".lobotomy"),
    }
}

/// The sentinel paths Lobotomy Labs honours: the process home first, then the fleet
/// root `~/.lobotomy` when it differs.
fn sentinel_paths(home: &Path) -> Vec<PathBuf> {
    let root = lobotomy_root(home);
    let fleet = home.join(".lobotomy");
    let mut paths = vec![root.join("ESTOP")];
    if fleet != root {
        paths.push(fleet.join("ESTOP"));
    }
    paths
}

/// Current pause state from the ESTOP sentinel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PauseState {
    /// A sentinel exists (a corrupt or empty file still counts as engaged).
    pub engaged: bool,
    /// Reason stored in the sentinel, when any.
    pub reason: Option<String>,
    /// ISO-8601 UTC instant stored in the sentinel, when any.
    pub engaged_at: Option<String>,
}

/// Read the pause state. Never creates or removes anything.
pub fn pause_state(home: &Path) -> PauseState {
    for path in sentinel_paths(home) {
        if path.exists() {
            let mut state = PauseState { engaged: true, reason: None, engaged_at: None };
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(v) = serde_json::from_str::<Value>(&text)
            {
                state.reason = v["reason"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                state.engaged_at = v["engaged_at"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
            }
            return state;
        }
    }
    PauseState::default()
}

/// Engage the emergency stop: write the primary sentinel atomically.
pub fn engage(home: &Path, reason: Option<&str>) -> Result<String, String> {
    let path = lobotomy_root(home).join("ESTOP");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let payload = serde_json::json!({ "engaged_at": iso_utc(now_secs()), "reason": reason });
    let body = format!("{}\n", serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?);
    let tmp = path.with_extension("ESTOP.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    let why = reason.filter(|r| !r.is_empty()).map(|r| format!(" · reason \"{r}\"")).unwrap_or_default();
    Ok(format!("pause engaged · new work is held until /usage resume{why}"))
}

/// Lift the emergency stop: remove every visible sentinel.
pub fn disengage(home: &Path) -> Result<String, String> {
    let mut lifted = 0usize;
    for path in sentinel_paths(home) {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
            lifted += 1;
        }
    }
    if lifted == 0 {
        Ok("pause was not engaged · dispatch is already running".to_string())
    } else {
        Ok("pause lifted · dispatch resumes on the next tick".to_string())
    }
}

// ---------------------------------------------------------------- analytics

/// One day/model bucket read from `state.db`.
#[derive(Debug, Clone, Default)]
struct Row {
    day: i64,
    model: String,
    sessions: u64,
    messages: u64,
    tool_calls: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    reasoning: u64,
    cost: f64,
    priced: u64,
}

/// Aggregated usage over a window.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Window in days.
    pub days: u32,
    /// Sessions in the window.
    pub sessions: u64,
    /// Messages summed over the sessions.
    pub messages: u64,
    /// Tool calls summed over the sessions.
    pub tool_calls: u64,
    /// Prompt tokens.
    pub input: u64,
    /// Completion tokens.
    pub output: u64,
    /// Reasoning tokens.
    pub reasoning: u64,
    /// Cache-read tokens.
    pub cache_read: u64,
    /// Cache-write tokens.
    pub cache_write: u64,
    /// Summed cost of priced sessions.
    pub cost: f64,
    /// Sessions with a cost figure.
    pub priced: u64,
    /// Per-day rows (day, sessions, tokens, cost), ascending.
    pub days_rows: Vec<(i64, u64, u64, f64)>,
    /// Per-model rows (model, sessions, tokens), largest first.
    pub models: Vec<(String, u64, u64)>,
    /// Costliest session (title, cost), when any priced session exists.
    pub costliest: Option<(String, f64)>,
}

impl Report {
    /// Total tokens (input + output).
    pub fn total_tokens(&self) -> u64 {
        self.input.saturating_add(self.output)
    }

    /// Days with at least one session.
    pub fn active_days(&self) -> u64 {
        self.days_rows.iter().filter(|(_, s, _, _)| *s > 0).count() as u64
    }
}

fn columns(conn: &Connection) -> Result<Vec<String>, String> {
    let mut stmt = conn.prepare("PRAGMA table_info(sessions)").map_err(|e| format!("read schema: {e}"))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| format!("read schema: {e}"))?
        .flatten()
        .collect::<Vec<_>>();
    Ok(rows)
}

fn col(cols: &[String], name: &str, default: &str) -> String {
    if cols.iter().any(|c| c == name) { name.to_string() } else { default.to_string() }
}

fn open_read_only(home: &Path, profile: &str) -> Result<Connection, String> {
    let path = sessions::state_db_path(home, profile);
    if !path.is_file() {
        return Err(format!("no session store at {} · send a message first", path.display()));
    }
    let conn = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    Ok(conn)
}

/// Read and aggregate the last `days` of `state.db` for `profile`.
pub fn report(home: &Path, profile: &str, days: u32) -> Result<Report, String> {
    let conn = open_read_only(home, profile)?;
    let cols = columns(&conn)?;
    if cols.is_empty() {
        return Err(format!("no sessions table in {}", sessions::state_db_path(home, profile).display()));
    }
    let ts = if cols.iter().any(|c| c == "last_activity_at") {
        format!("COALESCE({}, {})", col(&cols, "last_activity_at", "NULL"), col(&cols, "started_at", "0"))
    } else {
        col(&cols, "started_at", "0")
    };
    let hidden = if cols.iter().any(|c| c == "hidden") { " AND hidden = 0" } else { "" };
    let cost_expr =
        format!("COALESCE({}, {}, 0)", col(&cols, "actual_cost_usd", "NULL"), col(&cols, "estimated_cost_usd", "NULL"));
    let priced_expr = format!(
        "CASE WHEN COALESCE({}, {}) IS NOT NULL THEN 1 ELSE 0 END",
        col(&cols, "actual_cost_usd", "NULL"),
        col(&cols, "estimated_cost_usd", "NULL")
    );
    let sql = format!(
        "SELECT CAST({ts} / 86400 AS INTEGER) AS day, COALESCE({model}, '(unknown)'), COUNT(*), \
         SUM({msgs}), SUM({tools}), SUM({inp}), SUM({out}), SUM({cr}), SUM({cw}), SUM({rsn}), \
         SUM({cost}), SUM({priced}) \
         FROM sessions WHERE {ts} >= ?1{hidden} GROUP BY day, 2",
        model = col(&cols, "model", "NULL"),
        msgs = col(&cols, "message_count", "0"),
        tools = col(&cols, "tool_call_count", "0"),
        inp = col(&cols, "input_tokens", "0"),
        out = col(&cols, "output_tokens", "0"),
        cr = col(&cols, "cache_read_tokens", "0"),
        cw = col(&cols, "cache_write_tokens", "0"),
        rsn = col(&cols, "reasoning_tokens", "0"),
        cost = cost_expr,
        priced = priced_expr,
    );
    let since = now_secs() - (days as f64) * 86400.0;
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("query sessions: {e}"))?;
    let rows = stmt
        .query_map([since], |r| {
            Ok(Row {
                day: r.get(0)?,
                model: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| "(unknown)".to_string()),
                sessions: r.get::<_, Option<u64>>(2)?.unwrap_or(0),
                messages: r.get::<_, Option<u64>>(3)?.unwrap_or(0),
                tool_calls: r.get::<_, Option<u64>>(4)?.unwrap_or(0),
                input: r.get::<_, Option<u64>>(5)?.unwrap_or(0),
                output: r.get::<_, Option<u64>>(6)?.unwrap_or(0),
                cache_read: r.get::<_, Option<u64>>(7)?.unwrap_or(0),
                cache_write: r.get::<_, Option<u64>>(8)?.unwrap_or(0),
                reasoning: r.get::<_, Option<u64>>(9)?.unwrap_or(0),
                cost: r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                priced: r.get::<_, Option<u64>>(11)?.unwrap_or(0),
            })
        })
        .map_err(|e| format!("query sessions: {e}"))?
        .flatten()
        .collect::<Vec<_>>();

    let mut rep = Report { days, ..Report::default() };
    let mut day_map: std::collections::BTreeMap<i64, (u64, u64, f64)> = std::collections::BTreeMap::new();
    let mut model_map: std::collections::BTreeMap<String, (u64, u64)> = std::collections::BTreeMap::new();
    for row in rows {
        let tokens = row.input.saturating_add(row.output);
        rep.sessions += row.sessions;
        rep.messages += row.messages;
        rep.tool_calls += row.tool_calls;
        rep.input += row.input;
        rep.output += row.output;
        rep.reasoning += row.reasoning;
        rep.cache_read += row.cache_read;
        rep.cache_write += row.cache_write;
        rep.cost += row.cost;
        rep.priced += row.priced;
        let d = day_map.entry(row.day).or_insert((0, 0, 0.0));
        d.0 += row.sessions;
        d.1 += tokens;
        d.2 += row.cost;
        let m = model_map.entry(row.model).or_insert((0, 0));
        m.0 += row.sessions;
        m.1 += tokens;
    }
    rep.days_rows = day_map.into_iter().map(|(d, (s, t, c))| (d, s, t, c)).collect();
    let mut models: Vec<(String, u64, u64)> = model_map.into_iter().map(|(m, (s, t))| (m, s, t)).collect();
    models.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    rep.models = models;

    // Costliest priced session in the window, for the insights summary.
    let title_expr = if cols.iter().any(|c| c == "title") { "COALESCE(title, id)" } else { "id" };
    let costliest_sql = format!(
        "SELECT {title_expr}, {cost_expr} AS c FROM sessions \
         WHERE {ts} >= ?1 AND {cost_expr} > 0{hidden} ORDER BY c DESC LIMIT 1"
    );
    if let Ok(mut stmt) = conn.prepare(&costliest_sql)
        && let Ok(mut rows) = stmt.query_map([since], |r| {
            Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, f64>(1).unwrap_or(0.0)))
        })
        && let Some(Ok((title, cost))) = rows.next()
    {
        rep.costliest = Some((title, cost));
    }
    Ok(rep)
}

fn pct(part: u64, whole: u64) -> String {
    if whole == 0 { "0%".to_string() } else { format!("{:.0}%", part as f64 * 100.0 / whole as f64) }
}

/// Format the `/usage analytics [days]` block.
pub fn analytics(home: &Path, profile: &str, days: u32) -> Result<String, String> {
    let rep = report(home, profile, days)?;
    let mut lines = vec![format!("usage analytics · profile {profile} · last {} days", rep.days)];
    if rep.sessions == 0 {
        lines.push("  no sessions in this window".to_string());
        return Ok(lines.join("\n"));
    }
    lines.push(format!(
        "  sessions {} · messages {} · tool calls {}",
        fmt_int(rep.sessions),
        fmt_int(rep.messages),
        fmt_int(rep.tool_calls)
    ));
    lines.push(format!(
        "  tokens {} (in {} · out {} · reasoning {} · cache read {} · cache write {})",
        fmt_int(rep.total_tokens()),
        fmt_int(rep.input),
        fmt_int(rep.output),
        fmt_int(rep.reasoning),
        fmt_int(rep.cache_read),
        fmt_int(rep.cache_write)
    ));
    lines.push(format!(
        "  cost {} est · {} of {} session(s) priced",
        fmt_cost(rep.cost),
        fmt_int(rep.priced),
        fmt_int(rep.sessions)
    ));
    lines.push(format!(
        "  active days {} · avg {:.1} messages/session · avg {} tokens/session",
        rep.active_days(),
        rep.messages as f64 / rep.sessions as f64,
        fmt_int(rep.total_tokens() / rep.sessions.max(1))
    ));
    if !rep.models.is_empty() {
        lines.push("models".to_string());
        for (model, sessions, tokens) in rep.models.iter().take(8) {
            lines.push(format!(
                "  {:<28} {:>6} session(s) {:>12} tokens  {}",
                clip(model, 28),
                fmt_int(*sessions),
                fmt_int(*tokens),
                pct(*tokens, rep.total_tokens())
            ));
        }
    }
    lines.push("days (most recent)".to_string());
    for (day, sessions, tokens, cost) in rep.days_rows.iter().rev().take(14) {
        lines.push(format!(
            "  {}  {:>4} session(s) {:>12} tokens  {}",
            date_of_day(*day),
            fmt_int(*sessions),
            fmt_int(*tokens),
            fmt_cost(*cost)
        ));
    }
    Ok(lines.join("\n"))
}

/// Format the `/usage insights [days]` block.
pub fn insights(home: &Path, profile: &str, days: u32) -> Result<String, String> {
    let rep = report(home, profile, days)?;
    let mut lines = vec![format!("insights · profile {profile} · last {} days", rep.days)];
    if rep.sessions == 0 {
        lines.push("  no sessions in this window".to_string());
        return Ok(lines.join("\n"));
    }
    if let Some((day, sessions, tokens, _)) = rep.days_rows.iter().max_by_key(|(_, s, t, _)| (*t, *s)) {
        lines.push(format!(
            "  busiest day {} · {} session(s) · {} tokens",
            date_of_day(*day),
            fmt_int(*sessions),
            fmt_int(*tokens)
        ));
    }
    if let Some((model, sessions, tokens)) = rep.models.first() {
        lines.push(format!(
            "  top model {} · {} of tokens · {} session(s)",
            clip(model, 40),
            pct(*tokens, rep.total_tokens()),
            fmt_int(*sessions)
        ));
    }
    let per_day = rep.sessions as f64 / rep.days as f64;
    lines.push(format!(
        "  pace {:.2} sessions/day · {} tokens/day · {} /day",
        per_day,
        fmt_int(rep.total_tokens() / rep.days.max(1) as u64),
        fmt_cost(rep.cost / rep.days.max(1) as f64)
    ));
    lines.push(format!(
        "  avg session {:.1} messages · {} tokens · {} · {:.2} tool calls/message",
        rep.messages as f64 / rep.sessions as f64,
        fmt_int(rep.total_tokens() / rep.sessions),
        fmt_cost(rep.cost / rep.sessions as f64),
        if rep.messages == 0 { 0.0 } else { rep.tool_calls as f64 / rep.messages as f64 }
    ));
    lines.push(format!("  cache hit share {} of prompt tokens", pct(rep.cache_read, rep.input + rep.cache_read)));
    if let Some((title, cost)) = &rep.costliest {
        lines.push(format!("  costliest session {} · {}", clip(title, 48), fmt_cost(*cost)));
    }
    Ok(lines.join("\n"))
}

/// Live session state the overview shows next to the stored totals.
#[derive(Debug, Clone)]
pub struct Live<'a> {
    /// Session id (live or the pending resume target).
    pub session: Option<&'a str>,
    /// Model label shown in the header.
    pub model: &'a str,
    /// Agent mode for this session.
    pub mode: &'a str,
    /// Writing style for this session.
    pub style: &'a str,
    /// A turn is running.
    pub running: bool,
    /// Turns started in this transcript.
    pub turns: u32,
    /// Prompt tokens from the last result.
    pub input_tokens: u64,
    /// Completion tokens from the last result.
    pub output_tokens: u64,
    /// Total tokens from the last result.
    pub total_tokens: u64,
    /// Cost reported by the stream, if any.
    pub cost_usd: Option<f64>,
    /// Elapsed time of the running (or last) turn.
    pub elapsed: Duration,
}

/// Format the `/usage` command-center overview.
pub fn overview(home: &Path, profile: &str, live: &Live<'_>, days: u32) -> Result<String, String> {
    let pause = pause_state(home);
    let mut lines =
        vec![format!("command center · profile {profile} · {}", if live.running { "turn running" } else { "ready" })];
    if pause.engaged {
        let since = pause.engaged_at.as_deref().map(|s| format!(" since {s}")).unwrap_or_default();
        let why = pause.reason.as_deref().map(|r| format!(" · reason \"{r}\"")).unwrap_or_default();
        lines.push(format!("pause: ENGAGED{since}{why} · /usage resume lifts it"));
    } else {
        lines.push("pause: off · /usage pause [reason] engages the emergency stop".to_string());
    }
    lines.push(format!(
        "session {} · model {} · mode {} · style {}",
        live.session.unwrap_or("none"),
        live.model,
        live.mode,
        live.style
    ));
    let cost = live.cost_usd.map(fmt_cost).unwrap_or_else(|| "n/a".to_string());
    lines.push(format!(
        "  turns {} · in {} · out {} · total {} · cost {} · elapsed {}",
        fmt_int(live.turns as u64),
        fmt_int(live.input_tokens),
        fmt_int(live.output_tokens),
        fmt_int(live.total_tokens),
        cost,
        fmt_elapsed(live.elapsed)
    ));
    match report(home, profile, days) {
        Ok(rep) if rep.sessions > 0 => {
            lines.push(format!(
                "usage ({days}d): {} session(s) · {} messages · {} tokens · {} est",
                fmt_int(rep.sessions),
                fmt_int(rep.messages),
                fmt_int(rep.total_tokens()),
                fmt_cost(rep.cost)
            ));
            let top = rep
                .models
                .first()
                .map(|(m, _, t)| format!("top model {} ({})", clip(m, 32), pct(*t, rep.total_tokens())))
                .unwrap_or_default();
            let busy = rep
                .days_rows
                .iter()
                .max_by_key(|(_, s, t, _)| (*t, *s))
                .map(|(d, _, _, _)| format!("busiest day {}", date_of_day(*d)))
                .unwrap_or_default();
            lines.push(format!(
                "  {top} · {busy} · {:.2} sessions/day · cache hit {}",
                rep.sessions as f64 / rep.days as f64,
                pct(rep.cache_read, rep.input + rep.cache_read)
            ));
        }
        Ok(_) => lines.push(format!("usage ({days}d): no sessions in this window")),
        Err(e) => lines.push(format!("usage ({days}d): {e}")),
    }
    lines.push("/usage analytics [days] · /usage insights [days] · /usage pause|resume".to_string());
    Ok(lines.join("\n"))
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn fmt_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    }
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Civil (year, month, day) for a count of days since the Unix epoch.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYY-MM-DD` for a day bucket (days since the epoch).
fn date_of_day(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DDTHH:MM:SSZ` for an epoch timestamp.
fn iso_utc(secs: f64) -> String {
    let total = secs.max(0.0) as i64;
    let (y, m, d) = civil_from_days(total.div_euclid(86_400));
    let rem = total.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn db(home: &Path) -> Connection {
        let path = sessions::state_db_path(home, "default");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, source TEXT, model TEXT, started_at REAL NOT NULL, title TEXT,
                last_activity_at REAL, message_count INTEGER DEFAULT 0, tool_call_count INTEGER DEFAULT 0,
                input_tokens INTEGER DEFAULT 0, output_tokens INTEGER DEFAULT 0,
                cache_read_tokens INTEGER DEFAULT 0, cache_write_tokens INTEGER DEFAULT 0,
                reasoning_tokens INTEGER DEFAULT 0, estimated_cost_usd REAL, actual_cost_usd REAL,
                hidden INTEGER DEFAULT 0);",
        )
        .unwrap();
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        conn: &Connection,
        id: &str,
        ts: f64,
        model: &str,
        msgs: u64,
        tools: u64,
        inp: u64,
        out: u64,
        cost: Option<f64>,
    ) {
        conn.execute(
            "INSERT INTO sessions (id, source, model, started_at, title, last_activity_at, message_count,
             tool_call_count, input_tokens, output_tokens, cache_read_tokens, reasoning_tokens,
             estimated_cost_usd, hidden) VALUES (?1, 'cli', ?2, ?3, ?4, ?3, ?5, ?6, ?7, ?8, 100, 5, ?9, 0)",
            rusqlite::params![id, model, ts, format!("chat {id}"), msgs, tools, inp, out, cost],
        )
        .unwrap();
    }

    #[test]
    fn parses_every_verb() {
        assert_eq!(parse("").unwrap(), Action::Overview);
        assert_eq!(parse("  overview ").unwrap(), Action::Overview);
        assert_eq!(parse("analytics").unwrap(), Action::Analytics { days: DEFAULT_DAYS });
        assert_eq!(parse("analytics 7").unwrap(), Action::Analytics { days: 7 });
        assert_eq!(parse("insights 14").unwrap(), Action::Insights { days: 14 });
        assert_eq!(parse("pause").unwrap(), Action::Pause { reason: None });
        assert_eq!(parse("pause deploy freeze").unwrap(), Action::Pause { reason: Some("deploy freeze".to_string()) });
        assert_eq!(parse("resume").unwrap(), Action::Resume);
        assert!(parse("analytics 0").unwrap_err().contains("usage: /usage analytics"));
        assert!(parse("insights x").unwrap_err().contains("usage: /usage insights"));
        assert!(parse("resume now").unwrap_err().contains("usage: /usage resume"));
        assert!(parse("overview extra").unwrap_err().contains("usage: /usage overview"));
        assert!(parse("bogus").unwrap_err().contains("unknown /usage verb bogus"));
    }

    #[test]
    fn pause_and_resume_use_the_estop_sentinel() {
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("pause");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let root = home.join(".lobotomy");
        assert!(!pause_state(&home).engaged);
        assert!(disengage(&home).unwrap().contains("not engaged"));

        assert!(engage(&home, Some("deploy")).unwrap().contains("pause engaged"));
        assert!(root.join("ESTOP").is_file());
        let state = pause_state(&home);
        assert!(state.engaged);
        assert_eq!(state.reason.as_deref(), Some("deploy"));
        assert!(state.engaged_at.as_deref().unwrap().ends_with('Z'));

        // Re-engaging without a reason keeps it engaged and clears the reason.
        engage(&home, None).unwrap();
        assert!(pause_state(&home).engaged);
        assert_eq!(pause_state(&home).reason, None);

        assert!(disengage(&home).unwrap().contains("pause lifted"));
        assert!(!root.join("ESTOP").exists());
        assert!(!pause_state(&home).engaged);

        // An empty sentinel still counts as engaged (fail safe, like lobotomy pause).
        std::fs::write(root.join("ESTOP"), b"").unwrap();
        let state = pause_state(&home);
        assert!(state.engaged);
        assert_eq!(state.reason, None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn analytics_aggregates_tokens_models_and_days() {
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("analytics");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db_path = sessions::state_db_path(&home, "default");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = db(&home);
        let now = now_secs();
        insert(&conn, "s1", now - 60.0, "model-a", 4, 2, 1000, 500, Some(0.25));
        insert(&conn, "s2", now - 3600.0, "model-a", 2, 1, 400, 100, Some(0.05));
        insert(&conn, "s3", now - 90_000.0, "model-b", 6, 3, 2000, 1000, None);
        insert(&conn, "old", now - 40.0 * 86_400.0, "model-c", 1, 0, 9999, 9999, Some(9.0));
        drop(conn);

        let rep = report(&home, "default", 30).unwrap();
        assert_eq!(rep.sessions, 3);
        assert_eq!(rep.messages, 12);
        assert_eq!(rep.tool_calls, 6);
        assert_eq!(rep.input, 3400);
        assert_eq!(rep.output, 1600);
        assert_eq!(rep.total_tokens(), 5000);
        assert_eq!(rep.reasoning, 15);
        assert_eq!(rep.cache_read, 300);
        assert!((rep.cost - 0.30).abs() < 1e-9);
        assert_eq!(rep.priced, 2);
        assert_eq!(rep.active_days(), 2);
        assert_eq!(rep.models[0].0, "model-b");
        assert_eq!(rep.models[0].2, 3000);
        assert_eq!(rep.models[1].0, "model-a");
        assert_eq!(rep.models[1].2, 2000);
        assert_eq!(rep.costliest.as_ref().unwrap().0, "chat s1");

        let text = analytics(&home, "default", 30).unwrap();
        assert!(text.contains("usage analytics · profile default · last 30 days"), "{text}");
        assert!(text.contains("sessions 3 · messages 12 · tool calls 6"), "{text}");
        assert!(text.contains("tokens 5,000"), "{text}");
        assert!(text.contains("$0.3000"), "{text}");
        assert!(text.contains("model-a"), "{text}");
        assert!(text.contains("2 of 3 session(s) priced"), "{text}");

        let ins = insights(&home, "default", 30).unwrap();
        assert!(ins.contains("insights · profile default · last 30 days"), "{ins}");
        assert!(ins.contains("top model model-b · 60% of tokens · 1 session(s)"), "{ins}");
        assert!(ins.contains("costliest session chat s1 · $0.2500"), "{ins}");
        assert!(ins.contains("avg session 4.0 messages"), "{ins}");

        // An empty window says so instead of inventing numbers.
        let conn = Connection::open(sessions::state_db_path(&home, "default")).unwrap();
        conn.execute("DELETE FROM sessions", []).unwrap();
        drop(conn);
        let empty = analytics(&home, "default", 1).unwrap();
        assert!(empty.contains("no sessions in this window"), "{empty}");
        let ins = insights(&home, "default", 30).unwrap();
        assert!(ins.contains("no sessions in this window"), "{ins}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn overview_shows_pause_session_and_usage() {
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("overview");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db_path = sessions::state_db_path(&home, "default");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = db(&home);
        let now = now_secs();
        insert(&conn, "s1", now - 60.0, "model-a", 4, 2, 1000, 500, Some(0.25));
        drop(conn);

        let live = Live {
            session: Some("s1"),
            model: "model-a",
            mode: "build",
            style: "balanced",
            running: false,
            turns: 2,
            input_tokens: 1200,
            output_tokens: 300,
            total_tokens: 1500,
            cost_usd: Some(0.0123),
            elapsed: Duration::from_secs(80),
        };
        let text = overview(&home, "default", &live, DEFAULT_DAYS).unwrap();
        assert!(text.contains("command center · profile default · ready"), "{text}");
        assert!(text.contains("pause: off"), "{text}");
        assert!(text.contains("session s1 · model model-a · mode build · style balanced"), "{text}");
        assert!(text.contains("turns 2 · in 1,200 · out 300 · total 1,500 · cost $0.0123 · elapsed 1m 20s"), "{text}");
        assert!(text.contains("usage (30d): 1 session(s) · 4 messages · 1,500 tokens · $0.2500 est"), "{text}");
        assert!(text.contains("top model model-a (100%)"), "{text}");

        engage(&home, Some("freeze")).unwrap();
        let paused = overview(&home, "default", &live, DEFAULT_DAYS).unwrap();
        assert!(paused.contains("pause: ENGAGED"), "{paused}");
        assert!(paused.contains("reason \"freeze\""), "{paused}");

        // No session store: the overview still renders, the usage line says why.
        let bare = scratch("overview-bare");
        drop(_guard);
        let _guard = sessions::LobotomyLabsHomeGuard::set(&bare);
        let text = overview(&bare, "default", &live, DEFAULT_DAYS).unwrap();
        assert!(text.contains("usage (30d): no session store at"), "{text}");
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn dates_and_durations_format() {
        assert_eq!(date_of_day(0), "1970-01-01");
        assert_eq!(date_of_day(20_000), "2024-10-04");
        assert_eq!(iso_utc(0.0), "1970-01-01T00:00:00Z");
        assert_eq!(fmt_elapsed(Duration::from_secs(59)), "59s");
        assert_eq!(fmt_elapsed(Duration::from_secs(80)), "1m 20s");
        assert_eq!(fmt_elapsed(Duration::from_secs(3_900)), "1h 05m");
        assert_eq!(pct(1, 4), "25%");
        assert_eq!(pct(1, 0), "0%");
    }
}
