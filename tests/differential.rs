//! Randomized differential sweep: deterministic pseudo-random submitted inputs
//! over the `HT1 SUBMIT` wire, answered independently by the built Rattle core
//! and the Rust twin binary. Both must return byte-identical responses.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use lobotomy_tui::dispatch::{
    SubmitAction, decode_response, encode_request, encode_response, rattle_bin, rattle_decide, twin_decide,
};

const CASES: usize = 1200;

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Rng { state: seed }
    }
    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.state >> 17
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const VERBS: &[&str] = &[
    "/help",
    "/quit",
    "/exit",
    "/clear",
    "/profile",
    "/model",
    "/resume",
    "/stack",
    "/mode",
    "/style",
    "/errors",
    "/sessions",
    "/usage",
    "/spend",
    "/starmap",
    "/import",
    "/cron",
    "/inbox",
    "/nope",
    "/",
    "/HELP",
    "/exit1",
    "//help",
    "/errorsx",
    "/profile ",
    "/model",
    "/stacked",
];

const WS: &[&str] = &[" ", "  ", "\t", " \t ", "\n", "\r\n", "\r", "   ", "\n\t"];

const ARGS: &[&str] = &[
    "",
    "dev",
    "beta",
    "-",
    "--",
    "-foo",
    "a b",
    "a   b",
    "acme/one",
    "local-123",
    "latest",
    "- x",
    "x-y_z.1",
    "Alpha9",
    "0",
    "status",
    "jobs",
    "status extra",
    "fix",
    "report",
    "list",
    "search pricing",
    "branch dev",
];

const WORDS: &[&str] = &[
    "hello",
    "world",
    "hi",
    "done",
    "file.rs",
    "a/b",
    "@README.md",
    "path/to_thing",
    "x",
    "y=z",
    "123",
    "ok",
    "please",
];

const ERR_SUBS: &[&str] = &[
    "",
    "status",
    "jobs",
    "status extra",
    "fix abc",
    "fix  abc",
    "fix\tabc",
    "fix",
    "fix a b",
    "report id-9",
    "report  x-1",
    "report",
    "report a b",
    "bogus",
    "fix -",
    "jobs extra",
];

const CHARS: &[u8] = b"abcXYZ09 /-_=.@\t\r\n";

fn random_ws(rng: &mut Rng) -> String {
    rng.pick(WS).to_string()
}

fn random_arg(rng: &mut Rng) -> String {
    rng.pick(ARGS).to_string()
}

fn random_chars(rng: &mut Rng, max: usize) -> String {
    let len = rng.below(max + 1);
    let mut s = String::new();
    for _ in 0..len {
        s.push(CHARS[rng.below(CHARS.len())] as char);
    }
    s
}

/// One random submitted input plus the running/busy flags.
fn build_case(rng: &mut Rng, case: usize) -> (bool, bool, String) {
    // Deterministic wrinkle templates every 25th case so every flag and verb
    // combination is compared even if the random roll misses it.
    if case.is_multiple_of(25) {
        let templates: &[&str] = &[
            "/profile   beta  ",
            "/model -",
            "/errors   fix   abc",
            "/errors report ID-7",
            "/help",
            "  hello world  ",
            "/nope tail",
            "/errors status",
            "/resume\tlatest",
            "/sessions list 5",
            "/mode plan",
            "/quit",
        ];
        let t = templates[(case / 25) % templates.len()];
        let running = (case / 25).is_multiple_of(2);
        let busy = (case / 50).is_multiple_of(2);
        return (running, busy, t.to_string());
    }
    let roll = rng.below(100);
    let core = if roll < 32 {
        // command: verb + separator + arg
        let verb = rng.pick(VERBS);
        if rng.below(4) == 0 { verb.to_string() } else { format!("{verb}{}{}", random_ws(rng), random_arg(rng)) }
    } else if roll < 60 {
        // /errors subcommand combinations
        let sep = rng.pick(WS);
        let sub = rng.pick(ERR_SUBS);
        format!("/errors{sep}{sub}")
    } else if roll < 82 {
        // plain message from words
        let n = 1 + rng.below(4);
        let mut parts: Vec<String> = Vec::new();
        for _ in 0..n {
            parts.push(rng.pick(WORDS).to_string());
        }
        let joined = parts.join(rng.pick(&[" ", "  ", "\t", "\n"]));
        if rng.below(3) == 0 { format!("{}{joined}", random_ws(rng)) } else { joined }
    } else if roll < 94 {
        // known verb + random arg characters
        let verb =
            rng.pick(&["/profile", "/model", "/mode", "/style", "/resume", "/errors fix", "/errors report", "/x"]);
        format!("{verb}{}{}", random_ws(rng), random_chars(rng, 12))
    } else {
        // raw noise from the ASCII pool
        random_chars(rng, 40)
    };
    let text = if rng.below(5) == 0 { format!("{}{core}{}", random_ws(rng), random_ws(rng)) } else { core };
    let running = rng.below(3) == 0;
    let busy = rng.below(3) == 0;
    (running, busy, text)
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

fn rattle_or_skip() -> PathBuf {
    match rattle_bin() {
        Some(p) => p,
        None => {
            if std::env::var("LOBOTOMY_TUI_REQUIRE_RATTLE").ok().as_deref() == Some("1") {
                panic!("rattle binary missing: run rattle/build.sh");
            }
            eprintln!("rattle binary not built; differential sweep skipped");
            PathBuf::new()
        }
    }
}

fn kind_of(action: &SubmitAction) -> &'static str {
    match action {
        SubmitAction::Ignore => "ignore",
        SubmitAction::Busy => "busy",
        SubmitAction::Message(_) => "message",
        SubmitAction::Command(_) => "command",
    }
}

#[test]
fn randomized_differential_rattle_vs_twin() {
    let rattle = rattle_or_skip();
    if rattle.as_os_str().is_empty() {
        return;
    }
    let twin_bin = PathBuf::from(env!("CARGO_BIN_EXE_lobotomy-tui-core-twin"));
    let mut rng = Rng::new(0x00a7_7100_5eed);
    let mut compared = 0usize;
    let mut ignores = 0usize;
    let mut busys = 0usize;
    let mut messages = 0usize;
    let mut commands = 0usize;
    for case in 0..CASES {
        let (running, busy, text) = build_case(&mut rng, case);
        let request = encode_request(running, busy, &text);
        let twin_response = run_bin(&twin_bin, request.as_bytes());
        let rattle_response = run_bin(&rattle, request.as_bytes());
        assert_eq!(rattle_response, twin_response, "differential case {case}: rattle != twin (request: {request:?})");
        // The in-process oracle and the process wire agree as well.
        let decision = twin_decide(running, busy, &text);
        assert_eq!(
            encode_response(&decision),
            twin_response,
            "differential case {case}: twin in-process != twin binary"
        );
        assert_eq!(
            decode_response(&rattle_response).expect("decode rattle"),
            decision,
            "differential case {case}: decoded decision"
        );
        // The submit caller's process path returns the same decision (sampled;
        // the direct rattle binary comparison above runs on every case).
        if case.is_multiple_of(10) {
            let via_rattle = rattle_decide(&rattle, running, busy, &text).expect("rattle_decide");
            assert_eq!(via_rattle, decision, "differential case {case}: rattle_decide");
        }
        match kind_of(&decision) {
            "ignore" => ignores += 1,
            "busy" => busys += 1,
            "message" => messages += 1,
            _ => commands += 1,
        }
        compared += 1;
    }
    assert_eq!(compared, CASES);
    assert!(ignores > 0 && busys > 0 && messages > 0 && commands > 0, "sweep missed an outcome");
    eprintln!(
        "differential sweep: {compared} random cases byte-identical (rattle == twin); {ignores} ignore, {busys} busy, {messages} message, {commands} command"
    );
}
