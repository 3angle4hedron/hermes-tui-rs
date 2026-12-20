//! Conformance: every pinned vector in `rattle/vectors/submit-v1.jsonl`, the
//! malformed-request table and the oversize case, through the Rust twin (in
//! process and binary) and through the built Rattle core when present.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use lobotomy_tui::dispatch::{
    CommandAction, MAX_REQUEST_BYTES, SubmitAction, decode_response, encode_request, encode_response, handle_bytes,
    rattle_bin, twin_decide,
};
use serde_json::Value;

fn load_vectors() -> Vec<Value> {
    let raw = include_str!("../rattle/vectors/submit-v1.jsonl");
    let mut out = Vec::new();
    for (i, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("vector line {}: {e}", i + 1));
        out.push(v);
    }
    out
}

fn expected(v: &Value) -> SubmitAction {
    let e = &v["expect"];
    let kind = e["kind"].as_str().expect("expect.kind");
    let arg = || e["arg"].as_str().expect("expect.arg").to_string();
    let cmd = |c: CommandAction| SubmitAction::Command(c);
    match kind {
        "IGNORE" => SubmitAction::Ignore,
        "BUSY" => SubmitAction::Busy,
        "MESSAGE" => SubmitAction::Message(arg()),
        "CMD_HELP" => cmd(CommandAction::Help),
        "CMD_QUIT" => cmd(CommandAction::Quit),
        "CMD_CLEAR" => cmd(CommandAction::Clear),
        "CMD_PROFILE_LIST" => cmd(CommandAction::ProfileList),
        "CMD_PROFILE_SWITCH" => cmd(CommandAction::ProfileSwitch(arg())),
        "CMD_MODEL_SHOW" => cmd(CommandAction::ModelShow),
        "CMD_MODEL_CLEAR" => cmd(CommandAction::ModelClear),
        "CMD_MODEL_SET" => cmd(CommandAction::ModelSet(arg())),
        "CMD_RESUME_USAGE" => cmd(CommandAction::ResumeUsage),
        "CMD_RESUME_SET" => cmd(CommandAction::ResumeSet(arg())),
        "CMD_STACK_TOGGLE" => cmd(CommandAction::StackToggle),
        "CMD_MODE" => cmd(CommandAction::Mode(arg())),
        "CMD_STYLE" => cmd(CommandAction::Style(arg())),
        "CMD_APPROVE" => cmd(CommandAction::Approve(arg())),
        "CMD_REASONING" => cmd(CommandAction::Reasoning(arg())),
        "CMD_ERRORS_LIST" => cmd(CommandAction::ErrorsList),
        "CMD_ERRORS_JOBS" => cmd(CommandAction::ErrorsJobs),
        "CMD_ERRORS_FIX" => cmd(CommandAction::ErrorsFix(arg())),
        "CMD_ERRORS_REPORT" => cmd(CommandAction::ErrorsReport(arg())),
        "CMD_ERRORS_USAGE" => cmd(CommandAction::ErrorsUsage),
        "CMD_SESSIONS" => cmd(CommandAction::Sessions(arg())),
        "CMD_USAGE" => cmd(CommandAction::Usage(arg())),
        "CMD_SPEND" => cmd(CommandAction::Spend(arg())),
        "CMD_STARMAP" => cmd(CommandAction::Starmap(arg())),
        "CMD_IMPORT" => cmd(CommandAction::Import(arg())),
        "CMD_CRON" => cmd(CommandAction::Cron(arg())),
        "CMD_INBOX" => cmd(CommandAction::Inbox(arg())),
        "CMD_UNKNOWN" => cmd(CommandAction::Unknown(arg())),
        other => panic!("unknown expect kind {other}"),
    }
}

/// The Rattle binary, or None when it has not been built. `check.sh` exports
/// `LOBOTOMY_TUI_REQUIRE_RATTLE=1`, which makes a missing binary fatal.
fn rattle_or_skip() -> Option<PathBuf> {
    match rattle_bin() {
        Some(p) => Some(p),
        None => {
            if std::env::var("LOBOTOMY_TUI_REQUIRE_RATTLE").ok().as_deref() == Some("1") {
                panic!("rattle binary missing: run rattle/build.sh");
            }
            eprintln!("rattle binary not built; vectors ran on the twin only");
            None
        }
    }
}

fn run_bin(path: &PathBuf, request: &[u8]) -> String {
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {}: {e}", path.display()));
    child.stdin.as_mut().expect("stdin").write_all(request).expect("write request");
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success(), "{} exited {}: {}", path.display(), out.status, String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("utf8 response")
}

#[test]
fn vectors_match_twin_and_rattle() {
    let vectors = load_vectors();
    assert!(vectors.len() >= 100, "only {} vectors", vectors.len());
    let rattle = rattle_or_skip();
    let twin_bin = PathBuf::from(env!("CARGO_BIN_EXE_lobotomy-tui-core-twin"));
    let mut twin_cases = 0usize;
    let mut rattle_cases = 0usize;
    for v in &vectors {
        let name = v["name"].as_str().expect("name");
        let running = v["running"].as_bool().expect("running");
        let busy = v["busy"].as_bool().expect("busy");
        let input = v["input"].as_str().expect("input");
        let expect = expected(v);
        let request = encode_request(running, busy, input);

        // In-process twin: decision and wire round trip.
        let twin = twin_decide(running, busy, input);
        assert_eq!(twin, expect, "vector {name}: twin decision");
        let twin_response = encode_response(&twin);
        assert_eq!(
            decode_response(&twin_response).expect("decode twin response"),
            expect,
            "vector {name}: twin wire round trip"
        );
        assert_eq!(handle_bytes(request.as_bytes()), twin_response, "vector {name}: handle_bytes");

        // The twin binary over the process boundary.
        assert_eq!(run_bin(&twin_bin, request.as_bytes()), twin_response, "vector {name}: twin binary");
        twin_cases += 1;

        // The Rattle core over the same wire, when it has been built.
        if let Some(bin) = &rattle {
            let got = run_bin(bin, request.as_bytes());
            assert_eq!(got, twin_response, "vector {name}: rattle binary vs twin");
            assert_eq!(
                decode_response(&got).expect("decode rattle response"),
                expect,
                "vector {name}: rattle decision"
            );
            rattle_cases += 1;
        }
    }
    eprintln!(
        "conformance vectors: {} total, twin binary {} ok, rattle binary {} ok",
        vectors.len(),
        twin_cases,
        rattle_cases
    );
    assert!(
        rattle.is_none() || rattle_cases == vectors.len(),
        "rattle binary skipped: {rattle_cases}/{}",
        vectors.len()
    );
}

#[test]
fn malformed_requests_are_refused_on_both_sides() {
    let mut cases: Vec<(Vec<u8>, &str)> = vec![
        (b"".to_vec(), "ERR bad_header\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT ".to_vec(), "ERR bad_header\n"),
        (b"HT2 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_header\n"),
        (b"HT1 ROUTE\nRUNNING 0\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_header\n"),
        (b"HT1 SUBMIT\r\nRUNNING 0\r\nBUSY 0\r\nINPUT \r\n".to_vec(), "ERR bad_header\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\n".to_vec(), "ERR bad_input\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nINPUT \n".to_vec(), "ERR bad_busy\n"),
        (b"HT1 SUBMIT\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING 2\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING true\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING  0\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING 01\nBUSY 0\nINPUT \n".to_vec(), "ERR bad_running\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 2\nINPUT \n".to_vec(), "ERR bad_busy\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY x\nINPUT \n".to_vec(), "ERR bad_busy\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY\nINPUT \n".to_vec(), "ERR bad_busy\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT\n".to_vec(), "ERR bad_input\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nTEXT \n".to_vec(), "ERR bad_input\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT 6\n".to_vec(), "ERR bad_hex\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT 6F\n".to_vec(), "ERR bad_hex\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT zz\n".to_vec(), "ERR bad_hex\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT ff\n".to_vec(), "ERR bad_utf8\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT c3\n".to_vec(), "ERR bad_utf8\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT \nEXTRA\n".to_vec(), "ERR trailing_data\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT \n\n".to_vec(), "ERR trailing_data\n"),
        (b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT zz\nEXTRA\n".to_vec(), "ERR bad_hex\n"),
        (vec![0xff], "ERR bad_utf8\n"),
        (b"HT1 SUBMIT\nRUNNING 1\nBUSY 1\nINPUT \n".to_vec(), "OK\nIGNORE\n"),
    ];
    let mut too_large = vec![b'a'; MAX_REQUEST_BYTES + 1];
    too_large[0] = b'H';
    cases.push((too_large, "ERR too_large\n"));

    let twin_bin = PathBuf::from(env!("CARGO_BIN_EXE_lobotomy-tui-core-twin"));
    let rattle = rattle_or_skip();
    for (i, (input, expect)) in cases.iter().enumerate() {
        assert_eq!(handle_bytes(input), *expect, "malformed case {i}: twin in-process");
        assert_eq!(run_bin(&twin_bin, input), *expect, "malformed case {i}: twin binary");
        if let Some(bin) = &rattle {
            assert_eq!(run_bin(bin, input), *expect, "malformed case {i}: rattle binary");
        }
    }
    eprintln!("malformed wire cases: {} on twin + rattle", cases.len());
}
