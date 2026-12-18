//! Integration test: a fake `hermes` shell script emits the real stream-json
//! protocol. Proves argv capture, streaming into the transcript, session id
//! reuse (`--resume`), model pass-through, `@file` expansion and error exit.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use hermes_tui::app::{App, AppConfig, Block};
use hermes_tui::theme::Theme;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hermes-tui-it-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_script(dir: &Path, log: &Path, prompt_file: &Path, body: &str) {
    let script = dir.join("fake-hermes.sh");
    let header = format!(
        "#!/bin/sh\nset -eu\nLOG='{}'\nPROMPT='{}'\nprintf '%s\\n' \"$*\" >> \"$LOG\"\n",
        log.display(),
        prompt_file.display()
    );
    fs::write(&script, format!("{header}{body}")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

const STREAM_BODY: &str = r#"
sid="local-fake-0001"
prev=""
for a in "$@"; do
  if [ "$prev" = "--resume" ]; then sid="$a"; fi
  prev="$a"
done
query=$(cat)
printf '%s' "$query" > "$PROMPT"
printf '%s\n' '{"type": "system", "subtype": "init", "model": "fake-model", "session_id": ""}'
printf '%s\n' '{"type": "text", "text": "echo: "}'
printf '%s\n' '{"type": "text", "text": "hello"}'
printf '%s\n' '{"type": "tool_use", "name": "read_file", "tool_call_id": "call-1", "input": {"path": "README.md"}}'
printf '%s\n' '{"type": "tool_result", "name": "read_file", "tool_call_id": "call-1", "output": "line one\nline two\n", "duration_ms": 12, "is_error": false}'
printf '%s\n' '{"type": "text", "text": " done"}'
printf '{"type": "result", "session_id": "%s", "exit_code": 0, "text": "echo: hello done", "tokens": {"input": 123, "output": 45, "total": 168, "cache_read": 7, "cache_write": 0}, "duration_ms": 42}\n' "$sid"
printf 'session_id: %s\n' "$sid" >&2
"#;

const FAIL_BODY: &str = r#"
query=$(cat)
printf '%s' "$query" > "$PROMPT"
printf '%s\n' '{"type": "system", "subtype": "init", "model": "", "session_id": ""}'
printf 'fatal: provider unreachable\n' >&2
exit 4
"#;

fn app_for(dir: &Path, script: &Path) -> App {
    let cfg = AppConfig {
        profile: "testprof".to_string(),
        model: None,
        model_label: "fake".to_string(),
        cwd: dir.to_path_buf(),
        hermes: script.to_path_buf(),
        resume: None,
        stack_enabled: false,
    };
    App::new(cfg, Theme::midnight(), dir.to_path_buf())
}

fn wait_until_idle(app: &mut App, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        app.poll();
        if !app.running {
            break;
        }
        assert!(Instant::now() < deadline, "turn did not finish in {timeout:?}");
        thread::sleep(Duration::from_millis(10));
    }
    // Drain anything that arrived with the exit.
    app.poll();
}

#[test]
fn fake_engine_streams_into_transcript_and_resumes_session() {
    let dir = scratch("stream");
    let log = dir.join("argv.log");
    let prompt_file = dir.join("prompt.txt");
    write_script(&dir, &log, &prompt_file, STREAM_BODY);
    let script = dir.join("fake-hermes.sh");
    fs::write(dir.join("note.txt"), "attached note body\n").unwrap();

    let mut app = app_for(&dir, &script);
    app.blocks.clear();

    // Turn 1: no --resume, stream text deltas, tool pair and result totals.
    app.input.set_text("first question".to_string());
    app.submit();
    assert!(app.running, "turn must be running right after submit");
    wait_until_idle(&mut app, Duration::from_secs(5));

    assert_eq!(app.session_id.as_deref(), Some("local-fake-0001"));
    assert_eq!(app.tokens.input, 123);
    assert_eq!(app.tokens.output, 45);
    assert_eq!(app.tokens.cache_read, 7);
    assert_eq!(app.elapsed, Duration::from_millis(42));
    assert_eq!(fs::read_to_string(&prompt_file).unwrap(), "first question");

    let user = app.blocks.iter().find(|b| matches!(b, Block::User(_))).unwrap();
    assert_eq!(user, &Block::User("first question".to_string()));
    let assistant_text: String = app
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Assistant(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|");
    assert_eq!(assistant_text, "echo: hello| done");
    let (tool_name, tool_args, tool_result) = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Tool { name, args, result, .. } => Some((name, args, result)),
            _ => None,
        })
        .expect("tool card");
    assert_eq!(tool_name, "read_file");
    assert_eq!(tool_args, "path=README.md");
    let result = tool_result.as_ref().expect("tool result paired by id");
    assert_eq!(result.output, "line one\nline two\n");
    assert_eq!(result.duration_ms, Some(12));
    assert!(!result.is_error);
    assert!(
        app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("session local-fake-0001"))),
        "session id announced in transcript: {:?}",
        app.blocks
    );

    // Turn 2: the captured session id is passed as --resume.
    app.input.set_text("second question".to_string());
    app.submit();
    wait_until_idle(&mut app, Duration::from_secs(5));

    let log_text = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = log_text.lines().collect();
    assert_eq!(lines.len(), 2, "one spawn per message: {log_text}");
    assert_eq!(lines[0], "-p testprof chat --format stream-json --query-file -", "first turn argv");
    assert_eq!(
        lines[1], "-p testprof chat --format stream-json --query-file - --resume local-fake-0001",
        "second turn argv resumes the session"
    );
    assert_eq!(fs::read_to_string(&prompt_file).unwrap(), "second question");

    // Turn 3: /model is passed through and @file content is attached.
    app.input.set_text("/model acme/test-model".to_string());
    app.submit();
    app.input.set_text("read @note.txt".to_string());
    app.submit();
    wait_until_idle(&mut app, Duration::from_secs(5));

    let log_text = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = log_text.lines().collect();
    assert_eq!(lines.len(), 3, "three spawns total: {log_text}");
    assert_eq!(
        lines[2],
        "-p testprof chat --format stream-json --query-file - --model acme/test-model --resume local-fake-0001",
        "model override and resume ordering"
    );
    let prompt = fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt.starts_with("read @note.txt\n\n[attached files]\n"), "{prompt}");
    assert!(prompt.contains("--- @note.txt ---\nattached note body\n"), "{prompt}");
    assert_eq!(app.model_label, "acme/test-model");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fake_engine_exit_without_result_becomes_error_card() {
    let dir = scratch("fail");
    let log = dir.join("argv.log");
    let prompt_file = dir.join("prompt.txt");
    write_script(&dir, &log, &prompt_file, FAIL_BODY);
    let script = dir.join("fake-hermes.sh");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();
    app.input.set_text("will fail".to_string());
    app.submit();
    wait_until_idle(&mut app, Duration::from_secs(5));

    assert!(!app.running);
    match app.blocks.last() {
        Some(Block::Error(msg)) => {
            assert!(msg.contains("hermes exited (4) without a result"), "{msg}");
            assert!(msg.contains("provider unreachable"), "stderr tail kept: {msg}");
        }
        other => panic!("expected error card, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_c_stops_a_running_turn() {
    let dir = scratch("stop");
    let log = dir.join("argv.log");
    let prompt_file = dir.join("prompt.txt");
    // Emit init, then sleep: the UI must kill the child on Ctrl-C.
    let body = r#"
query=$(cat)
printf '%s' "$query" > "$PROMPT"
printf '%s\n' '{"type": "system", "subtype": "init", "model": "", "session_id": ""}'
sleep 30
"#;
    write_script(&dir, &log, &prompt_file, body);
    let script = dir.join("fake-hermes.sh");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();
    app.input.set_text("long running".to_string());
    app.submit();
    assert!(app.running);
    // Wait briefly so the child is definitely spawned, then Ctrl-C.
    thread::sleep(Duration::from_millis(150));
    app.handle_key(crossterm::event::KeyCode::Char('c'), crossterm::event::KeyModifiers::CONTROL);
    let started = Instant::now();
    wait_until_idle(&mut app, Duration::from_secs(3));
    assert!(started.elapsed() < Duration::from_secs(3), "kill must be prompt");
    assert!(!app.should_quit, "Ctrl-C on a running turn only stops the turn");
    assert!(
        app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("stopped"))),
        "stopped notice shown: {:?}",
        app.blocks
    );
    let _ = fs::remove_dir_all(&dir);
}
