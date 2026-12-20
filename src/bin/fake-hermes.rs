//! Fake `hermes` engine for demos and tests. Same argv contract and stream-json
//! events as `hermes -p <profile> chat --format stream-json --query-file -`,
//! with no network, no model and no credentials.
//!
//! Run `target/release/fake-hermes` as a demo engine:
//!   hermes-tui --hermes target/release/fake-hermes
//!
//! Test fixtures copy this binary under a scenario name next to a scratch dir
//! (`fake-hermes-stream`, `fake-hermes-fail`, `fake-hermes-hang`); in those modes it
//! logs its argv to `argv.log` and the query to `prompt.txt` in its own directory.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Demo,
    Stream,
    Fail,
    Hang,
}

fn mode_from_argv0(argv0: &str) -> Mode {
    let name = Path::new(argv0).file_name().and_then(|s| s.to_str()).unwrap_or("fake-hermes").to_ascii_lowercase();
    if name.contains("fail") {
        Mode::Fail
    } else if name.contains("hang") {
        Mode::Hang
    } else if name.contains("stream") {
        Mode::Stream
    } else {
        Mode::Demo
    }
}

struct Invocation {
    profile: String,
    resume: Option<String>,
    query: String,
}

fn parse_invocation(args: &[String]) -> Invocation {
    let mut profile = "default".to_string();
    let mut resume = None;
    let mut query = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-p" | "--profile" => {
                if let Some(v) = args.get(i + 1) {
                    profile = v.clone();
                }
                i += 2;
            }
            "--model" => i += 2,
            "--resume" => {
                if let Some(v) = args.get(i + 1) {
                    resume = Some(v.clone());
                }
                i += 2;
            }
            "--query-file" => {
                if let Some(v) = args.get(i + 1) {
                    query = if v == "-" {
                        let mut s = String::new();
                        let _ = std::io::stdin().read_to_string(&mut s);
                        s
                    } else {
                        fs::read_to_string(v).unwrap_or_default()
                    };
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    Invocation { profile, resume, query }
}

fn write_fixture_files(args: &[String], query: &str) {
    let dir = std::env::args()
        .next()
        .and_then(|a| Path::new(&a).parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| Path::new(".").to_path_buf());
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(dir.join("argv.log")) {
        let _ = writeln!(log, "{}", args.join(" "));
    }
    let _ = fs::write(dir.join("prompt.txt"), query);
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn run_demo(inv: &Invocation, sid: &str) {
    let clean: String = inv
        .query
        .chars()
        .take(70)
        .map(|c| if c == '\n' { ' ' } else { c })
        .filter(|&c| c != '"' && c != '\\' && c != '`')
        .collect();

    println!("{{\"type\": \"system\", \"subtype\": \"init\", \"model\": \"demo/fake-model\", \"session_id\": \"\"}}");
    eprintln!("Session: {sid}");
    if inv.query.contains("events") {
        println!("{{\"type\": \"reasoning\", \"text\": \"checking the workspace \"}}");
        println!("{{\"type\": \"reasoning\", \"text\": \"for pending changes\"}}");
        println!(
            "{{\"type\": \"approval\", \"request_id\": \"req-demo\", \"command\": \"rm -rf tmp/demo\", \"description\": \"clean temp dir\", \"allow_session\": true, \"allow_permanent\": false}}"
        );
        println!(
            "{{\"type\": \"clarify\", \"prompt_id\": \"q-demo\", \"question\": \"Which branch?\", \"choices\": [\"main\", \"dev\"], \"multi_select\": false}}"
        );
    }
    if inv.query.contains("tool") {
        println!(
            "{{\"type\": \"tool_use\", \"name\": \"read_file\", \"tool_call_id\": \"call-1\", \"input\": {{\"path\": \"README.md\"}}}}"
        );
        thread::sleep(Duration::from_millis(200));
        println!(
            "{{\"type\": \"tool_result\", \"name\": \"read_file\", \"tool_call_id\": \"call-1\", \"output\": \"# hermes-tui demo README\\n\", \"duration_ms\": 12, \"is_error\": false}}"
        );
    }
    println!("{{\"type\": \"text\", \"text\": \"## Demo reply\\n\\n\"}}");
    thread::sleep(Duration::from_millis(200));
    println!(
        "{{\"type\": \"text\", \"text\": \"Fake engine, profile **{}**. Prompt seen: `{}`\\n\\n\"}}",
        json_escape(&inv.profile),
        json_escape(&clean)
    );
    println!("{{\"type\": \"text\", \"text\": \"```rust\\nlet reply = 42; // highlighted by the TUI\\n```\\n\"}}");
    thread::sleep(Duration::from_millis(200));
    println!(
        "{{\"type\": \"result\", \"session_id\": \"{}\", \"exit_code\": 0, \"text\": \"Demo reply\", \"tokens\": {{\"input\": 1280, \"output\": 96, \"total\": 1376, \"cache_read\": 512, \"cache_write\": 0}}, \"duration_ms\": 420}}",
        json_escape(sid)
    );
    eprintln!("session_id: {sid}");
}

fn run_stream(inv: &Invocation, sid: &str) {
    println!("{{\"type\": \"system\", \"subtype\": \"init\", \"model\": \"fake-model\", \"session_id\": \"\"}}");
    println!("{{\"type\": \"text\", \"text\": \"echo: \"}}");
    println!("{{\"type\": \"text\", \"text\": \"hello\"}}");
    println!(
        "{{\"type\": \"tool_use\", \"name\": \"read_file\", \"tool_call_id\": \"call-1\", \"input\": {{\"path\": \"README.md\"}}}}"
    );
    println!(
        "{{\"type\": \"tool_result\", \"name\": \"read_file\", \"tool_call_id\": \"call-1\", \"output\": \"line one\\nline two\\n\", \"duration_ms\": 12, \"is_error\": false}}"
    );
    println!("{{\"type\": \"text\", \"text\": \" done\"}}");
    println!(
        "{{\"type\": \"result\", \"session_id\": \"{}\", \"exit_code\": 0, \"text\": \"echo: hello done\", \"tokens\": {{\"input\": 123, \"output\": 45, \"total\": 168, \"cache_read\": 7, \"cache_write\": 0}}, \"duration_ms\": 42}}",
        json_escape(sid)
    );
    eprintln!("session_id: {sid}");
    let _ = inv.profile;
}

fn run_fail() -> ! {
    println!("{{\"type\": \"system\", \"subtype\": \"init\", \"model\": \"\", \"session_id\": \"\"}}");
    eprintln!("fatal: provider unreachable");
    std::process::exit(4);
}

fn main() {
    let raw: Vec<String> = std::env::args().collect();
    let argv0 = raw.first().cloned().unwrap_or_else(|| "fake-hermes".into());
    let args: Vec<String> = raw.into_iter().skip(1).collect();
    let mode = mode_from_argv0(&argv0);
    let inv = parse_invocation(&args);
    let sid = inv.resume.clone().unwrap_or_else(|| "local-demo-0001".into());

    if mode != Mode::Demo {
        write_fixture_files(&args, &inv.query);
    }

    match mode {
        Mode::Demo => run_demo(&inv, &sid),
        Mode::Stream => {
            let sid = inv.resume.clone().unwrap_or_else(|| "local-fake-0001".into());
            run_stream(&inv, &sid);
        }
        Mode::Fail => run_fail(),
        Mode::Hang => {
            println!("{{\"type\": \"system\", \"subtype\": \"init\", \"model\": \"\", \"session_id\": \"\"}}");
            thread::sleep(Duration::from_secs(30));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_is_taken_from_executable_name() {
        assert_eq!(mode_from_argv0("/tmp/x/fake-hermes"), Mode::Demo);
        assert_eq!(mode_from_argv0("/tmp/x/fake-hermes-stream"), Mode::Stream);
        assert_eq!(mode_from_argv0("/tmp/x/fake-hermes-fail"), Mode::Fail);
        assert_eq!(mode_from_argv0("/tmp/x/fake-hermes-hang"), Mode::Hang);
    }

    #[test]
    fn parses_profile_resume_and_model_args() {
        let args: Vec<String> = [
            "-p",
            "testprof",
            "chat",
            "--format",
            "stream-json",
            "--query-file",
            "-",
            "--model",
            "acme/test-model",
            "--resume",
            "sid-1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let inv = parse_invocation(&args);
        assert_eq!(inv.profile, "testprof");
        assert_eq!(inv.resume.as_deref(), Some("sid-1"));
        assert_eq!(inv.query, "");
    }

    #[test]
    fn json_escapes_control_chars() {
        assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
