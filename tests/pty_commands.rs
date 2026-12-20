//! PTY test: drive the real `hermes-tui` binary in a pseudo-terminal (via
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
    let dir = std::env::temp_dir().join(format!("hermes-tui-pty-{name}-{}", std::process::id()));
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
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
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
    fs::create_dir_all(home.join(".hermes").join("profiles").join("default")).unwrap();
    let fake: PathBuf = dir.join("fake-hermes");
    fs::copy(env!("CARGO_BIN_EXE_fake-hermes"), &fake).unwrap();
    let tui = Path::new(env!("CARGO_BIN_EXE_hermes-tui"));

    let command = format!(
        "stty rows 30 cols 120 2>/dev/null; exec '{}' --hermes '{}' --cwd '{}' --no-stack --theme midnight",
        tui.display(),
        fake.display(),
        dir.display()
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .current_dir(&dir)
        .env("HOME", &home)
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
