//! `/cron` — routines: CRUD, pause/resume, trigger, run history.
//!
//! Native: reads and writes the profile's `cron/jobs.json` (the same store the
//! Lobotomy Labs scheduler ticks) and reads run history from `cron/executions.db` with
//! `rusqlite` — no child process, no Python gateway. `list`, `show` and
//! `history` are read-only; `create`, `edit`, `pause`, `resume`, `trigger` and
//! `remove` are dry-run unless `--apply` is given, and `--apply` is the only
//! write path. Writes are atomic (tmp + rename, 0600) and preserve every field
//! of the existing document, so the scheduler's own bookkeeping survives.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Usage line for every `/cron` verb.
pub const USAGE: &str = "usage: /cron [list [--all]|show <id>|create <schedule> <prompt> [--name N] [--deliver D] [--paused] [--apply]|edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]|pause <id> [--reason R] [--apply]|resume <id> [--apply]|trigger <id> [--apply]|remove <id> [--apply]|history [id] [limit]]";

/// Default history rows shown.
pub const DEFAULT_HISTORY: usize = 20;
/// Largest history window accepted.
pub const MAX_HISTORY: usize = 200;

/// One parsed `/cron` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/cron` or `/cron list [--all]`.
    List {
        /// Include paused and finished jobs.
        all: bool,
    },
    /// `/cron show <id>`.
    Show {
        /// Job id, unique prefix or name.
        target: String,
    },
    /// `/cron create <schedule> <prompt> ...`.
    Create {
        /// Schedule: cron expression, `30m`, `every 2h`, `in 30m` or ISO time.
        schedule: String,
        /// Self-contained task prompt.
        prompt: String,
        /// Optional human name (defaults to the prompt's first 50 chars).
        name: Option<String>,
        /// Delivery target (defaults to `local`).
        deliver: Option<String>,
        /// Create paused.
        paused: bool,
        /// Write the job (without it: dry run).
        apply: bool,
    },
    /// `/cron edit <id> ...`.
    Edit {
        /// Job id, unique prefix or name.
        target: String,
        /// New schedule.
        schedule: Option<String>,
        /// New prompt.
        prompt: Option<String>,
        /// New name.
        name: Option<String>,
        /// New delivery target.
        deliver: Option<String>,
        /// Write the change (without it: dry run).
        apply: bool,
    },
    /// `/cron pause <id> [--reason R]`.
    Pause {
        /// Job id, unique prefix or name.
        target: String,
        /// Optional pause reason stored on the record.
        reason: Option<String>,
        /// Write the change (without it: dry run).
        apply: bool,
    },
    /// `/cron resume <id>`.
    Resume {
        /// Job id, unique prefix or name.
        target: String,
        /// Write the change (without it: dry run).
        apply: bool,
    },
    /// `/cron trigger <id>` (alias `run`): fire on the next scheduler tick.
    Trigger {
        /// Job id, unique prefix or name.
        target: String,
        /// Write the change (without it: dry run).
        apply: bool,
    },
    /// `/cron remove <id>` (aliases `rm`, `delete`).
    Remove {
        /// Job id, unique prefix or name.
        target: String,
        /// Write the change (without it: dry run).
        apply: bool,
    },
    /// `/cron history [id] [limit]` (alias `runs`).
    History {
        /// Optional job filter.
        target: Option<String>,
        /// Maximum rows.
        limit: usize,
    },
}

/// Flags collected from a `/cron` argument list.
#[derive(Debug, Default)]
struct Flags {
    apply: bool,
    all: bool,
    paused: bool,
    name: Option<String>,
    deliver: Option<String>,
    schedule: Option<String>,
    prompt: Option<String>,
    reason: Option<String>,
    rest: Vec<String>,
}

fn collect(tokens: impl Iterator<Item = String>) -> Result<Flags, String> {
    let mut f = Flags::default();
    let mut it = tokens.peekable();
    while let Some(tok) = it.next() {
        match tok.as_str() {
            "--apply" => f.apply = true,
            "--all" => f.all = true,
            "--paused" => f.paused = true,
            "--name" | "--deliver" | "--schedule" | "--prompt" | "--reason" => {
                let value = it.next().ok_or_else(|| format!("{tok} needs a value\n{USAGE}"))?;
                match tok.as_str() {
                    "--name" => f.name = Some(value),
                    "--deliver" => f.deliver = Some(value),
                    "--schedule" => f.schedule = Some(value),
                    "--prompt" => f.prompt = Some(value),
                    _ => f.reason = Some(value),
                }
            }
            other if other.starts_with("--") => return Err(format!("unknown /cron flag {other}\n{USAGE}")),
            other => f.rest.push(other.to_string()),
        }
    }
    Ok(f)
}

/// Parse the text after `/cron`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(Action::List { all: false });
    }
    let (verb, rest_raw) = match arg.split_once(char::is_whitespace) {
        Some((v, r)) => (v, r.trim_start()),
        None => (arg, ""),
    };
    // `create` accepts a quoted multi-word schedule: `create "0 9 * * *" prompt`.
    let mut quoted_schedule: Option<String> = None;
    let rest_raw = if matches!(verb, "create" | "add") {
        let mut chars = rest_raw.chars();
        if let Some(q @ ('"' | '\'')) = chars.next() {
            if let Some(end) = rest_raw[1..].find(q) {
                quoted_schedule = Some(rest_raw[1..1 + end].trim().to_string());
                &rest_raw[1 + end + 1..]
            } else {
                return Err(format!("unterminated quote in /cron create\n{USAGE}"));
            }
        } else {
            rest_raw
        }
    } else {
        rest_raw
    };
    let flags = collect(rest_raw.split_whitespace().map(str::to_string))?;
    match verb {
        "list" | "ls" => {
            if !flags.rest.is_empty() {
                return Err(format!("usage: /cron list [--all]\n{USAGE}"));
            }
            Ok(Action::List { all: flags.all })
        }
        "show" | "get" => {
            let target = single_target(&flags, "show")?;
            Ok(Action::Show { target })
        }
        "create" | "add" => {
            let (schedule, prompt_tokens) = match quoted_schedule {
                Some(s) => (s, &flags.rest[..]),
                None => (
                    flags
                        .rest
                        .first()
                        .cloned()
                        .ok_or_else(|| format!("usage: /cron create <schedule> <prompt> [--apply]\n{USAGE}"))?,
                    &flags.rest[1..],
                ),
            };
            let prompt = match flags.prompt {
                Some(p) => p,
                None => prompt_tokens.join(" "),
            };
            if prompt.trim().is_empty() {
                return Err(format!("usage: /cron create <schedule> <prompt> [--apply]\n{USAGE}"));
            }
            if flags.schedule.is_some() || flags.reason.is_some() {
                return Err(format!(
                    "usage: /cron create <schedule> <prompt> [--name N] [--deliver D] [--paused] [--apply]\n{USAGE}"
                ));
            }
            Ok(Action::Create {
                schedule,
                prompt: prompt.trim().to_string(),
                name: flags.name,
                deliver: flags.deliver,
                paused: flags.paused,
                apply: flags.apply,
            })
        }
        "edit" | "update" => {
            let target = flags.rest.first().cloned().ok_or_else(|| {
                format!(
                    "usage: /cron edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]\n{USAGE}"
                )
            })?;
            if flags.rest.len() > 1 {
                return Err(format!(
                    "usage: /cron edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]\n{USAGE}"
                ));
            }
            if flags.schedule.is_none() && flags.prompt.is_none() && flags.name.is_none() && flags.deliver.is_none() {
                return Err(format!(
                    "usage: /cron edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]\n{USAGE}"
                ));
            }
            Ok(Action::Edit {
                target,
                schedule: flags.schedule,
                prompt: flags.prompt,
                name: flags.name,
                deliver: flags.deliver,
                apply: flags.apply,
            })
        }
        "pause" => {
            let target = single_target(&flags, "pause")?;
            if flags.schedule.is_some() || flags.prompt.is_some() || flags.name.is_some() || flags.deliver.is_some() {
                return Err(format!("usage: /cron pause <id> [--reason R] [--apply]\n{USAGE}"));
            }
            Ok(Action::Pause { target, reason: flags.reason, apply: flags.apply })
        }
        "resume" => {
            let target = single_target(&flags, "resume")?;
            Ok(Action::Resume { target, apply: flags.apply })
        }
        "trigger" | "run" => {
            let target = single_target(&flags, "trigger")?;
            Ok(Action::Trigger { target, apply: flags.apply })
        }
        "remove" | "rm" | "delete" => {
            let target = single_target(&flags, "remove")?;
            Ok(Action::Remove { target, apply: flags.apply })
        }
        "history" | "runs" => {
            if flags.rest.len() > 2 {
                return Err(format!("usage: /cron history [id] [limit]\n{USAGE}"));
            }
            let target = flags.rest.first().cloned();
            let limit = match flags.rest.get(1) {
                Some(tok) => tok
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=MAX_HISTORY).contains(n))
                    .ok_or_else(|| format!("bad /cron history limit {tok} (1..={MAX_HISTORY})\n{USAGE}"))?,
                None => DEFAULT_HISTORY,
            };
            Ok(Action::History { target, limit })
        }
        other => Err(format!("unknown /cron verb {other}\n{USAGE}")),
    }
}

fn single_target(flags: &Flags, verb: &str) -> Result<String, String> {
    if flags.rest.len() != 1 {
        return Err(format!("usage: /cron {verb} <id> [--apply]\n{USAGE}"));
    }
    if flags.all
        || flags.paused
        || flags.name.is_some()
        || flags.deliver.is_some()
        || flags.schedule.is_some()
        || flags.prompt.is_some()
    {
        return Err(format!("usage: /cron {verb} <id> [--apply]\n{USAGE}"));
    }
    Ok(flags.rest[0].clone())
}

// ---------------------------------------------------------------- paths

/// `$LOBOTOMY_HOME` when set, else `~/.lobotomy`.
fn lobotomy_root(home: &Path) -> PathBuf {
    match std::env::var_os("LOBOTOMY_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home.join(".lobotomy"),
    }
}

/// The profile's cron directory (`$LOBOTOMY_HOME/cron` for default,
/// `$LOBOTOMY_HOME/profiles/<profile>/cron` otherwise).
pub fn cron_dir(home: &Path, profile: &str) -> PathBuf {
    let root = lobotomy_root(home);
    if profile == "default" { root.join("cron") } else { root.join("profiles").join(profile).join("cron") }
}

/// The jobs store path.
pub fn jobs_path(home: &Path, profile: &str) -> PathBuf {
    cron_dir(home, profile).join("jobs.json")
}

/// The run-history database path.
pub fn executions_path(home: &Path, profile: &str) -> PathBuf {
    cron_dir(home, profile).join("executions.db")
}

// ---------------------------------------------------------------- time

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

struct Local {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    wday: u32,
    offset: i64,
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Wall-clock parts for an epoch instant, in the host's local zone when
/// available (Unix `localtime_r`), else UTC.
fn local_at(secs: i64) -> Local {
    #[cfg(unix)]
    {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: `t` and `tm` are valid pointers to owned locals for the call.
        if unsafe { !libc::localtime_r(&t, &mut tm).is_null() } {
            return Local {
                year: tm.tm_year as i64 + 1900,
                month: tm.tm_mon as u32 + 1,
                day: tm.tm_mday as u32,
                hour: tm.tm_hour as u32,
                minute: tm.tm_min as u32,
                wday: tm.tm_wday as u32,
                offset: tm.tm_gmtoff as i64,
            };
        }
    }
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let rem = secs.rem_euclid(86_400) as u32;
    Local {
        year: y,
        month: m,
        day: d,
        hour: rem / 3600,
        minute: (rem % 3600) / 60,
        wday: (days + 4).rem_euclid(7) as u32,
        offset: 0,
    }
}

/// ISO-8601 local timestamp with numeric offset (`2026-12-20T09:00:00-06:00`).
fn iso_local(secs: i64) -> String {
    let l = local_at(secs);
    let sign = if l.offset < 0 { '-' } else { '+' };
    let off = l.offset.abs();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        l.year,
        l.month,
        l.day,
        l.hour,
        l.minute,
        secs.rem_euclid(60),
        sign,
        off / 3600,
        (off % 3600) / 60
    )
}

/// Parse `YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM]` to an epoch instant.
fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 16 {
        return None;
    }
    let b = s.as_bytes();
    let num = |from: usize, to: usize| -> Option<i64> { s.get(from..to)?.parse::<i64>().ok() };
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi) = (num(11, 13)?, num(14, 16)?);
    let sec = if s.len() >= 19 && b[16] == b':' { num(17, 19)? } else { 0 };
    // days from civil
    let y0 = if mo <= 2 { y - 1 } else { y };
    let era = if y0 >= 0 { y0 } else { y0 - 399 } / 400;
    let yoe = (y0 - era * 400) as u64;
    let mp = if mo > 2 { mo - 3 } else { mo + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let mut epoch = days * 86_400 + h * 3600 + mi * 60 + sec;
    let rest = &s[16..];
    if let Some(z) = rest.find(['Z', 'z']) {
        let _ = z;
    } else if let Some(idx) = rest.find(['+', '-']) {
        let tz = &rest[idx..];
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let parts: Vec<&str> = tz[1..].split(':').collect();
        let oh: i64 = parts.first().and_then(|p| p.get(0..2)).and_then(|p| p.parse().ok())?;
        let om: i64 = parts.get(1).and_then(|p| p.parse().ok()).unwrap_or(0);
        epoch -= sign * (oh * 3600 + om * 60);
    }
    Some(epoch)
}

/// Parse a duration (`30m`, `2h`, `1d`, `hour`) into minutes.
fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit = s[digits.len()..].trim();
    let n: i64 = if digits.is_empty() { 1 } else { digits.parse().ok()? };
    if n <= 0 {
        return None;
    }
    let mult = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60,
        "d" | "day" | "days" => 1440,
        _ => return None,
    };
    Some(n * mult)
}

/// Parsed schedule: the stored JSON object and its display string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    /// The `schedule` object written to jobs.json.
    pub json: Value,
    /// The `schedule_display` string.
    pub display: String,
    /// `once` / `interval` / `cron`.
    pub kind: String,
}

/// Parse a schedule string into the stored schedule shape.
pub fn parse_schedule(spec: &str, now: i64) -> Result<Schedule, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty schedule".to_string());
    }
    let lower = spec.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("every ") {
        let mins =
            parse_duration(rest).ok_or_else(|| format!("invalid schedule '{spec}': bad duration '{}'", rest.trim()))?;
        return Ok(Schedule {
            json: json!({ "kind": "interval", "minutes": mins, "display": format!("every {mins}m") }),
            display: format!("every {mins}m"),
            kind: "interval".to_string(),
        });
    }
    if let Some(rest) = lower.strip_prefix("in ") {
        let mins =
            parse_duration(rest).ok_or_else(|| format!("invalid schedule '{spec}': bad duration '{}'", rest.trim()))?;
        let run_at = now + mins * 60;
        return Ok(Schedule {
            json: json!({ "kind": "once", "run_at": iso_local(run_at), "display": format!("once in {}", rest.trim()) }),
            display: format!("once in {}", rest.trim()),
            kind: "once".to_string(),
        });
    }
    let fields: Vec<&str> = spec.split_whitespace().collect();
    if fields.len() >= 5
        && fields
            .iter()
            .take(5)
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "*-/,".contains(c)))
    {
        let expr = fields.join(" ");
        CronExpr::parse(&expr).ok_or_else(|| format!("invalid cron expression '{expr}'"))?;
        return Ok(Schedule {
            json: json!({ "kind": "cron", "expr": expr, "display": expr }),
            display: expr.clone(),
            kind: "cron".to_string(),
        });
    }
    if spec.contains('T') || (spec.len() >= 10 && spec.as_bytes()[4] == b'-' && spec.as_bytes()[7] == b'-') {
        let run_at = parse_iso(spec).ok_or_else(|| format!("invalid timestamp '{spec}'"))?;
        let l = local_at(run_at);
        let display = format!("once at {:04}-{:02}-{:02} {:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute);
        return Ok(Schedule {
            json: json!({ "kind": "once", "run_at": spec, "display": display }),
            display,
            kind: "once".to_string(),
        });
    }
    if let Some(mins) = parse_duration(spec) {
        return Ok(Schedule {
            json: json!({ "kind": "interval", "minutes": mins, "display": format!("every {mins}m") }),
            display: format!("every {mins}m"),
            kind: "interval".to_string(),
        });
    }
    Err(format!(
        "invalid schedule '{spec}': use a cron expression ('0 9 * * *'), '30m'/'every 2h', 'in 30m', or an ISO time"
    ))
}

/// Next occurrence (epoch seconds) strictly after `after` for a stored schedule.
pub fn next_run_at(schedule: &Value, after: i64) -> Option<i64> {
    match schedule["kind"].as_str()? {
        "interval" => {
            let mins = schedule["minutes"].as_i64()?;
            Some(after + mins * 60)
        }
        "once" => {
            let at = parse_iso(schedule["run_at"].as_str()?)?;
            if at > after { Some(at) } else { None }
        }
        "cron" => {
            let expr = CronExpr::parse(schedule["expr"].as_str()?)?;
            expr.next_after(after)
        }
        _ => None,
    }
}

const MONTH_NAMES: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
const DOW_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// A parsed 5-field cron expression (minute hour day-of-month month day-of-week).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    minute: Vec<bool>,
    hour: Vec<bool>,
    dom: Vec<bool>,
    month: Vec<bool>,
    dow: Vec<bool>,
    dom_any: bool,
    dow_any: bool,
}

fn field_set(spec: &str, min: u32, max: u32, names: &[&str]) -> Option<Vec<bool>> {
    let mut out = vec![false; (max + 1) as usize];
    if spec.is_empty() {
        return None;
    }
    for item in spec.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|n| *n > 0)?),
            None => (item, 1),
        };
        let value = |tok: &str| -> Option<u32> {
            if let Ok(n) = tok.parse::<u32>() {
                return Some(n);
            }
            let up = tok.to_ascii_uppercase();
            names.iter().position(|n| *n == up).map(|i| {
                // month names start at 1; weekday names start at 0
                if min == 1 { i as u32 + 1 } else { i as u32 }
            })
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let a = value(a)?;
            let b = value(b)?;
            (a, b)
        } else {
            let a = value(range)?;
            if step == 1 && !range.contains('-') && !item.contains('/') { (a, a) } else { (a, max) }
        };
        if lo < min || hi > max || lo > hi {
            return None;
        }
        let mut v = lo;
        while v <= hi {
            out[v as usize] = true;
            v += step;
        }
    }
    if !out.iter().any(|b| *b) {
        return None;
    }
    Some(out)
}

impl CronExpr {
    /// Parse a 5-field expression; `None` on any malformed field.
    pub fn parse(expr: &str) -> Option<CronExpr> {
        let f: Vec<&str> = expr.split_whitespace().collect();
        if f.len() != 5 {
            return None;
        }
        let minute = field_set(f[0], 0, 59, &[])?;
        let hour = field_set(f[1], 0, 23, &[])?;
        let dom = field_set(f[2], 1, 31, &[])?;
        let month = field_set(f[3], 1, 12, &MONTH_NAMES)?;
        let mut dow = field_set(f[4], 0, 7, &DOW_NAMES)?;
        if dow.len() > 7 && dow[7] {
            dow[0] = true;
            dow.truncate(7);
        }
        Some(CronExpr { minute, hour, dom, month, dow, dom_any: f[2] == "*", dow_any: f[4] == "*" })
    }

    fn matches(&self, t: i64) -> bool {
        let l = local_at(t);
        if !self.minute[l.minute as usize] || !self.hour[l.hour as usize] || !self.month[l.month as usize] {
            return false;
        }
        let d = self.dom[l.day as usize];
        let w = self.dow[l.wday as usize];
        if self.dom_any && self.dow_any {
            true
        } else if self.dom_any {
            w
        } else if self.dow_any {
            d
        } else {
            d || w
        }
    }

    /// First matching minute strictly after `after`, scanning up to two years.
    pub fn next_after(&self, after: i64) -> Option<i64> {
        let start = after.div_euclid(60) * 60 + 60;
        let limit = start + 2 * 366 * 86_400;
        let mut t = start;
        while t <= limit {
            if self.matches(t) {
                return Some(t);
            }
            t += 60;
        }
        None
    }
}

// ---------------------------------------------------------------- store

fn load_doc(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let doc: Value = serde_json::from_str(&text).map_err(|e| format!("invalid {}: {e}", path.display()))?;
            if !doc["jobs"].is_array() {
                return Err(format!("{} has no jobs array", path.display()));
            }
            Ok(doc)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({ "jobs": [], "updated_at": Value::Null })),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn save_doc(path: &Path, doc: &mut Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    doc["updated_at"] = Value::String(iso_local(now_secs()));
    let body = format!("{}\n", serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

/// Effective state, matching Lobotomy Labs's `effective_job_state` (`enabled` wins).
fn effective_state(job: &Value) -> String {
    let stored = job["state"].as_str().unwrap_or("").to_string();
    if stored == "completed" || stored == "error" {
        return stored;
    }
    let enabled = job["enabled"].as_bool().unwrap_or(true);
    let has_pause_marker = stored == "paused" || job["paused_at"].as_str().is_some_and(|s| !s.is_empty());
    if !enabled {
        if has_pause_marker || stored.is_empty() { "paused".to_string() } else { stored }
    } else if has_pause_marker || stored.is_empty() {
        "scheduled".to_string()
    } else {
        stored
    }
}

fn job_name(job: &Value) -> String {
    job["name"].as_str().map(str::to_string).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
        let id = job["id"].as_str().unwrap_or("?");
        format!("cron job {id}")
    })
}

fn job_schedule(job: &Value) -> String {
    job["schedule_display"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| job["schedule"]["display"].as_str().map(str::to_string))
        .or_else(|| job["schedule"]["expr"].as_str().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

fn find_job(doc: &Value, target: &str) -> Result<(usize, Value), String> {
    let jobs = doc["jobs"].as_array().ok_or("jobs.json has no jobs array")?;
    if let Some(i) = jobs.iter().position(|j| j["id"].as_str() == Some(target)) {
        return Ok((i, jobs[i].clone()));
    }
    let lower = target.to_ascii_lowercase();
    let by_name: Vec<usize> = jobs
        .iter()
        .enumerate()
        .filter(|(_, j)| j["name"].as_str().map(|n| n.to_ascii_lowercase() == lower).unwrap_or(false))
        .map(|(i, _)| i)
        .collect();
    if by_name.len() == 1 {
        return Ok((by_name[0], jobs[by_name[0]].clone()));
    }
    if by_name.len() > 1 {
        let ids: Vec<String> = by_name.iter().map(|i| jobs[*i]["id"].as_str().unwrap_or("?").to_string()).collect();
        return Err(format!(
            "job name '{target}' is ambiguous — matches {} jobs: {} · use the job id",
            by_name.len(),
            ids.join(", ")
        ));
    }
    let by_prefix: Vec<usize> = jobs
        .iter()
        .enumerate()
        .filter(|(_, j)| j["id"].as_str().is_some_and(|id| id.starts_with(target)))
        .map(|(i, _)| i)
        .collect();
    if by_prefix.len() == 1 {
        return Ok((by_prefix[0], jobs[by_prefix[0]].clone()));
    }
    if by_prefix.len() > 1 {
        let ids: Vec<String> = by_prefix.iter().map(|i| jobs[*i]["id"].as_str().unwrap_or("?").to_string()).collect();
        return Err(format!("job id prefix '{target}' is ambiguous — matches {}", ids.join(", ")));
    }
    Err(format!("no cron job '{target}' · /cron list shows ids"))
}

fn new_id(jobs: &[Value]) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut seed = nanos ^ ((std::process::id() as u64) << 32);
    loop {
        seed = seed.wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut x = seed ^ 0x2545_f491_4f6c_dd1d;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        x ^= x >> 33;
        let id = format!("{:012x}", x & 0xffff_ffff_ffff);
        if !jobs.iter().any(|j| j["id"].as_str() == Some(id.as_str())) {
            return id;
        }
    }
}

fn clip(s: &str, max: usize) -> String {
    let line: String = s.lines().next().unwrap_or("").trim().to_string();
    if line.chars().count() > max { format!("{}…", line.chars().take(max).collect::<String>()) } else { line }
}

// ---------------------------------------------------------------- verbs

/// Format the job listing.
pub fn format_list(doc: &Value, profile: &str, all: bool) -> String {
    let empty = Vec::new();
    let jobs = doc["jobs"].as_array().unwrap_or(&empty);
    let shown: Vec<&Value> = jobs
        .iter()
        .filter(|j| {
            all || (j["enabled"].as_bool().unwrap_or(true)
                && !matches!(effective_state(j).as_str(), "completed" | "error"))
        })
        .collect();
    if shown.is_empty() {
        if jobs.is_empty() {
            return format!(
                "Routines — no jobs · create with /cron create <schedule> <prompt> --apply · profile {profile}"
            );
        }
        return format!(
            "Routines — no active jobs ({} paused/finished) · /cron list --all · profile {profile}",
            jobs.len()
        );
    }
    let mut lines = vec![format!("Routines — {} job(s) · profile {profile}", shown.len())];
    for j in shown {
        let id = j["id"].as_str().unwrap_or("?");
        let state = effective_state(j);
        let mut line = format!("  {state:<9}  {id}  {}  ·  {}", job_name(j), job_schedule(j));
        if let Some(next) = j["next_run_at"].as_str().filter(|s| !s.is_empty()) {
            line.push_str(&format!("  ·  next {next}"));
        }
        if let Some(last) = j["last_status"].as_str().filter(|s| !s.is_empty()) {
            line.push_str(&format!("  ·  last {last}"));
        }
        lines.push(line);
    }
    lines.push(
        "dry-run reads · manage: /cron show <id> · pause/resume/trigger/remove <id> [--apply] · history".to_string(),
    );
    lines.join("\n")
}

/// Format one job's details.
pub fn format_show(job: &Value) -> String {
    let id = job["id"].as_str().unwrap_or("?");
    let mut lines = vec![format!("job {id} · {}", job_name(job))];
    let enabled = job["enabled"].as_bool().unwrap_or(true);
    lines.push(format!("  state: {} · enabled: {enabled}", effective_state(job)));
    let kind = job["schedule"]["kind"].as_str().unwrap_or("?");
    lines.push(format!("  schedule: {} ({kind})", job_schedule(job)));
    if let Some(next) = job["next_run_at"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  next run: {next}"));
    }
    if let Some(created) = job["created_at"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  created: {created}"));
    }
    if let Some(paused) = job["paused_at"].as_str().filter(|s| !s.is_empty()) {
        let reason = job["paused_reason"].as_str().unwrap_or("");
        lines.push(if reason.is_empty() {
            format!("  paused at: {paused}")
        } else {
            format!("  paused at: {paused} · reason: {reason}")
        });
    }
    if let Some(deliver) = job["deliver"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  deliver: {deliver}"));
    }
    if let Some(last) = job["last_run_at"].as_str().filter(|s| !s.is_empty()) {
        let status = job["last_status"].as_str().unwrap_or("?");
        lines.push(format!("  last run: {last} · {status}"));
    }
    if let Some(err) = job["last_error"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  last error: {}", clip(err, 160)));
    }
    if let Some(repeat) = job["repeat"].as_object() {
        let times = repeat.get("times").and_then(Value::as_u64);
        let done = repeat.get("completed").and_then(Value::as_u64).unwrap_or(0);
        let limit = times.map(|t| t.to_string()).unwrap_or_else(|| "forever".to_string());
        lines.push(format!("  repeat: {done} completed · limit {limit}"));
    }
    if let Some(prompt) = job["prompt"].as_str().filter(|s| !s.trim().is_empty()) {
        lines.push(format!("  prompt: {}", clip(prompt, 200)));
    }
    if let Some(script) = job["script"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  script: {script}"));
    }
    lines.join("\n")
}

/// One execution row: job id, status, claimed at, finished at, error.
type ExecRow = (String, String, String, Option<String>, Option<String>);

/// Read run history from `executions.db` (read-only).
pub fn history(home: &Path, profile: &str, target: Option<&str>, limit: usize) -> Result<String, String> {
    let path = executions_path(home, profile);
    if !path.is_file() {
        return Ok(format!("Run history — none yet ({} not found)", path.display()));
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn =
        rusqlite::Connection::open_with_flags(&path, flags).map_err(|e| format!("open {}: {e}", path.display()))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ExecRow> {
        Ok((
            r.get::<_, String>(0).unwrap_or_default(),
            r.get::<_, String>(1).unwrap_or_default(),
            r.get::<_, String>(2).unwrap_or_default(),
            r.get::<_, Option<String>>(3).unwrap_or(None),
            r.get::<_, Option<String>>(4).unwrap_or(None),
        ))
    };
    let rows: Vec<ExecRow> = match target {
        Some(id) => {
            let mut stmt = conn
                .prepare("SELECT job_id, status, claimed_at, finished_at, error FROM executions WHERE job_id = ?1 ORDER BY claimed_at DESC, id DESC LIMIT ?2")
                .map_err(|e| format!("read executions: {e}"))?;
            stmt.query_map([id, &limit.to_string()], map)
                .map_err(|e| format!("read executions: {e}"))?
                .flatten()
                .collect()
        }
        None => {
            let mut stmt = conn
                .prepare("SELECT job_id, status, claimed_at, finished_at, error FROM executions ORDER BY claimed_at DESC, id DESC LIMIT ?1")
                .map_err(|e| format!("read executions: {e}"))?;
            stmt.query_map([&limit.to_string()], map).map_err(|e| format!("read executions: {e}"))?.flatten().collect()
        }
    };
    if rows.is_empty() {
        return Ok(match target {
            Some(id) => format!("Run history — no runs recorded for {id}"),
            None => "Run history — no runs recorded".to_string(),
        });
    }
    let scope = match target {
        Some(id) => format!(" · job {id}"),
        None => String::new(),
    };
    let mut lines = vec![format!("Run history — {} run(s){scope}", rows.len())];
    for (job_id, status, claimed_at, finished_at, error) in rows {
        let mut line = format!("  {claimed_at}  {status:<10}  {job_id}");
        if let Some(fin) = finished_at.filter(|s| !s.is_empty()) {
            line.push_str(&format!("  ·  finished {fin}"));
        }
        if let Some(err) = error.filter(|s| !s.is_empty()) {
            line.push_str(&format!("  ·  {}", clip(&err, 100)));
        }
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

/// Run one parsed `/cron` action against the profile's cron store.
pub fn run(home: &Path, profile: &str, action: &Action) -> Result<String, String> {
    let path = jobs_path(home, profile);
    let now = now_secs();
    match action {
        Action::List { all } => {
            let doc = load_doc(&path)?;
            Ok(format_list(&doc, profile, *all))
        }
        Action::Show { target } => {
            let doc = load_doc(&path)?;
            let (_, job) = find_job(&doc, target)?;
            Ok(format_show(&job))
        }
        Action::History { target, limit } => {
            let doc = load_doc(&path)?;
            let id = match target {
                Some(t) => Some(find_job(&doc, t)?.1["id"].as_str().unwrap_or("?").to_string()),
                None => None,
            };
            history(home, profile, id.as_deref(), *limit)
        }
        Action::Create { schedule, prompt, name, deliver, paused, apply } => {
            let mut doc = load_doc(&path)?;
            let parsed = parse_schedule(schedule, now)?;
            let next = next_run_at(&parsed.json, now);
            let jobs = doc["jobs"].as_array().cloned().unwrap_or_default();
            let id = new_id(&jobs);
            let name = name.clone().unwrap_or_else(|| {
                let src = prompt.trim();
                src.chars().take(50).collect::<String>().trim().to_string()
            });
            let deliver = deliver.clone().unwrap_or_else(|| "local".to_string());
            let when = next.map(iso_local).unwrap_or_else(|| "none".to_string());
            let mut job = json!({
                "id": id,
                "name": name,
                "prompt": prompt,
                "skills": [],
                "skill": Value::Null,
                "model": Value::Null,
                "provider": Value::Null,
                "base_url": Value::Null,
                "script": Value::Null,
                "no_agent": false,
                "monitor_script": Value::Null,
                "monitor_url": Value::Null,
                "monitor_state": Value::Null,
                "context_from": Value::Null,
                "schedule": parsed.json,
                "schedule_display": parsed.display,
                "repeat": { "times": Value::Null, "completed": 0 },
                "enabled": !paused,
                "state": if *paused { "paused" } else { "scheduled" },
                "paused_at": if *paused { Value::String(iso_local(now)) } else { Value::Null },
                "paused_reason": if *paused { Value::String("Created paused from the TUI.".to_string()) } else { Value::Null },
                "created_at": iso_local(now),
                "next_run_at": if *paused { Value::Null } else { next.map(iso_local).map(Value::String).unwrap_or(Value::Null) },
                "last_run_at": Value::Null,
                "last_status": Value::Null,
                "last_error": Value::Null,
                "last_delivery_error": Value::Null,
                "last_delivery_unverified": Value::Null,
                "last_failure": Value::Null,
                "failure_streak": 0,
                "deliver": deliver,
                "origin": Value::Null,
                "enabled_toolsets": Value::Null,
                "workdir": Value::Null,
            });
            if parsed.kind == "once" && job["repeat"]["times"].is_null() {
                job["repeat"]["times"] = json!(1);
            }
            if !*apply {
                return Ok(format!(
                    "dry run: would create cron job {id} · {name} · {} · next {when}{} · add --apply to write",
                    parsed.display,
                    if *paused { " · paused" } else { "" }
                ));
            }
            doc["jobs"].as_array_mut().ok_or("jobs.json has no jobs array")?.push(job);
            save_doc(&path, &mut doc)?;
            Ok(format!("created cron job {id} · {name} · {} · next {when}", parsed.display))
        }
        Action::Edit { target, schedule, prompt, name, deliver, apply } => {
            let mut doc = load_doc(&path)?;
            let (idx, job) = find_job(&doc, target)?;
            let id = job["id"].as_str().unwrap_or("?").to_string();
            let mut changes: Vec<String> = Vec::new();
            let mut next: Option<Value> = None;
            if let Some(spec) = schedule {
                let parsed = parse_schedule(spec, now)?;
                let nr = next_run_at(&parsed.json, now).map(iso_local);
                changes.push(format!("schedule {} → {}", job_schedule(&job), parsed.display));
                doc["jobs"][idx]["schedule"] = parsed.json;
                doc["jobs"][idx]["schedule_display"] = Value::String(parsed.display);
                next = Some(nr.map(Value::String).unwrap_or(Value::Null));
            }
            if let Some(p) = prompt {
                changes.push("prompt".to_string());
                doc["jobs"][idx]["prompt"] = Value::String(p.clone());
            }
            if let Some(n) = name {
                changes.push(format!("name {} → {n}", job_name(&job)));
                doc["jobs"][idx]["name"] = Value::String(n.clone());
            }
            if let Some(d) = deliver {
                changes.push(format!("deliver → {d}"));
                doc["jobs"][idx]["deliver"] = Value::String(d.clone());
            }
            if let Some(nr) = next {
                doc["jobs"][idx]["next_run_at"] = nr;
            }
            let what = format!("edit {id} · {}", changes.join(" · "));
            if !*apply {
                return Ok(format!("dry run: would {what} · add --apply to write"));
            }
            save_doc(&path, &mut doc)?;
            Ok(format!("updated {what}"))
        }
        Action::Pause { target, reason, apply } => {
            let mut doc = load_doc(&path)?;
            let (idx, job) = find_job(&doc, target)?;
            let id = job["id"].as_str().unwrap_or("?").to_string();
            let from = effective_state(&job);
            if from == "paused" {
                return Ok(format!("{id} · {} is already paused", job_name(&job)));
            }
            if matches!(from.as_str(), "completed" | "error") {
                return Err(format!("cannot pause {id} · {} is {from} (no scheduled runs left)", job_name(&job)));
            }
            let what = format!("pause {id} · {} ({from} → paused)", job_name(&job));
            if !*apply {
                return Ok(format!("dry run: would {what} · add --apply to write"));
            }
            doc["jobs"][idx]["enabled"] = Value::Bool(false);
            doc["jobs"][idx]["state"] = Value::String("paused".to_string());
            doc["jobs"][idx]["paused_at"] = Value::String(iso_local(now));
            doc["jobs"][idx]["paused_reason"] = reason.clone().map(Value::String).unwrap_or(Value::Null);
            save_doc(&path, &mut doc)?;
            let why = reason.as_deref().filter(|r| !r.is_empty()).map(|r| format!(" · reason {r}")).unwrap_or_default();
            Ok(format!("paused {id} · {}{why}", job_name(&job)))
        }
        Action::Resume { target, apply } => {
            let mut doc = load_doc(&path)?;
            let (idx, job) = find_job(&doc, target)?;
            let id = job["id"].as_str().unwrap_or("?").to_string();
            let stored_next = job["next_run_at"].as_str().and_then(parse_iso);
            // Keep an overdue occurrence due (the scheduler decides late/catch-up);
            // only a missing or future instant is recomputed from now.
            let next = match stored_next {
                Some(t) if t <= now => Some(t),
                _ => next_run_at(&job["schedule"], now),
            };
            let when = next.map(iso_local).unwrap_or_else(|| "next tick".to_string());
            let what = format!("resume {id} · {} (paused → scheduled, next {when})", job_name(&job));
            if !*apply {
                return Ok(format!("dry run: would {what} · add --apply to write"));
            }
            doc["jobs"][idx]["enabled"] = Value::Bool(true);
            doc["jobs"][idx]["state"] = Value::String("scheduled".to_string());
            doc["jobs"][idx]["paused_at"] = Value::Null;
            doc["jobs"][idx]["paused_reason"] = Value::Null;
            doc["jobs"][idx]["next_run_at"] = next.map(iso_local).map(Value::String).unwrap_or(Value::Null);
            save_doc(&path, &mut doc)?;
            Ok(format!("resumed {id} · {} · next {when}", job_name(&job)))
        }
        Action::Trigger { target, apply } => {
            let mut doc = load_doc(&path)?;
            let (idx, job) = find_job(&doc, target)?;
            let id = job["id"].as_str().unwrap_or("?").to_string();
            let state = effective_state(&job);
            if matches!(state.as_str(), "completed" | "error") {
                return Err(format!(
                    "cannot trigger {id} · {} is {state} (terminal; resume or create a new one)",
                    job_name(&job)
                ));
            }
            let now_iso = iso_local(now);
            let what = format!("trigger {id} · {} (run on the next scheduler tick)", job_name(&job));
            if !*apply {
                return Ok(format!("dry run: would {what} · add --apply to write"));
            }
            doc["jobs"][idx]["enabled"] = Value::Bool(true);
            doc["jobs"][idx]["state"] = Value::String("scheduled".to_string());
            doc["jobs"][idx]["paused_at"] = Value::Null;
            doc["jobs"][idx]["paused_reason"] = Value::Null;
            doc["jobs"][idx]["next_run_at"] = Value::String(now_iso.clone());
            doc["jobs"][idx]["manual_run_at"] = Value::String(now_iso);
            save_doc(&path, &mut doc)?;
            Ok(format!("triggered {id} · {} · next run now", job_name(&job)))
        }
        Action::Remove { target, apply } => {
            let mut doc = load_doc(&path)?;
            let (idx, job) = find_job(&doc, target)?;
            let id = job["id"].as_str().unwrap_or("?").to_string();
            let what = format!("remove {id} · {}", job_name(&job));
            if !*apply {
                return Ok(format!("dry run: would {what} · add --apply to write"));
            }
            doc["jobs"].as_array_mut().ok_or("jobs.json has no jobs array")?.remove(idx);
            save_doc(&path, &mut doc)?;
            Ok(format!("removed {id} · {}", job_name(&job)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-cron-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn with_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
        let saved = std::env::var_os("LOBOTOMY_HOME");
        // SAFETY: tests hold `ENV_LOCK`; no other thread touches LOBOTOMY_HOME here.
        unsafe { std::env::set_var("LOBOTOMY_HOME", home.join(".lobotomy")) };
        let out = f();
        // SAFETY: see above.
        unsafe {
            match saved {
                Some(v) => std::env::set_var("LOBOTOMY_HOME", v),
                None => std::env::remove_var("LOBOTOMY_HOME"),
            }
        }
        out
    }

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        crate::sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn parses_every_verb() {
        assert_eq!(parse(""), Ok(Action::List { all: false }));
        assert_eq!(parse("list"), Ok(Action::List { all: false }));
        assert_eq!(parse("list --all"), Ok(Action::List { all: true }));
        assert_eq!(parse("show abc"), Ok(Action::Show { target: "abc".to_string() }));
        assert_eq!(
            parse("create \"0 9 * * *\" Daily report --name Daily --deliver local"),
            Ok(Action::Create {
                schedule: "0 9 * * *".to_string(),
                prompt: "Daily report".to_string(),
                name: Some("Daily".to_string()),
                deliver: Some("local".to_string()),
                paused: false,
                apply: false,
            })
        );
        assert_eq!(
            parse("create '15 3 * * 1-5' morning check --apply"),
            Ok(Action::Create {
                schedule: "15 3 * * 1-5".to_string(),
                prompt: "morning check".to_string(),
                name: None,
                deliver: None,
                paused: false,
                apply: true,
            })
        );
        assert_eq!(
            parse("create 30m check disk --apply"),
            Ok(Action::Create {
                schedule: "30m".to_string(),
                prompt: "check disk".to_string(),
                name: None,
                deliver: None,
                paused: false,
                apply: true,
            })
        );
        assert_eq!(
            parse("edit abc --schedule 1h --name x --apply"),
            Ok(Action::Edit {
                target: "abc".to_string(),
                schedule: Some("1h".to_string()),
                prompt: None,
                name: Some("x".to_string()),
                deliver: None,
                apply: true,
            })
        );
        assert_eq!(
            parse("pause abc --reason freeze --apply"),
            Ok(Action::Pause { target: "abc".to_string(), reason: Some("freeze".to_string()), apply: true })
        );
        assert_eq!(parse("resume abc"), Ok(Action::Resume { target: "abc".to_string(), apply: false }));
        assert_eq!(parse("trigger abc --apply"), Ok(Action::Trigger { target: "abc".to_string(), apply: true }));
        assert_eq!(parse("run abc"), Ok(Action::Trigger { target: "abc".to_string(), apply: false }));
        assert_eq!(parse("remove abc --apply"), Ok(Action::Remove { target: "abc".to_string(), apply: true }));
        assert_eq!(parse("rm abc"), Ok(Action::Remove { target: "abc".to_string(), apply: false }));
        assert_eq!(parse("history abc 5"), Ok(Action::History { target: Some("abc".to_string()), limit: 5 }));
        assert_eq!(parse("runs"), Ok(Action::History { target: None, limit: DEFAULT_HISTORY }));
        assert!(parse("bogus").unwrap_err().contains("unknown /cron verb bogus"));
        assert!(parse("history abc 0").unwrap_err().contains("bad /cron history limit"));
        assert!(parse("pause").unwrap_err().contains("usage: /cron pause"));
        assert!(parse("list --bogus").unwrap_err().contains("unknown /cron flag"));
        assert!(parse("edit abc").unwrap_err().contains("usage: /cron edit"));
    }

    #[test]
    fn parses_schedules_and_next_runs() {
        let now = 1_800_000_000i64;
        let s = parse_schedule("30m", now).unwrap();
        assert_eq!(s.kind, "interval");
        assert_eq!(s.json["minutes"], 30);
        assert_eq!(s.display, "every 30m");
        let s = parse_schedule("every 2h", now).unwrap();
        assert_eq!(s.json["minutes"], 120);
        let s = parse_schedule("0 9 * * *", now).unwrap();
        assert_eq!(s.kind, "cron");
        assert_eq!(s.json["expr"], "0 9 * * *");
        let next = next_run_at(&s.json, now).unwrap();
        assert!(next > now && next <= now + 86_400);
        let l = local_at(next);
        assert_eq!((l.hour, l.minute), (9, 0));
        let s = parse_schedule("in 30m", now).unwrap();
        assert_eq!(s.kind, "once");
        assert_eq!(next_run_at(&s.json, now), Some(now + 1800));
        assert!(parse_schedule("garbage", now).is_err());
        assert!(parse_schedule("99 9 * * *", now).is_err());
        // weekdays 09:30 fires only Mon-Fri
        let expr = CronExpr::parse("30 9 * * 1-5").unwrap();
        let t = expr.next_after(now).unwrap();
        let wd = local_at(t).wday;
        assert!((1..=5).contains(&wd), "weekday {wd}");
        assert_eq!((local_at(t).hour, local_at(t).minute), (9, 30));
    }

    #[test]
    fn crud_pause_resume_trigger_history_round_trip() {
        let _lock = lock();
        let home = scratch("crud");
        with_home(&home, || {
            let profile = "default";
            // Empty store lists cleanly.
            let text = run(&home, profile, &parse("").unwrap()).unwrap();
            assert!(text.contains("Routines — no jobs"), "{text}");

            // create is dry-run by default and writes nothing.
            let create = parse("create \"0 9 * * *\" daily digest --name Digest --apply").unwrap();
            let dry = run(&home, profile, &parse("create \"0 9 * * *\" daily digest --name Digest").unwrap()).unwrap();
            assert!(dry.contains("dry run: would create cron job"), "{dry}");
            assert!(!jobs_path(&home, profile).exists(), "dry run must not write jobs.json");

            let created = run(&home, profile, &create).unwrap();
            assert!(created.starts_with("created cron job "), "{created}");
            let id = created.split_whitespace().nth(3).unwrap().to_string();
            assert_eq!(id.len(), 12);
            let doc = load_doc(&jobs_path(&home, profile)).unwrap();
            let job = &doc["jobs"][0];
            assert_eq!(job["id"], id.as_str());
            assert_eq!(job["name"], "Digest");
            assert_eq!(job["schedule"]["expr"], "0 9 * * *");
            assert_eq!(job["enabled"], true);
            assert_eq!(job["state"], "scheduled");
            assert!(job["next_run_at"].as_str().is_some());
            // 0600 on unix
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(jobs_path(&home, profile)).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }

            // list shows it; --all same when active
            let list = run(&home, profile, &parse("").unwrap()).unwrap();
            assert!(list.contains("Digest") && list.contains("0 9 * * *"), "{list}");
            assert!(list.contains("next "), "{list}");

            // show by id and by name
            let show = run(&home, profile, &parse(&format!("show {id}")).unwrap()).unwrap();
            assert!(show.contains("daily digest"), "{show}");
            assert!(show.contains("schedule: 0 9 * * * (cron)"), "{show}");
            let by_name = run(&home, profile, &parse("show digest").unwrap()).unwrap();
            assert!(by_name.contains(&id), "{by_name}");

            // pause dry run then apply
            let dry = run(&home, profile, &parse(&format!("pause {id}")).unwrap()).unwrap();
            assert!(dry.contains("dry run: would pause"), "{dry}");
            assert_eq!(load_doc(&jobs_path(&home, profile)).unwrap()["jobs"][0]["enabled"], true);
            let paused = run(&home, profile, &parse(&format!("pause {id} --reason quiet --apply")).unwrap()).unwrap();
            assert!(paused.starts_with("paused "), "{paused}");
            let doc = load_doc(&jobs_path(&home, profile)).unwrap();
            assert_eq!(doc["jobs"][0]["enabled"], false);
            assert_eq!(doc["jobs"][0]["state"], "paused");
            assert_eq!(doc["jobs"][0]["paused_reason"], "quiet");
            assert!(doc["jobs"][0]["paused_at"].as_str().is_some());
            // paused hidden by default, visible with --all
            assert!(run(&home, profile, &parse("").unwrap()).unwrap().contains("no active jobs"));
            assert!(run(&home, profile, &parse("list --all").unwrap()).unwrap().contains("Digest"));

            // resume recomputes next run
            let resumed = run(&home, profile, &parse(&format!("resume {id} --apply")).unwrap()).unwrap();
            assert!(resumed.starts_with("resumed "), "{resumed}");
            let doc = load_doc(&jobs_path(&home, profile)).unwrap();
            assert_eq!(doc["jobs"][0]["enabled"], true);
            assert_eq!(doc["jobs"][0]["state"], "scheduled");
            assert!(doc["jobs"][0]["paused_at"].is_null());

            // trigger sets next_run_at to now and manual_run_at
            let trig = run(&home, profile, &parse(&format!("trigger {id} --apply")).unwrap()).unwrap();
            assert!(trig.starts_with("triggered "), "{trig}");
            let doc = load_doc(&jobs_path(&home, profile)).unwrap();
            assert!(doc["jobs"][0]["manual_run_at"].as_str().is_some());
            assert!(doc["jobs"][0]["next_run_at"].as_str().is_some());

            // edit updates name/schedule and preserves id
            let edited =
                run(&home, profile, &parse(&format!("edit {id} --name Renamed --schedule 15m --apply")).unwrap())
                    .unwrap();
            assert!(edited.starts_with("updated edit "), "{edited}");
            let doc = load_doc(&jobs_path(&home, profile)).unwrap();
            assert_eq!(doc["jobs"][0]["name"], "Renamed");
            assert_eq!(doc["jobs"][0]["schedule"]["minutes"], 15);

            // history reads executions.db read-only
            let db = executions_path(&home, profile);
            fs::create_dir_all(db.parent().unwrap()).unwrap();
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE executions (
                    id TEXT PRIMARY KEY, job_id TEXT NOT NULL, source TEXT NOT NULL,
                    process_id TEXT NOT NULL, pid INTEGER NOT NULL, status TEXT NOT NULL,
                    claimed_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, error TEXT);
                 INSERT INTO executions (id, job_id, source, process_id, pid, status, claimed_at, finished_at, error)
                 VALUES ('e1', 'x', 'tick', 'p', 1, 'completed', '2026-12-20T07:30:00-06:00', '2026-12-20T07:30:12-06:00', NULL);",
            )
            .unwrap();
            drop(conn);
            let hist = run(&home, profile, &parse("history").unwrap()).unwrap();
            assert!(hist.contains("Run history — 1 run(s)"), "{hist}");
            assert!(hist.contains("completed"), "{hist}");
            assert!(hist.contains("finished 2026-12-20T07:30:12-06:00"), "{hist}");
            let filtered = run(&home, profile, &parse(&format!("history {id}")).unwrap()).unwrap();
            assert!(filtered.contains("no runs recorded"), "{filtered}");

            // remove dry run then apply
            let dry = run(&home, profile, &parse(&format!("remove {id}")).unwrap()).unwrap();
            assert!(dry.contains("dry run: would remove"), "{dry}");
            assert_eq!(load_doc(&jobs_path(&home, profile)).unwrap()["jobs"].as_array().unwrap().len(), 1);
            let removed = run(&home, profile, &parse(&format!("remove {id} --apply")).unwrap()).unwrap();
            assert!(removed.starts_with("removed "), "{removed}");
            assert_eq!(load_doc(&jobs_path(&home, profile)).unwrap()["jobs"].as_array().unwrap().len(), 0);
            assert!(run(&home, profile, &parse(&format!("show {id}")).unwrap()).unwrap_err().contains("no cron job"));
        });
    }

    #[test]
    fn create_paused_and_profile_store_and_unknown_fields_survive() {
        let _lock = lock();
        let home = scratch("profile");
        with_home(&home, || {
            let profile = "alpha";
            // Pre-seed a doc with an unknown field and a job.
            let path = jobs_path(&home, profile);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                r#"{"jobs":[{"id":"aaa111bbb222","name":"Keep","prompt":"p","schedule":{"kind":"interval","minutes":60,"display":"every 60m"},"schedule_display":"every 60m","enabled":true,"state":"scheduled","future_field":{"x":1}}],"updated_at":"2026-01-01T00:00:00-06:00"}"#,
            )
            .unwrap();
            let out = run(&home, profile, &parse("create 1h paused job --paused --apply").unwrap()).unwrap();
            assert!(out.contains("paused"), "{out}");
            let doc = load_doc(&path).unwrap();
            assert_eq!(doc["jobs"].as_array().unwrap().len(), 2);
            assert_eq!(doc["jobs"][0]["future_field"]["x"], 1, "unknown fields survive");
            let new = &doc["jobs"][1];
            assert_eq!(new["enabled"], false);
            assert_eq!(new["state"], "paused");
            assert!(new["paused_at"].as_str().is_some());
            assert!(new["next_run_at"].is_null());
            // pause of a paused job says so
            let paused_id = new["id"].as_str().unwrap().to_string();
            let again = run(&home, profile, &parse(&format!("pause {paused_id}")).unwrap()).unwrap();
            assert!(again.contains("already paused"), "{again}");
            // ambiguous name lists ids
            fs::write(
                &path,
                r#"{"jobs":[{"id":"a1","name":"Dup","schedule":{"kind":"interval","minutes":5,"display":"every 5m"},"enabled":true,"state":"scheduled"},{"id":"a2","name":"Dup","schedule":{"kind":"interval","minutes":5,"display":"every 5m"},"enabled":true,"state":"scheduled"}]}"#,
            )
            .unwrap();
            let err = run(&home, profile, &parse("show Dup").unwrap()).unwrap_err();
            assert!(err.contains("ambiguous") && err.contains("a1") && err.contains("a2"), "{err}");
            // unique id prefix resolves
            assert!(run(&home, profile, &parse("show a1").unwrap()).unwrap().contains("job a1"));
        });
    }
}
