//! Integration test: the Rust `fake-lobotomy` engine emits the real stream-json
//! protocol. Proves argv capture, streaming into the transcript, session id
//! reuse (`--resume`), model pass-through, `@file` expansion and error exit.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lobotomy_tui::app::{App, AppConfig, Block};
use lobotomy_tui::mode::AgentMode;
use lobotomy_tui::theme::Theme;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lobotomy-tui-it-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Copy the Rust fake engine into the scratch dir under a scenario name; the
/// binary picks its mode from its file name and writes argv.log/prompt.txt there.
fn fixture(dir: &Path, scenario: &str) -> PathBuf {
    let exe = dir.join(format!("fake-lobotomy-{scenario}"));
    fs::copy(env!("CARGO_BIN_EXE_fake-lobotomy"), &exe).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

fn app_for(dir: &Path, script: &Path) -> App {
    let cfg = AppConfig {
        profile: "testprof".to_string(),
        model: None,
        model_label: "fake".to_string(),
        mode: AgentMode::Build,
        style: lobotomy_tui::style::WritingStyle::Balanced,
        cwd: dir.to_path_buf(),
        lobotomy: script.to_path_buf(),
        resume: None,
        stack_enabled: false,
    };
    App::new(cfg, Theme::midnight(), dir.to_path_buf())
}

/// Submit the first message of a turn, retrying when exec hits `ETXTBSY`: while
/// another test thread is mid-copy of its fixture, a fork from this thread can
/// inherit that write fd and briefly block `execve` of the freshly copied binary.
fn submit_started(app: &mut App, text: &str) {
    for _ in 0..50 {
        app.input.set_text(text.to_string());
        app.submit();
        let busy = matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("Text file busy"));
        if !busy {
            return;
        }
        app.blocks.pop();
        app.blocks.pop();
        app.history.pop();
        thread::sleep(Duration::from_millis(10));
    }
    panic!("fake engine stayed busy: {:?}", app.blocks);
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
    let script = fixture(&dir, "stream");
    fs::write(dir.join("note.txt"), "attached note body\n").unwrap();

    let mut app = app_for(&dir, &script);
    app.blocks.clear();

    // Turn 1: no --resume, stream text deltas, tool pair and result totals.
    submit_started(&mut app, "first question");
    assert!(app.running, "turn must be running right after submit: {:?}", app.blocks);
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
fn fake_engine_reasoning_approval_and_clarify_events() {
    let dir = scratch("events");
    // `demo` has no scenario keyword, so the fake runs in Demo mode and reads
    // the query: "events" makes it emit reasoning, approval and clarify records.
    let script = fixture(&dir, "demo");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();

    submit_started(&mut app, "trigger events");
    wait_until_idle(&mut app, Duration::from_secs(5));

    let reasoning = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Reasoning(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("reasoning block: {:?}", app.blocks));
    assert_eq!(reasoning, "checking the workspace for pending changes");

    let approval = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Approval(c) => Some(c.clone()),
            _ => None,
        })
        .expect("approval card");
    assert_eq!(approval.id.as_deref(), Some("req-demo"));
    assert_eq!(approval.command, "rm -rf tmp/demo");
    assert_eq!(approval.description, "clean temp dir");
    assert!(approval.allow_session);
    assert!(!approval.allow_permanent);
    assert!(approval.decision.is_none());

    let clarify = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Clarify(c) => Some(c.clone()),
            _ => None,
        })
        .expect("clarify card");
    assert_eq!(clarify.id.as_deref(), Some("q-demo"));
    assert_eq!(clarify.question, "Which branch?");
    assert_eq!(clarify.choices, vec!["main".to_string(), "dev".to_string()]);
    assert!(clarify.answer.is_none());

    // /approve once resolves the approval card and sends the decision back on
    // the session (a new turn against the fake engine).
    app.input.set_text("/approve once".to_string());
    app.submit();
    wait_until_idle(&mut app, Duration::from_secs(5));
    let approval = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Approval(c) => Some(c.clone()),
            _ => None,
        })
        .expect("approval card after decision");
    assert_eq!(approval.decision.as_deref(), Some("once"));
    assert!(
        app.blocks.iter().any(|b| matches!(b, Block::User(t) if t == "approval req-demo: once — continue")),
        "decision sent back on the session: {:?}",
        app.blocks
    );

    // /approve <answer> answers the clarify card with a plain message.
    app.input.set_text("/approve dev".to_string());
    app.submit();
    wait_until_idle(&mut app, Duration::from_secs(5));
    let clarify = app
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Clarify(c) => Some(c.clone()),
            _ => None,
        })
        .expect("clarify card after answer");
    assert_eq!(clarify.answer.as_deref(), Some("dev"));
    assert!(app.blocks.iter().any(|b| matches!(b, Block::User(t) if t == "dev")));

    // /reasoning off hides reasoning without dropping the blocks.
    app.input.set_text("/reasoning off".to_string());
    app.submit();
    assert!(!app.show_reasoning);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fake_engine_exit_without_result_becomes_error_card() {
    let dir = scratch("fail");
    let script = fixture(&dir, "fail");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();
    submit_started(&mut app, "will fail");
    wait_until_idle(&mut app, Duration::from_secs(5));

    assert!(!app.running);
    match app.blocks.last() {
        Some(Block::Error(msg)) => {
            assert!(msg.contains("lobotomy exited (4) without a result"), "{msg}");
            assert!(msg.contains("provider unreachable"), "stderr tail kept: {msg}");
        }
        other => panic!("expected error card, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_c_stops_a_running_turn() {
    let dir = scratch("stop");
    // Emits init, then sleeps: the UI must kill the child on Ctrl-C.
    let script = fixture(&dir, "hang");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();
    submit_started(&mut app, "long running");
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
#[test]
fn plan_mode_prepends_directive_and_build_leaves_prompt() {
    let dir = scratch("mode-directive");
    let prompt_file = dir.join("prompt.txt");
    let script = fixture(&dir, "stream");
    let mut app = app_for(&dir, &script);
    app.blocks.clear();

    app.input.set_text("/mode plan".to_string());
    app.submit();
    assert_eq!(app.mode, lobotomy_tui::mode::AgentMode::Plan);
    submit_started(&mut app, "survey the repo");
    wait_until_idle(&mut app, Duration::from_secs(5));
    let prompt = fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt.starts_with("## Agent mode: PLAN"), "plan directive missing: {prompt}");
    assert!(prompt.ends_with("survey the repo"), "prompt lost: {prompt}");

    app.input.set_text("/mode build".to_string());
    app.submit();
    submit_started(&mut app, "second question");
    wait_until_idle(&mut app, Duration::from_secs(5));
    assert_eq!(fs::read_to_string(&prompt_file).unwrap(), "second question");

    let _ = fs::remove_dir_all(&dir);
}
