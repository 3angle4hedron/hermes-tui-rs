//! PTY test: drive the real `lobotomy-tui` binary in a pseudo-terminal (via
//! `script`) against the Rust fake engine and prove the new `/approve` and
//! `/reasoning` commands render their help, list a pending card, resolve it and
//! toggle reasoning, then quit cleanly.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lobotomy-tui-pty-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    let mut param = String::new();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            // Cursor-forward (CSI n C) skips characters and a cursor jump
                            // (CSI r;c H, CSI n G) lands on a new cell: keep a space at
                            // each boundary so redrawn cells never glue two words together.
                            if ch == 'C' {
                                let n = param.parse::<usize>().unwrap_or(1).clamp(1, 200);
                                out.push_str(&" ".repeat(n));
                            } else if matches!(ch, 'H' | 'f' | 'G' | 'd') {
                                out.push(' ');
                            }
                            break;
                        }
                        param.push(ch);
                    }
                }
                Some(']') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ch == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

fn flat(s: &str) -> String {
    strip_ansi(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn script_available() -> bool {
    Command::new("script")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Feed one line (Enter is `\r`, what a real terminal sends) and let the UI
/// paint the next frame.
fn send(stdin: &mut impl Write, text: &str, pause: Duration) {
    let _ = stdin.write_all(format!("{text}\r").as_bytes());
    let _ = stdin.flush();
    thread::sleep(pause);
}

#[test]
fn pty_approve_and_reasoning_commands() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("commands");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        // The fake demo engine emits reasoning, an approval and a clarify card.
        send(&mut stdin, "trigger events", Duration::from_millis(1800));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/approve", Duration::from_millis(700));
        send(&mut stdin, "/approve once", Duration::from_millis(1800));
        send(&mut stdin, "/reasoning off", Duration::from_millis(700));
        send(&mut stdin, "/reasoning", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    // The cards for the streamed reasoning / approval / clarify events rendered.
    assert!(seen.contains("thinking › checking the workspace"), "reasoning block rendered:\n{seen}");
    assert!(seen.contains("approval: req-demo"), "approval card rendered:\n{seen}");
    assert!(seen.contains("clarify: q-demo"), "clarify card rendered:\n{seen}");
    assert!(seen.contains("Which branch?"), "clarify question rendered:\n{seen}");
    // /help lists both new commands.
    assert!(seen.contains("/approve [once|session|always|deny|<answer>]"), "help lists /approve:\n{seen}");
    assert!(seen.contains("/reasoning [on|off]"), "help lists /reasoning:\n{seen}");
    // /approve lists the pending card; /approve once answers it and sends the decision.
    assert!(seen.contains("pending approval req-demo"), "/approve lists the pending card:\n{seen}");
    assert!(seen.contains("approval req-demo: once — continue"), "decision sent on the session:\n{seen}");
    // /reasoning off hides it and /reasoning reports the state (the report
    // line ends with the toggle hint; diffed frames rewrite only changed cells).
    assert!(seen.contains("reasoning → hidden"), "/reasoning off acknowledged:\n{seen}");
    assert!(seen.contains("/reasoning on|off toggles"), "/reasoning reports the state:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

/// Create the minimal session store the `/sessions` branch/undo/search verbs
/// read: one parent session with two messages (user + assistant).
fn seed_state_db(home: &Path) {
    let db = home.join(".lobotomy").join("state.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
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
            display_kind TEXT, display_metadata TEXT, message_uid TEXT);
         INSERT INTO sessions (id, source, model, started_at, title, last_activity_at, message_count)
            VALUES ('s1', 'cli', 'm', 100.0, 'Parent chat', 100.0, 2);
         INSERT INTO messages (session_id, role, content, timestamp) VALUES
            ('s1', 'user', 'first question', 101.0), ('s1', 'assistant', 'first answer', 102.0);",
    )
    .unwrap();
}

#[test]
fn pty_sessions_commands() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("sessions");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    seed_state_db(&home);
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/sessions list 5", Duration::from_millis(900));
        send(&mut stdin, "/sessions search first", Duration::from_millis(700));
        send(&mut stdin, "/sessions resume s1", Duration::from_millis(700));
        send(&mut stdin, "/sessions rename s1 Renamed chat", Duration::from_millis(900));
        send(&mut stdin, "/sessions branch try-one", Duration::from_millis(700));
        send(&mut stdin, "/sessions undo 1", Duration::from_millis(700));
        send(&mut stdin, "/sessions export s1 jsonl -", Duration::from_millis(900));
        send(&mut stdin, "/sessions delete s1", Duration::from_millis(900));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(seen.contains("/sessions [list|search <q>"), "help lists /sessions:\n{seen}");
    assert!(seen.contains("Demo session"), "/sessions list shows the CLI list:\n{seen}");
    assert!(seen.contains("sessions matching \"first\""), "/sessions search finds the title:\n{seen}");
    assert!(seen.contains("Parent chat"), "search row shows the title:\n{seen}");
    assert!(seen.contains("resumes session s1"), "/sessions resume sets the target:\n{seen}");
    assert!(seen.contains("renamed to: Renamedchat") || seen.contains("Renamed chat"), "/sessions rename:\n{seen}");
    assert!(seen.contains("branched") && seen.contains("message(s)"), "/sessions branch creates the child:\n{seen}");
    assert!(seen.contains("try-one"), "branch title shown:\n{seen}");
    assert!(seen.contains("undid 1 turn(s)"), "/sessions undo rewinds a turn:\n{seen}");
    assert!(seen.contains("first question"), "undo preview names the removed turn:\n{seen}");
    assert!(
        seen.contains("Exported 1 session to -") || seen.contains("Exported 1"),
        "/sessions export runs the CLI:\n{seen}"
    );
    assert!(seen.contains("Deleted"), "/sessions delete runs the CLI:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_mode_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("mode");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/mode", Duration::from_millis(700));
        send(&mut stdin, "/mode plan", Duration::from_millis(700));
        send(&mut stdin, "/mode", Duration::from_millis(700));
        send(&mut stdin, "/mode bogus", Duration::from_millis(700));
        send(&mut stdin, "/mode chat", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(seen.contains("/mode [chat|plan|build|auto]"), "help lists /mode:\n{seen}");
    assert!(seen.contains("agent mode: build"), "/mode shows the current mode:\n{seen}");
    assert!(seen.contains("agent mode → plan"), "/mode plan sets the mode:\n{seen}");
    assert!(seen.contains("Read-only research and planning"), "mode description shown:\n{seen}");
    assert!(seen.contains("usage: /mode [chat|plan|build|auto]"), "bad mode rejected:\n{seen}");
    assert!(seen.contains("agent mode → chat"), "/mode chat sets chat mode:\n{seen}");
    assert!(seen.contains("mode chat") || seen.contains("mode build"), "header/status shows the mode:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_style_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("style");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/style", Duration::from_millis(700));
        send(&mut stdin, "/style concise", Duration::from_millis(700));
        send(&mut stdin, "/style", Duration::from_millis(700));
        send(&mut stdin, "/style custom terse no emoji", Duration::from_millis(700));
        send(&mut stdin, "/style bogus", Duration::from_millis(700));
        send(&mut stdin, "/style -", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(seen.contains("/style [concise|balanced|creative"), "help lists /style:\n{seen}");
    assert!(seen.contains("writing style → concise"), "/style concise sets the style:\n{seen}");
    assert!(seen.contains("Short, direct answers"), "style hint shown:\n{seen}");
    assert!(seen.contains("writing style → custom"), "/style custom sets custom text:\n{seen}");
    assert!(seen.contains("usage: /style [concise|balanced"), "bad style rejected:\n{seen}");
    assert!(seen.contains("writing style → balanced"), "/style - resets to balanced:\n{seen}");
    assert!(
        seen.contains("style concise") || seen.contains("style balanced"),
        "header/status shows the style:\n{seen}"
    );
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_usage_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("usage");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    // A small session store so the command center has real numbers to report.
    let db = home.join(".lobotomy").join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY, source TEXT, model TEXT, started_at REAL NOT NULL, title TEXT,
            last_activity_at REAL, message_count INTEGER DEFAULT 0, tool_call_count INTEGER DEFAULT 0,
            input_tokens INTEGER DEFAULT 0, output_tokens INTEGER DEFAULT 0,
            cache_read_tokens INTEGER DEFAULT 0, cache_write_tokens INTEGER DEFAULT 0,
            reasoning_tokens INTEGER DEFAULT 0, estimated_cost_usd REAL, actual_cost_usd REAL,
            hidden INTEGER DEFAULT 0);
         INSERT INTO sessions (id, source, model, started_at, title, last_activity_at,
            message_count, tool_call_count, input_tokens, output_tokens, estimated_cost_usd)
            VALUES ('s-pty', 'cli', 'model-a', CAST(strftime('%s', 'now') AS REAL), 'pty chat',
                    CAST(strftime('%s', 'now') AS REAL), 3, 1, 1200, 300, 0.05);",
    )
    .unwrap();
    drop(conn);

    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 40 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/usage", Duration::from_millis(700));
        send(&mut stdin, "/usage analytics 7", Duration::from_millis(700));
        send(&mut stdin, "/usage insights 7", Duration::from_millis(700));
        send(&mut stdin, "/usage pause maintenance", Duration::from_millis(700));
        send(&mut stdin, "/usage", Duration::from_millis(700));
        send(&mut stdin, "/usage resume", Duration::from_millis(700));
        send(&mut stdin, "/usage bogus", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(
        seen.contains("/usage [overview|analytics [days]|insights [days]|pause [reason]|resume]"),
        "help lists /usage:\n{seen}"
    );
    assert!(seen.contains("command center · profile default · ready"), "/usage shows the overview:\n{seen}");
    assert!(seen.contains("pause: off"), "overview reports the pause state:\n{seen}");
    assert!(
        seen.contains("usage (30d): 1 session(s) · 3 messages · 1,500 tokens"),
        "overview shows stored usage:\n{seen}"
    );
    assert!(
        seen.contains("usage analytics · profile default · last 7 days"),
        "/usage analytics prints totals:\n{seen}"
    );
    assert!(seen.contains("tokens 1,500"), "analytics shows the token total:\n{seen}");
    assert!(seen.contains("top model model-a · 100% of tokens"), "/usage insights names the top model:\n{seen}");
    assert!(seen.contains("pause engaged"), "/usage pause engages:\n{seen}");
    assert!(seen.contains("pause: ENGAGED"), "overview shows the engaged pause:\n{seen}");
    assert!(seen.contains("reason \"maintenance\""), "overview shows the pause reason:\n{seen}");
    assert!(seen.contains("pause lifted"), "/usage resume lifts the pause:\n{seen}");
    assert!(seen.contains("unknown /usage verb bogus"), "bad verb rejected:\n{seen}");
    assert!(!home.join(".lobotomy").join("ESTOP").exists(), "resume removed the ESTOP sentinel");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_spend_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("spend");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    // A fake `spend` binary serving the JSON report the real CLI prints.
    let bin = dir.join("fake-spend.sh");
    let report = r#"{"window":{"since":"7d","window_start":"2026-12-13","window_end":"2026-12-20"},
        "totals":{"records":2,"sessions":2,"requests":10,"messages":20,"total_tokens":1500,
          "cost_usd":0.25,"metered_usd":0.25,"cost_basis":"2 priced","cache_hit_rate":0.5,
          "cost_per_request":0.025,"tokens_per_turn":75},
        "by_model":[{"key":"model-a","requests":10,"total_tokens":1500,"cost_usd":0.25,"share":1.0}],
        "by_provider":[{"key":"deepseek","requests":10,"total_tokens":1500,"cost_usd":0.25,"share":1.0}],
        "by_profile":[{"key":"default","requests":10,"total_tokens":1500,"cost_usd":0.25,"share":1.0}],
        "by_session":[{"key":"s1","requests":10,"total_tokens":1500,"cost_usd":0.25,"share":1.0}],
        "savings":{"total_window":500,"pct_prompt_avoided":0.05,"usd_saved_window":0.01,
          "rate_per_million_usd":0.02,"total_today":500,"total_7d":500,"total_30d":500,
          "total_all_time":500,"sources":[]},
        "burn":{"today_usd":0.1,"today_tokens":500,"avg7_usd_per_day":0.2,
          "month_to_date_usd":0.25,"projected_month_usd":6.0},
        "budget":{"daily_usd":10.0,"monthly_usd":100.0,"warn_pct":80.0,
          "daily_status":"ok","monthly_status":"ok","alerts":[]}}"#;
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  report) printf '%s' '{}' ;;\n  scan) printf '%s' '{{\"records_total\":2,\"records_written\":1,\"sources\":[]}}' ;;\n  *) echo bad >&2; exit 2 ;;\nesac\n",
            report.replace('\'', "'\\''")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).unwrap();
    }

    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 50 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("SPEND_BIN", &bin)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/spend", Duration::from_millis(700));
        send(&mut stdin, "/spend savings 7d", Duration::from_millis(700));
        send(&mut stdin, "/spend scan", Duration::from_millis(700));
        send(&mut stdin, "/spend bogus", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(
        seen.contains("/spend [<window>|savings [<window>]|report [<window>] [by <dim>]|scan]"),
        "help lists /spend:\n{seen}"
    );
    assert!(seen.contains("spend report · since 7d"), "/spend shows the report:\n{seen}");
    assert!(seen.contains("totals · 2 records · 2 sessions · 10 requests"), "report totals:\n{seen}");
    assert!(seen.contains("by model model-a"), "report by model:\n{seen}");
    assert!(seen.contains("by provider deepseek"), "report by provider:\n{seen}");
    assert!(seen.contains("by profile default"), "report by profile:\n{seen}");
    assert!(seen.contains("by session s1"), "report by session:\n{seen}");
    assert!(seen.contains("savings · 500 tokens in window"), "report savings:\n{seen}");
    assert!(seen.contains("burn · today $0.1000"), "report burn:\n{seen}");
    assert!(seen.contains("budget · daily $10.00 (ok)"), "report budget:\n{seen}");
    assert!(seen.contains("spend savings ·"), "/spend savings prints the savings section:\n{seen}");
    assert!(seen.contains("spend scan · 2 records · 1 new"), "/spend scan refreshes the store:\n{seen}");
    assert!(seen.contains("bad window bogus"), "bad window rejected:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_starmap_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("starmap");
    let home = dir.join("home");
    let lobotomy = home.join(".lobotomy");
    fs::create_dir_all(lobotomy.join("memories")).unwrap();
    fs::create_dir_all(lobotomy.join("profiles").join("alpha").join("memories")).unwrap();
    fs::create_dir_all(lobotomy.join("profiles").join("alpha").join("skills").join("alpha-skill")).unwrap();
    fs::create_dir_all(home.join(".agents").join("skills").join("cat").join("rust-skill")).unwrap();
    fs::create_dir_all(home.join(".agents").join("skills").join("cat").join("other")).unwrap();
    fs::write(lobotomy.join("config.yaml"), "model:\n  provider: sable\n  default: model-x\n").unwrap();
    fs::write(lobotomy.join("profile.yaml"), "description: 'Default profile'\n").unwrap();
    fs::write(
        lobotomy.join("memories").join("MEMORY.md"),
        "rust toolchain lives under ~/.local\n§\nsecond memory note\n",
    )
    .unwrap();
    fs::write(lobotomy.join("profiles").join("alpha").join("config.yaml"), "model:\n  default: alpha-model\n").unwrap();
    fs::write(lobotomy.join("profiles").join("alpha").join("profile.yaml"), "description: 'Alpha agent'\n").unwrap();
    fs::write(
        lobotomy.join("profiles").join("alpha").join("memories").join("MEMORY.md"),
        "alpha remembers rust builds\n",
    )
    .unwrap();
    fs::write(
        lobotomy.join("profiles").join("alpha").join("skills").join("alpha-skill").join("SKILL.md"),
        "---\nname: alpha-skill\ndescription: Alpha local skill\n---\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        home.join(".agents").join("skills").join("cat").join("rust-skill").join("SKILL.md"),
        "---\nname: rust-skill\ndescription: Rust helper\nrelated_skills: [other]\n---\n# Rust\n",
    )
    .unwrap();
    fs::write(
        home.join(".agents").join("skills").join("cat").join("other").join("SKILL.md"),
        "---\nname: other\ndescription: Other skill\n---\n# Other\n",
    )
    .unwrap();

    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 50 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/starmap", Duration::from_millis(700));
        send(&mut stdin, "/starmap agents", Duration::from_millis(700));
        send(&mut stdin, "/starmap skills rust", Duration::from_millis(700));
        send(&mut stdin, "/starmap memory", Duration::from_millis(700));
        send(&mut stdin, "/starmap links", Duration::from_millis(700));
        send(&mut stdin, "/starmap bogus", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(seen.contains("/starmap [all|agents|skills|memory|links] [query]"), "help lists /starmap:\n{seen}");
    assert!(
        seen.contains("starmap · 2 agents · 3 skills · 3 memory notes"),
        "/starmap prints the graph totals:\n{seen}"
    );
    assert!(seen.contains("legend · A agent · * skill · m memory · . link"), "map legend:\n{seen}");
    assert!(seen.contains("clusters · cat (2)"), "clusters:\n{seen}");
    assert!(
        seen.contains("agent default · 2 skills · 2 memory · Default profile · model-x via sable"),
        "/starmap agents lists default:\n{seen}"
    );
    assert!(
        seen.contains("agent alpha · 1 skills · 1 memory · Alpha agent · alpha-model"),
        "/starmap agents lists alpha:\n{seen}"
    );
    assert!(seen.contains("filter \"rust\" · 3 matching node(s)"), "/starmap filter:\n{seen}");
    assert!(seen.contains("skill rust-skill · Rust helper"), "/starmap skills shows match:\n{seen}");
    assert!(seen.contains("memory default · rust toolchain lives under"), "/starmap memory:\n{seen}");
    assert!(seen.contains("memory alpha · alpha remembers rust builds"), "/starmap memory alpha:\n{seen}");
    assert!(seen.contains("agent → skill default ─ rust-skill"), "/starmap links agent edge:\n{seen}");
    assert!(seen.contains("skill ─ skill other ─ rust-skill"), "/starmap links related edge:\n{seen}");
    assert!(seen.contains("unknown /starmap view bogus"), "bad view rejected:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_import_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("import");
    let home = dir.join("home");
    fs::create_dir_all(home.join(".lobotomy").join("profiles").join("default")).unwrap();
    let db = home.join(".lobotomy").join("state.db");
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
    drop(conn);
    let agent_log = home.join(".claude").join("projects").join("proj").join("s1.jsonl");
    fs::create_dir_all(agent_log.parent().unwrap()).unwrap();
    fs::write(
        &agent_log,
        concat!(
            "{\"type\":\"summary\",\"summary\":\"Pricing review\"}\n",
            "{\"type\":\"user\",\"cwd\":\"/tmp/proj\",\"sessionId\":\"c1\",\"message\":{\"role\":\"user\",\"content\":\"How should we price it?\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Start with value.\"}]}}\n",
        ),
    )
    .unwrap();
    let codex_log = home.join(".codex").join("sessions").join("2026").join("rollout-x.jsonl");
    fs::create_dir_all(codex_log.parent().unwrap()).unwrap();
    fs::write(
        &codex_log,
        concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/x\",\"id\":\"x1\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Fix the build\"}]}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done.\"}]}}\n",
        ),
    )
    .unwrap();
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/import", Duration::from_millis(900));
        send(&mut stdin, "/import list codex", Duration::from_millis(900));
        send(&mut stdin, "/import preview 1", Duration::from_millis(900));
        send(&mut stdin, "/import --apply 1", Duration::from_millis(900));
        send(&mut stdin, "/import --apply 1", Duration::from_millis(900));
        send(&mut stdin, "/import --apply 99", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(
        seen.contains("/import [list [agent|codex] [limit]|preview <n>|<n>|--apply <n>"),
        "help lists /import:\n{seen}"
    );
    assert!(seen.contains("Foreign sessions (newest first)"), "/import lists foreign sessions:\n{seen}");
    assert!(seen.contains("Agent CLI") && seen.contains("Codex CLI"), "both sources listed:\n{seen}");
    assert!(seen.contains("Fix the build"), "codex session listed:\n{seen}");
    assert!(seen.contains("dry run"), "/import preview is a dry run:\n{seen}");
    assert!(seen.contains("How should we price it?"), "preview shows messages:\n{seen}");
    assert!(seen.contains("continue with /sessions resume"), "/import --apply writes:\n{seen}");
    assert!(seen.contains("Imported from Agent CLI: How should we price it?"), "imported title shown:\n{seen}");
    assert!(seen.contains("already imported"), "re-import is recognised:\n{seen}");
    assert!(seen.contains("no foreign session 99"), "bad index rejected:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_cron_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("cron");
    let home = dir.join("home");
    let cron = home.join(".lobotomy").join("cron");
    fs::create_dir_all(&cron).unwrap();
    let conn = rusqlite::Connection::open(cron.join("executions.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE executions (
            id TEXT PRIMARY KEY, job_id TEXT NOT NULL, source TEXT NOT NULL,
            process_id TEXT NOT NULL, pid INTEGER NOT NULL, status TEXT NOT NULL,
            claimed_at TEXT NOT NULL, started_at TEXT, finished_at TEXT, error TEXT);
         INSERT INTO executions (id, job_id, source, process_id, pid, status, claimed_at, finished_at, error)
         VALUES ('e1', 'seed-job', 'tick', 'p', 1, 'completed', '2026-12-20T07:30:00-06:00', '2026-12-20T07:30:12-06:00', NULL);",
    )
    .unwrap();
    drop(conn);
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/cron", Duration::from_millis(700));
        send(&mut stdin, "/cron history", Duration::from_millis(800));
        send(&mut stdin, "/cron create \"0 9 * * *\" daily digest --name Digest", Duration::from_millis(800));
        send(&mut stdin, "/cron create \"0 9 * * *\" daily digest --name Digest --apply", Duration::from_millis(900));
        send(&mut stdin, "/cron list", Duration::from_millis(800));
        send(&mut stdin, "/cron show Digest", Duration::from_millis(800));
        send(&mut stdin, "/cron pause Digest --reason quiet --apply", Duration::from_millis(800));
        send(&mut stdin, "/cron list --all", Duration::from_millis(800));
        send(&mut stdin, "/cron resume Digest --apply", Duration::from_millis(800));
        send(&mut stdin, "/cron trigger Digest --apply", Duration::from_millis(800));
        send(&mut stdin, "/cron remove Digest --apply", Duration::from_millis(800));
        send(&mut stdin, "/cron bogus", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(seen.contains("/cron [list [--all]|show <id>|create <schedule> <prompt>"), "help lists /cron:\n{seen}");
    assert!(seen.contains("Routines — no jobs"), "/cron lists an empty store:\n{seen}");
    assert!(seen.contains("Run history — 1 run(s)"), "/cron history reads executions.db:\n{seen}");
    assert!(seen.contains("finished 2026-12-20T07:30:12-06:00"), "history row shown:\n{seen}");
    assert!(seen.contains("dry run: would create cron job"), "/cron create is dry-run:\n{seen}");
    assert!(seen.contains("created cron job") && seen.contains("Digest"), "/cron create --apply writes:\n{seen}");
    assert!(seen.contains("Digest") && seen.contains("0 9 * * *"), "/cron list shows the job:\n{seen}");
    assert!(seen.contains("schedule: 0 9 * * * (cron)"), "/cron show prints details:\n{seen}");
    assert!(seen.contains("paused ") && seen.contains("reason quiet"), "/cron pause --apply writes:\n{seen}");
    assert!(seen.contains("paused ") && seen.contains("Routines — 1 job(s)"), "paused job visible with --all:\n{seen}");
    assert!(seen.contains("resumed ") && seen.contains("Digest"), "/cron resume --apply:\n{seen}");
    assert!(seen.contains("triggered ") && seen.contains("next run now"), "/cron trigger --apply:\n{seen}");
    assert!(seen.contains("removed ") && seen.contains("Digest"), "/cron remove --apply:\n{seen}");
    assert!(seen.contains("unknown /cron verb bogus"), "bad verb rejected:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pty_inbox_command() {
    if !script_available() {
        eprintln!("skipping PTY test: `script` (util-linux) is not installed");
        return;
    }
    let dir = scratch("inbox");
    let home = dir.join("home");
    let db_path = home.join(".lobotomy").join("state.db");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY, source TEXT, model TEXT, model_config TEXT, parent_session_id TEXT,
            started_at REAL NOT NULL, ended_at REAL, end_reason TEXT, title TEXT, title_source TEXT,
            last_activity_at REAL, message_count INTEGER DEFAULT 0, tool_call_count INTEGER DEFAULT 0,
            rewind_count INTEGER DEFAULT 0, archived INTEGER DEFAULT 0, auto_archived INTEGER DEFAULT 0,
            pinned INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0, runtime_revision INTEGER DEFAULT 0,
            runtime_generation INTEGER DEFAULT 0, transcript_revision INTEGER DEFAULT 0, last_read_at REAL,
            profile_name TEXT);
         INSERT INTO sessions (id, source, model_config, started_at, ended_at, last_activity_at, last_read_at)
         VALUES ('run1', 'cron',
                 '{\"cron_inbox\":{\"job_id\":\"j1\",\"job_name\":\"Daily Digest\",\"delivered_at\":1700000100.0,\"preview\":\"morning summary\"}}',
                 1700000000.0, 1700000050.0, 1700000050.0, 1700000040.0);",
    )
    .unwrap();
    drop(conn);
    let fake: PathBuf = dir.join("fake-lobotomy");
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_lobotomy-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --lobotomy '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
        .env_remove("LOBOTOMY_HOME")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn script");

    {
        let mut stdin = child.stdin.take().expect("script stdin");
        thread::sleep(Duration::from_millis(1200));
        send(&mut stdin, "/help", Duration::from_millis(700));
        send(&mut stdin, "/inbox", Duration::from_millis(800));
        send(&mut stdin, "/inbox show 1", Duration::from_millis(800));
        send(&mut stdin, "/inbox read 1", Duration::from_millis(800));
        send(&mut stdin, "/inbox read 1 --apply", Duration::from_millis(800));
        send(&mut stdin, "/inbox list", Duration::from_millis(800));
        send(&mut stdin, "/inbox unread 1 --apply", Duration::from_millis(800));
        send(&mut stdin, "/inbox read-all", Duration::from_millis(800));
        send(&mut stdin, "/inbox read-all --apply", Duration::from_millis(800));
        send(&mut stdin, "/inbox bogus", Duration::from_millis(700));
        send(&mut stdin, "/quit", Duration::from_millis(700));
    }

    let out = child.wait_with_output().expect("script output");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let seen = flat(&text);
    let code = out.status.code();

    assert!(
        seen.contains("/inbox [list [limit]|show <n|id>|read <n|id>|unread <n|id>|read-all] [--apply]"),
        "help lists /inbox:\n{seen}"
    );
    assert!(seen.contains("Inbox — 1 item(s) · 1 unread"), "/inbox lists the filed run:\n{seen}");
    assert!(seen.contains("Daily Digest") && seen.contains("morning summary"), "item shown:\n{seen}");
    assert!(seen.contains("inbox item run1") && seen.contains("unread"), "/inbox show prints details:\n{seen}");
    assert!(seen.contains("dry run: would mark run1 (Daily Digest) read"), "/inbox read is dry-run:\n{seen}");
    assert!(seen.contains("marked run1 (Daily Digest) read"), "/inbox read --apply writes:\n{seen}");
    assert!(seen.contains("Inbox — 1 item(s) · 0 unread"), "read state visible:\n{seen}");
    assert!(seen.contains("marked run1 (Daily Digest) unread"), "/inbox unread --apply writes:\n{seen}");
    assert!(seen.contains("dry run: would mark 1 item(s) read"), "/inbox read-all is dry-run:\n{seen}");
    assert!(seen.contains("marked 1 item(s) read"), "/inbox read-all --apply writes:\n{seen}");
    assert!(seen.contains("unknown /inbox verb bogus"), "bad verb rejected:\n{seen}");
    assert_eq!(code, Some(0), "/quit exits cleanly:\n{seen}");

    let _ = fs::remove_dir_all(&dir);
}
