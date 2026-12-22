//! `/spend` — spend report: totals, by model/provider/profile/session, savings,
//! burn and budget.
//!
//! Runs the Rust `spend` CLI (token-spend-rs) with a fixed argv
//! (`spend report --since <window> --json`) and formats the report natively in
//! this module — no Python gateway, no plugin. `SPEND_BIN` overrides the
//! binary; `~/.local/bin/spend` is tried when `spend` is not on PATH. Exit
//! code 3 (budget cap breached) still prints the report and counts as success.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::app::{fmt_cost, fmt_int};

/// Default report window.
pub const DEFAULT_WINDOW: &str = "7d";
/// Usage line for every `/spend` verb.
pub const USAGE: &str = "usage: /spend [<window>|savings [<window>]|report [<window>] [by <dim>]|scan]";
/// Longest a `spend` child may run before it is killed.
pub const CLI_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest stdout kept from a child (bytes).
const MAX_BYTES: usize = 8 << 20;

/// A breakdown dimension the report can be ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dim {
    /// Per model.
    Model,
    /// Per provider.
    Provider,
    /// Per profile.
    Profile,
    /// Per session.
    Session,
    /// Per day.
    Day,
    /// Per source.
    Source,
}

impl Dim {
    /// CLI/JSON key (`model`, `provider`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Dim::Model => "model",
            Dim::Provider => "provider",
            Dim::Profile => "profile",
            Dim::Session => "session",
            Dim::Day => "day",
            Dim::Source => "source",
        }
    }

    /// Parse a dimension name.
    pub fn parse(s: &str) -> Option<Dim> {
        match s {
            "model" => Some(Dim::Model),
            "provider" => Some(Dim::Provider),
            "profile" => Some(Dim::Profile),
            "session" => Some(Dim::Session),
            "day" => Some(Dim::Day),
            "source" => Some(Dim::Source),
            _ => None,
        }
    }
}

/// One parsed `/spend` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/spend [<window>] [by <dim>]` or `/spend report [<window>] [by <dim>]`.
    Report {
        /// Window passed to `spend report --since`.
        since: String,
        /// Dimension to show first, when given.
        by: Option<Dim>,
    },
    /// `/spend savings [<window>]`: the savings section only.
    Savings {
        /// Window passed to `spend report --since`.
        since: String,
    },
    /// `/spend scan`: refresh the spend store, then show the report.
    Scan,
}

/// Parse the text after `/spend`.
pub fn parse(arg: &str) -> Result<Action, String> {
    let tokens: Vec<&str> = arg.split_whitespace().collect();
    if tokens.is_empty() {
        return Ok(Action::Report { since: DEFAULT_WINDOW.to_string(), by: None });
    }
    let mut rest = &tokens[..];
    match rest[0] {
        "scan" => {
            if rest.len() > 1 {
                return Err(format!("usage: /spend scan\n{USAGE}"));
            }
            Ok(Action::Scan)
        }
        "savings" => {
            rest = &rest[1..];
            if rest.is_empty() {
                return Ok(Action::Savings { since: DEFAULT_WINDOW.to_string() });
            }
            if rest.len() == 1 && valid_window(rest[0]) {
                return Ok(Action::Savings { since: rest[0].to_string() });
            }
            Err(format!("usage: /spend savings [<window>]\n{USAGE}"))
        }
        "report" => {
            rest = &rest[1..];
            parse_report_args(rest)
        }
        _ => parse_report_args(rest),
    }
}

fn parse_report_args(tokens: &[&str]) -> Result<Action, String> {
    let mut since = DEFAULT_WINDOW.to_string();
    let mut i = 0usize;
    if let Some(tok) = tokens.first()
        && *tok != "by"
    {
        if !valid_window(tok) {
            return Err(format!("usage: bad window {tok} (use 7d, 30d, 12h or YYYY-MM-DD)\n{USAGE}"));
        }
        since = (*tok).to_string();
        i = 1;
    }
    let by = match &tokens[i..] {
        [] => None,
        ["by", dim] => match Dim::parse(dim) {
            Some(d) => Some(d),
            None => {
                return Err(format!(
                    "usage: unknown spend dimension {dim} (model|provider|profile|session|day|source)\n{USAGE}"
                ));
            }
        },
        _ => return Err(format!("usage: /spend [<window>] [by <dim>]\n{USAGE}")),
    };
    Ok(Action::Report { since, by })
}

/// Windows `spend --since` accepts: `<n>d` (1..=3650), `<n>h` (> 0) or a
/// `YYYY-MM-DD` date.
pub fn valid_window(spec: &str) -> bool {
    let s = spec.trim().to_ascii_lowercase();
    if let Some(n) = s.strip_suffix('d') {
        return n.parse::<f64>().is_ok_and(|d| d > 0.0 && d <= 3650.0);
    }
    if let Some(n) = s.strip_suffix('h') {
        return n.parse::<f64>().is_ok_and(|h| h > 0.0);
    }
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn not_installed(e: &std::io::Error) -> String {
    format!("spend is not installed ({e}) — install token-spend-rs: https://github.com/Lobotomy-Labs/token-spend-rs")
}

/// Run `spend` with fixed argv and return its stdout.
fn run_spend(home: &Path, args: &[&str]) -> Result<String, String> {
    let bin = std::env::var("SPEND_BIN").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "spend".to_string());
    let mut child = match Command::new(&bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let alt = home.join(".local/bin/spend");
            if !alt.is_file() {
                return Err(not_installed(&e));
            }
            Command::new(&alt)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e2| not_installed(&e2))?
        }
        Err(e) => return Err(format!("spend: {e}")),
    };
    let out_pipe = child.stdout.take().ok_or("spend: no stdout pipe")?;
    let err_pipe = child.stderr.take().ok_or("spend: no stderr pipe")?;
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.take(MAX_BYTES as u64 + 1).read_to_end(&mut buf);
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.take(MAX_BYTES as u64 + 1).read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if start.elapsed() > CLI_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("spend {} timed out after {}s", args.join(" "), CLI_TIMEOUT.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("spend: wait: {e}")),
        }
    };
    let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();
    let code = status.code().unwrap_or(-1);
    // Exit 3 = budget cap breached: the report still printed and is the answer.
    if !status.success() && !(code == 3 && !stdout.trim().is_empty()) {
        let msg = if stderr.trim().is_empty() { stdout } else { stderr };
        return Err(format!("spend exited {code}: {}", msg.trim().chars().take(200).collect::<String>()));
    }
    Ok(stdout)
}

fn get_u64(v: &Value, key: &str) -> u64 {
    v[key].as_u64().or_else(|| v[key].as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0)
}

fn get_f64(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or(0.0)
}

fn get_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn pct_of(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

fn money2(v: f64) -> String {
    format!("${v:.2}")
}

/// Fetch the JSON report for `since` and format it.
pub fn report(home: &Path, since: &str, by: Option<Dim>) -> Result<String, String> {
    let v = fetch_report(home, since)?;
    Ok(format_report(&v, by))
}

/// Fetch the JSON report for `since` and format only its savings section.
pub fn savings(home: &Path, since: &str) -> Result<String, String> {
    let v = fetch_report(home, since)?;
    let mut lines = vec![format!(
        "spend savings · since {} · {} .. {}",
        get_str(&v["window"], "since"),
        get_str(&v["window"], "window_start"),
        get_str(&v["window"], "window_end")
    )];
    lines.extend(format_savings(&v["savings"]));
    Ok(lines.join("\n"))
}

/// Refresh the spend store (`spend scan --json --offline`), then show the
/// default report.
pub fn scan(home: &Path) -> Result<String, String> {
    let text = run_spend(home, &["scan", "--json", "--offline"])?;
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("spend scan returned invalid JSON: {e}"))?;
    let mut lines = vec![format!(
        "spend scan · {} records · {} new · {} source(s)",
        fmt_int(get_u64(&v, "records_total")),
        fmt_int(get_u64(&v, "records_written")),
        v["sources"].as_array().map(Vec::len).unwrap_or(0)
    )];
    for s in v["sources"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  {:9} {} · {} record(s) · {}",
            get_str(s, "status"),
            clip(get_str(s, "name"), 24),
            fmt_int(get_u64(s, "records")),
            get_str(s, "note")
        ));
    }
    let rep = report(home, DEFAULT_WINDOW, None)?;
    lines.push(String::new());
    lines.push(rep);
    Ok(lines.join("\n"))
}

fn fetch_report(home: &Path, since: &str) -> Result<Value, String> {
    let text = run_spend(home, &["report", "--since", since, "--json"])?;
    serde_json::from_str(text.trim()).map_err(|e| format!("spend report returned invalid JSON: {e}"))
}

/// Format the full spend report from the JSON `spend report --json` printed.
pub fn format_report(v: &Value, by: Option<Dim>) -> String {
    let window = &v["window"];
    let totals = &v["totals"];
    let mut lines = vec![format!(
        "spend report · since {} · {} .. {}",
        get_str(window, "since"),
        get_str(window, "window_start"),
        get_str(window, "window_end")
    )];
    lines.push(format!(
        "totals · {} records · {} sessions · {} requests · {} messages",
        fmt_int(get_u64(totals, "records")),
        fmt_int(get_u64(totals, "sessions")),
        fmt_int(get_u64(totals, "requests")),
        fmt_int(get_u64(totals, "messages"))
    ));
    lines.push(format!(
        "  tokens {} · in {} · out {} · cache read {} · cache write {} · reasoning {}",
        fmt_int(get_u64(totals, "total_tokens")),
        fmt_int(get_u64(totals, "input")),
        fmt_int(get_u64(totals, "output")),
        fmt_int(get_u64(totals, "cache_read")),
        fmt_int(get_u64(totals, "cache_write")),
        fmt_int(get_u64(totals, "reasoning"))
    ));
    lines.push(format!(
        "  cost {} · metered {} · basis: {}",
        fmt_cost(get_f64(totals, "cost_usd")),
        fmt_cost(get_f64(totals, "metered_usd")),
        get_str(totals, "cost_basis")
    ));
    lines.push(format!(
        "  cache hit {} · {}/request · {} tokens/turn",
        pct_of(get_f64(totals, "cache_hit_rate")),
        fmt_cost(get_f64(totals, "cost_per_request")),
        fmt_int(get_f64(totals, "tokens_per_turn").round() as u64)
    ));

    let order = [
        (Dim::Model, "by_model", "by model"),
        (Dim::Provider, "by_provider", "by provider"),
        (Dim::Profile, "by_profile", "by profile"),
        (Dim::Session, "by_session", "by session"),
        (Dim::Day, "daily", "by day"),
        (Dim::Source, "by_source", "by source"),
    ];
    // The chosen dimension first, then the four core breakdowns; day/source
    // only when explicitly asked for.
    let mut dims: Vec<(Dim, &str, &str)> = Vec::new();
    if let Some(chosen) = by
        && let Some(row) = order.iter().find(|(d, _, _)| *d == chosen)
    {
        dims.push(*row);
    }
    for row in order.iter().take(4) {
        if !dims.iter().any(|(d, _, _)| d == &row.0) {
            dims.push(*row);
        }
    }
    for (dim, key, title) in dims {
        let limit = if by == Some(dim) {
            12
        } else if dim == Dim::Session {
            10
        } else {
            6
        };
        let rows = v[key].as_array().cloned().unwrap_or_default();
        lines.push(title.to_string());
        if rows.is_empty() {
            lines.push("  (none)".to_string());
            continue;
        }
        for r in rows.iter().take(limit) {
            let label = if dim == Dim::Day { get_str(r, "day").to_string() } else { clip(get_str(r, "key"), 30) };
            lines.push(format!(
                "  {:<30} {:>7} req {:>14} tok  {}  {}",
                label,
                fmt_int(get_u64(r, "requests")),
                fmt_int(get_u64(r, "total_tokens")),
                fmt_cost(get_f64(r, "cost_usd")),
                pct_of(get_f64(r, "share"))
            ));
        }
    }

    lines.extend(format_savings(&v["savings"]));
    lines.extend(format_burn(&v["burn"]));
    lines.extend(format_budget(&v["budget"]));
    let subs = &v["subscriptions"];
    if subs.is_object() && get_f64(subs, "monthly_usd") > 0.0 {
        lines.push(format!(
            "subscriptions · {} active · monthly {} · window {} · total cost of ownership {}",
            subs["active"].as_array().map(Vec::len).unwrap_or(0),
            money2(get_f64(subs, "monthly_usd")),
            money2(get_f64(subs, "window_usd")),
            fmt_cost(get_f64(subs, "total_cost_of_ownership_usd"))
        ));
    }
    lines.join("\n")
}

fn format_savings(s: &Value) -> Vec<String> {
    let mut lines = vec![format!(
        "savings · {} tokens in window · {:.1}% of prompt avoided · {} est at {}/M",
        fmt_int(get_u64(s, "total_window")),
        get_f64(s, "pct_prompt_avoided") * 100.0,
        fmt_cost(get_f64(s, "usd_saved_window")),
        format!("{:.4}", get_f64(s, "rate_per_million_usd"))
    )];
    lines.push(format!(
        "  today {} · 7d {} · 30d {} · all-time {}",
        fmt_int(get_u64(s, "total_today")),
        fmt_int(get_u64(s, "total_7d")),
        fmt_int(get_u64(s, "total_30d")),
        fmt_int(get_u64(s, "total_all_time"))
    ));
    for src in s["sources"].as_array().into_iter().flatten() {
        let status = get_str(src, "status");
        let state = if status == "none" { "none · not counted".to_string() } else { status.to_string() };
        lines.push(format!(
            "  {:<10} {:<40} {:>14} all-time  {}  {}",
            clip(get_str(src, "source"), 10),
            clip(get_str(src, "label"), 40),
            fmt_int(get_u64(src, "all_time")),
            fmt_cost(get_f64(src, "usd_all_time")),
            state
        ));
    }
    lines
}

fn format_burn(b: &Value) -> Vec<String> {
    vec![format!(
        "burn · today {} · {} tokens · 7-day avg {}/day · month-to-date {} · projected month {}",
        fmt_cost(get_f64(b, "today_usd")),
        fmt_int(get_u64(b, "today_tokens")),
        fmt_cost(get_f64(b, "avg7_usd_per_day")),
        fmt_cost(get_f64(b, "month_to_date_usd")),
        fmt_cost(get_f64(b, "projected_month_usd"))
    )]
}

fn format_budget(b: &Value) -> Vec<String> {
    let mut lines = vec![format!(
        "budget · daily {} ({}) · monthly {} ({}) · warn at {:.0}%",
        money2(get_f64(b, "daily_usd")),
        get_str(b, "daily_status"),
        money2(get_f64(b, "monthly_usd")),
        get_str(b, "monthly_status"),
        get_f64(b, "warn_pct")
    )];
    for a in b["alerts"].as_array().into_iter().flatten() {
        if let Some(text) = a.as_str() {
            lines.push(format!("  alert: {text}"));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-spend-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const FIXTURE: &str = r#"{
      "window": {"since": "7d", "window_start": "2026-12-13", "window_end": "2026-12-20", "days": 7.0},
      "totals": {"records": 1291, "sessions": 1291, "requests": 35975, "messages": 76643,
        "input": 473960527, "output": 19319292, "cache_read": 3829072866, "cache_write": 15245638,
        "reasoning": 8704753, "total_tokens": 4337598323, "cost_usd": 67.952186, "metered_usd": 67.952186,
        "cost_basis": "535 record(s) priced from recorded cost, 387 from the price table, 369 unpriced",
        "cache_hit_rate": 0.8867, "cost_per_request": 0.001889, "tokens_per_turn": 56594.84},
      "by_model": [{"key": "model-a", "requests": 20000, "total_tokens": 3000000000, "cost_usd": 40.0, "share": 0.69}],
      "by_provider": [{"key": "deepseek", "requests": 20000, "total_tokens": 3000000000, "cost_usd": 40.0, "share": 0.69}],
      "by_profile": [{"key": "default", "requests": 35975, "total_tokens": 4337598323, "cost_usd": 67.95, "share": 1.0}],
      "by_session": [{"key": "s-1", "requests": 900, "total_tokens": 9000000, "cost_usd": 1.25, "share": 0.02}],
      "savings": {"total_today": 8253117, "total_7d": 74131311, "total_30d": 74194613,
        "total_all_time": 77325351, "total_window": 74131311, "pct_prompt_avoided": 0.0168,
        "usd_saved_window": 1.0499, "usd_saved_all_time": 1.0952, "rate_per_million_usd": 0.0142,
        "sources": [
          {"source": "rtk", "label": "RTK command output compression", "status": "ok", "all_time": 74124659, "usd_all_time": 1.0498},
          {"source": "imgrid", "label": "imgrid (image grid / text-in-image)", "status": "none", "all_time": 0, "usd_all_time": 0.0}
        ]},
      "burn": {"today_usd": 8.7339, "today_tokens": 921963527, "avg7_usd_per_day": 9.7074,
        "month_to_date_usd": 67.9521, "projected_month_usd": 300.9311},
      "budget": {"daily_usd": 10.0, "monthly_usd": 100.0, "warn_pct": 80.0,
        "daily_status": "warn", "monthly_status": "warn",
        "alerts": ["WARN daily: today $8.73 is 87% of cap $10.00"]},
      "subscriptions": {"monthly_usd": 79.99, "window_usd": 18.4086, "total_cost_of_ownership_usd": 86.3608,
        "active": [{"name": "Lobotomy Pro"}]}
    }"#;

    #[test]
    fn parses_every_verb() {
        assert_eq!(parse("").unwrap(), Action::Report { since: "7d".to_string(), by: None });
        assert_eq!(parse("  30d ").unwrap(), Action::Report { since: "30d".to_string(), by: None });
        assert_eq!(
            parse("report 12h by provider").unwrap(),
            Action::Report { since: "12h".to_string(), by: Some(Dim::Provider) }
        );
        assert_eq!(parse("by session").unwrap(), Action::Report { since: "7d".to_string(), by: Some(Dim::Session) });
        assert_eq!(parse("2026-12-01").unwrap(), Action::Report { since: "2026-12-01".to_string(), by: None });
        assert_eq!(parse("savings").unwrap(), Action::Savings { since: "7d".to_string() });
        assert_eq!(parse("savings 30d").unwrap(), Action::Savings { since: "30d".to_string() });
        assert_eq!(parse("scan").unwrap(), Action::Scan);
        assert!(parse("bogus").unwrap_err().contains("bad window bogus"));
        assert!(parse("0d").unwrap_err().contains("bad window"));
        assert!(parse("7d by colour").unwrap_err().contains("unknown spend dimension colour"));
        assert!(parse("savings 7d extra").unwrap_err().contains("usage: /spend savings"));
        assert!(parse("scan now").unwrap_err().contains("usage: /spend scan"));
        assert!(parse("7d extra").unwrap_err().contains("usage: /spend [<window>]"));
    }

    #[test]
    fn formats_every_section() {
        let v: Value = serde_json::from_str(FIXTURE).unwrap();
        let text = format_report(&v, None);
        assert!(text.contains("spend report · since 7d · 2026-12-13 .. 2026-12-20"), "{text}");
        assert!(text.contains("totals · 1,291 records · 1,291 sessions · 35,975 requests · 76,643 messages"), "{text}");
        assert!(text.contains("tokens 4,337,598,323 · in 473,960,527 · out 19,319,292"), "{text}");
        assert!(text.contains("cost $67.9522 · metered $67.9522 · basis: 535 record(s) priced"), "{text}");
        assert!(text.contains("cache hit 89% · $0.0019/request · 56,595 tokens/turn"), "{text}");
        assert!(text.contains("by model\n  model-a"), "{text}");
        assert!(text.contains("by provider\n  deepseek"), "{text}");
        assert!(text.contains("by profile\n  default"), "{text}");
        assert!(text.contains("by session\n  s-1"), "{text}");
        assert!(
            text.contains("74,131,311 tokens in window · 1.7% of prompt avoided · $1.0499 est at 0.0142/M"),
            "{text}"
        );
        assert!(text.contains("RTK command output compression"), "{text}");
        assert!(text.contains("none · not counted"), "{text}");
        assert!(text.contains("burn · today $8.7339 · 921,963,527 tokens · 7-day avg $9.7074/day"), "{text}");
        assert!(text.contains("projected month $300.9311"), "{text}");
        assert!(text.contains("budget · daily $10.00 (warn) · monthly $100.00 (warn) · warn at 80%"), "{text}");
        assert!(text.contains("alert: WARN daily: today $8.73 is 87% of cap $10.00"), "{text}");
        assert!(text.contains("subscriptions · 1 active · monthly $79.99"), "{text}");

        // `by provider` puts that breakdown first, then the four core ones.
        let by = format_report(&v, Some(Dim::Provider));
        let pp = by.find("by provider").unwrap();
        let pm = by.find("by model").unwrap();
        assert!(pp < pm, "chosen dimension first:\n{by}");
    }

    #[test]
    fn runs_the_spend_cli_and_surfaces_errors() {
        let _lock = crate::sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("cli");
        let bin = home.join("fake-spend.sh");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  report) printf '%s' '{}' ;;\n  scan) printf '%s' '{{\"records_total\":3,\"records_written\":1,\"sources\":[{{\"name\":\"lobotomy-state\",\"status\":\"ok\",\"records\":3,\"note\":\"1 db\"}}]}}' ;;\n  *) echo bad >&2; exit 2 ;;\nesac\n",
                FIXTURE.replace('\'', "'\\''")
            ),
        )
        .unwrap();
        #[cfg(windows)]
        let bin = {
            let json = home.join("report.json");
            std::fs::write(&json, FIXTURE).unwrap();
            let scan = home.join("scan.json");
            std::fs::write(&scan, r#"{"records_total":3,"records_written":1,"sources":[{"name":"lobotomy-state","status":"ok","records":3,"note":"1 db"}]}"#).unwrap();
            let cmd = home.join("fake-spend.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\nif \"%1\"==\"report\" (type \"{}\" & exit /b 0)\r\nif \"%1\"==\"scan\" (type \"{}\" & exit /b 0)\r\necho bad 1>&2\r\nexit /b 2\r\n",
                    json.display(),
                    scan.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }
        unsafe { std::env::set_var("SPEND_BIN", &bin) };

        let text = report(&home, "7d", None).unwrap();
        assert!(text.contains("spend report · since 7d"), "{text}");
        let sav = savings(&home, "7d").unwrap();
        assert!(sav.contains("spend savings · since 7d"), "{sav}");
        assert!(sav.contains("74,131,311 tokens in window"), "{sav}");
        let scanned = scan(&home).unwrap();
        assert!(scanned.contains("spend scan · 3 records · 1 new · 1 source(s)"), "{scanned}");
        assert!(scanned.contains("lobotomy-state"), "{scanned}");
        assert!(scanned.contains("spend report · since 7d"), "{scanned}");

        // A budget breach (exit 3) with a report on stdout still counts.
        let breach = home.join("breach-spend.sh");
        std::fs::write(&breach, format!("#!/bin/sh\nprintf '%s' '{}'\nexit 3\n", FIXTURE.replace('\'', "'\\''")))
            .unwrap();
        #[cfg(windows)]
        let breach = {
            let cmd = home.join("breach-spend.cmd");
            let json = home.join("report.json");
            std::fs::write(&cmd, format!("@type \"{}\"\r\n@exit /b 3\r\n", json.display())).unwrap();
            cmd
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&breach).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&breach, perms).unwrap();
        }
        unsafe { std::env::set_var("SPEND_BIN", &breach) };
        assert!(report(&home, "7d", None).unwrap().contains("budget · daily $10.00 (warn)"));

        // Non-zero exit without a report is an error, not a silent empty block.
        let broken = home.join("broken-spend.sh");
        std::fs::write(&broken, "#!/bin/sh\necho 'store unreadable' >&2\nexit 1\n").unwrap();
        #[cfg(windows)]
        let broken = {
            let cmd = home.join("broken-spend.cmd");
            std::fs::write(&cmd, "@echo store unreadable 1>&2\r\n@exit /b 1\r\n").unwrap();
            cmd
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&broken).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&broken, perms).unwrap();
        }
        unsafe { std::env::set_var("SPEND_BIN", &broken) };
        let err = report(&home, "7d", None).unwrap_err();
        assert!(err.contains("spend exited 1") && err.contains("store unreadable"), "{err}");

        // Missing binary names the install source.
        unsafe { std::env::set_var("SPEND_BIN", "/nonexistent/spend-does-not-exist") };
        let err = report(&home, "7d", None).unwrap_err();
        assert!(err.contains("spend is not installed"), "{err}");
        unsafe { std::env::remove_var("SPEND_BIN") };
        let _ = std::fs::remove_dir_all(&home);
    }
}
