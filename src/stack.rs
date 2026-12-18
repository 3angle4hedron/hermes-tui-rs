//! Stack health panel data: measured checks, run on a background thread.
//!
//! - `powerkit-hub`: HTTP `GET /health` on `127.0.0.1:8788`
//! - `lobby-hub`: HTTP `GET /health` on `127.0.0.1:8790`
//! - `littlebit`: `littlebit runtime status` + `littlebit packs list` (JSON)
//! - `free-council`: `free-council seats list` (text, "N ready of M providers")
//!
//! Every network/process call is bounded by a timeout so a missing hub or a
//! hung CLI can never stall the UI.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// Address of the powerkit hub health endpoint.
pub const POWERKIT_HUB_ADDR: &str = "127.0.0.1:8788";
/// Address of the lobby hub health endpoint.
pub const LOBBY_HUB_ADDR: &str = "127.0.0.1:8790";

const HTTP_TIMEOUT: Duration = Duration::from_millis(800);
const LITTLEBIT_TIMEOUT: Duration = Duration::from_millis(1500);
const SEATS_TIMEOUT: Duration = Duration::from_millis(2500);

/// Coarse health state for one stack entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    /// Reachable and reporting healthy.
    Ok,
    /// Reachable but idle, stopped, or partially degraded.
    Warn,
    /// Unreachable, errored, or timed out.
    Down,
    /// Not checked yet, or the CLI is not installed.
    Unknown,
}

/// One line in the stack panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackEntry {
    /// Service or CLI name.
    pub name: String,
    /// Coarse health.
    pub health: Health,
    /// Short measured summary.
    pub summary: String,
}

impl StackEntry {
    fn new(name: &str, health: Health, summary: impl Into<String>) -> Self {
        Self { name: name.to_string(), health, summary: summary.into() }
    }
}

/// Names rendered by the panel, in order.
pub const ENTRY_NAMES: [&str; 4] = ["powerkit-hub", "lobby-hub", "littlebit", "free-council"];

/// Panel state held by the app.
pub struct StackState {
    /// Whether the panel is shown.
    pub enabled: bool,
    /// Latest measured entries (placeholders until the first refresh lands).
    pub entries: Vec<StackEntry>,
    /// True while a refresh thread is running.
    pub loading: bool,
    /// When the last refresh finished.
    pub checked_at: Option<Instant>,
    rx: Option<Receiver<Vec<StackEntry>>>,
    home: PathBuf,
}

impl StackState {
    /// Create the state. When `enabled`, the caller should call [`StackState::refresh`].
    pub fn new(enabled: bool, home: PathBuf) -> Self {
        let entries = ENTRY_NAMES.iter().map(|name| StackEntry::new(name, Health::Unknown, "checking…")).collect();
        Self { enabled, entries, loading: false, checked_at: None, rx: None, home }
    }

    /// Toggle the panel; enabling starts a fresh measurement.
    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        if self.enabled {
            self.refresh();
        }
    }

    /// Start a background measurement if enabled and idle.
    pub fn refresh(&mut self) {
        if !self.enabled || self.loading {
            return;
        }
        self.loading = true;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let home = self.home.clone();
        std::thread::spawn(move || {
            let entries = collect_entries(&home);
            let _ = tx.send(entries);
        });
    }

    /// Poll for a finished measurement. Non-blocking.
    pub fn poll(&mut self) {
        let Some(rx) = self.rx.take() else { return };
        match rx.try_recv() {
            Ok(entries) => {
                self.entries = entries;
                self.loading = false;
                self.checked_at = Some(Instant::now());
            }
            Err(TryRecvError::Empty) => {
                self.rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {
                self.loading = false;
            }
        }
    }
}

/// Run every stack check in sequence. Blocking; call from a worker thread.
pub fn collect_entries(home: &std::path::Path) -> Vec<StackEntry> {
    let mut entries = Vec::with_capacity(ENTRY_NAMES.len());
    entries.push(http_entry("powerkit-hub", POWERKIT_HUB_ADDR, "/health", HTTP_TIMEOUT));
    entries.push(http_entry("lobby-hub", LOBBY_HUB_ADDR, "/health", HTTP_TIMEOUT));
    entries.push(littlebit_entry(home));
    entries.push(free_council_entry(home));
    entries
}

/// A raw HTTP reply: status code and body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpReply {
    /// HTTP status code.
    pub status: u16,
    /// Response body (complete; the hub replies are small).
    pub body: String,
}

/// Minimal blocking HTTP/1.1 GET with connect and I/O timeouts.
pub fn http_get(addr: &str, path: &str, timeout: Duration) -> Result<HttpReply, String> {
    let sock = addr.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let mut stream = TcpStream::connect_timeout(&sock, timeout).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 64 * 1024 {
                    break;
                }
            }
            Err(e) => {
                if raw.is_empty() {
                    return Err(e.to_string());
                }
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_ref(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP status line".to_string())?;
    Ok(HttpReply { status, body: body.to_string() })
}

fn http_entry(name: &str, addr: &str, path: &str, timeout: Duration) -> StackEntry {
    match http_get(addr, path, timeout) {
        Ok(reply) => {
            let (health, summary) = summarize_health(&reply);
            StackEntry::new(name, health, summary)
        }
        Err(e) => StackEntry::new(name, Health::Down, format!("down · {}", short_error(&e))),
    }
}

fn short_error(e: &str) -> String {
    let first = e.lines().next().unwrap_or(e).trim();
    snippet(first, 40)
}

/// Turn an HTTP reply into a health verdict and a short summary.
///
/// Plain `ok` bodies (powerkit-hub) and JSON `{"ok":true,…}` bodies (lobby-hub)
/// are recognized; a JSON object with `ok:false` counts as down.
pub fn summarize_health(reply: &HttpReply) -> (Health, String) {
    if reply.status != 200 {
        return (Health::Down, format!("HTTP {}", reply.status));
    }
    let body = reply.body.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(obj) = v.as_object()
    {
        let ok = obj.get("ok").and_then(|x| x.as_bool());
        let service = obj.get("service").and_then(|x| x.as_str()).unwrap_or("");
        let version = obj.get("version").and_then(|x| x.as_str()).unwrap_or("");
        if ok == Some(false) {
            return (Health::Down, "not ok".to_string());
        }
        let label = match (service.is_empty(), version.is_empty()) {
            (false, false) => format!("{service} {version}"),
            (false, true) => service.to_string(),
            (true, _) => String::new(),
        };
        if label.is_empty() {
            let summary = if ok == Some(true) { "ok" } else { "200" };
            return (Health::Ok, summary.to_string());
        }
        return (Health::Ok, format!("ok ({label})"));
    }
    if body.is_empty() || body.eq_ignore_ascii_case("ok") {
        return (Health::Ok, "ok".to_string());
    }
    (Health::Ok, format!("200 · {}", snippet(body, 28)))
}

fn snippet(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}

/// Outcome of a bounded CLI invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Exited 0; stdout captured.
    Ok(String),
    /// Exited non-zero.
    Failed {
        /// Exit code.
        code: Option<i32>,
        /// Last stderr line, if any.
        stderr: String,
    },
    /// Killed after the timeout.
    Timeout,
    /// The program was not found.
    NotInstalled,
}

/// Run a CLI with stdin closed, stdout/stderr captured, and a hard timeout.
pub fn run_with_timeout(program: &str, args: &[&str], cwd: &std::path::Path, timeout: Duration) -> RunOutcome {
    let mut child = match Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return RunOutcome::NotInstalled,
        Err(e) => {
            return RunOutcome::Failed { code: None, stderr: e.to_string() };
        }
    };
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break None,
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if timed_out {
        return RunOutcome::Timeout;
    }
    match status {
        Some(s) if s.success() => RunOutcome::Ok(stdout),
        Some(s) => {
            let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            RunOutcome::Failed { code: s.code(), stderr: snippet(&last, 30) }
        }
        None => RunOutcome::Failed { code: None, stderr: String::new() },
    }
}

/// Parse `littlebit runtime status` JSON into a one-line summary.
pub fn parse_littlebit_status(json: &str) -> Option<(Health, String)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let obj = v.as_object()?;
    let mut parts: Vec<String> = Vec::new();
    let mut any_running = false;
    for key in ["linux", "s25_ultra_bridge"] {
        let Some(rt) = obj.get(key).and_then(|x| x.as_object()) else {
            continue;
        };
        let running = rt.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
        any_running |= running;
        let label = if key == "linux" { "linux".to_string() } else { "s25".to_string() };
        if running {
            let port = rt
                .get("port")
                .and_then(|p| p.as_u64().map(|n| n.to_string()).or_else(|| p.as_str().map(str::to_string)))
                .unwrap_or_else(|| "?".to_string());
            parts.push(format!("{label} running :{port}"));
        } else {
            parts.push(format!("{label} stopped"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    let health = if any_running { Health::Ok } else { Health::Warn };
    Some((health, parts.join(", ")))
}

/// Parse `littlebit packs list` JSON into the pack count.
pub fn parse_littlebit_packs(json: &str) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("packs")?.as_array().map(|a| a.len())
}

/// Parse `free-council seats list` text: `Seats: 3 ready of 13 providers`.
pub fn parse_free_council_seats(text: &str) -> Option<(u32, u32)> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    let words: Vec<&str> = first.split_whitespace().collect();
    // "Seats:" "3" "ready" "of" "13" "providers"
    if words.len() >= 5
        && let (Ok(ready), Ok(total)) = (words[1].parse::<u32>(), words[4].parse::<u32>())
    {
        return Some((ready, total));
    }
    let ready = text.lines().filter(|l| l.trim_start().starts_with("READY ")).count() as u32;
    if ready > 0 { Some((ready, 0)) } else { None }
}

fn littlebit_entry(home: &std::path::Path) -> StackEntry {
    let status = run_with_timeout("littlebit", &["runtime", "status"], home, LITTLEBIT_TIMEOUT);
    match status {
        RunOutcome::NotInstalled => StackEntry::new("littlebit", Health::Unknown, "not installed"),
        RunOutcome::Timeout => StackEntry::new("littlebit", Health::Down, "timeout"),
        RunOutcome::Failed { code, stderr } => {
            let detail = if stderr.is_empty() {
                format!("exit {}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string()))
            } else {
                format!("exit {} · {stderr}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string()))
            };
            StackEntry::new("littlebit", Health::Down, detail)
        }
        RunOutcome::Ok(out) => {
            let Some((health, mut summary)) = parse_littlebit_status(&out) else {
                return StackEntry::new("littlebit", Health::Warn, "unparsed status");
            };
            match run_with_timeout("littlebit", &["packs", "list"], home, LITTLEBIT_TIMEOUT) {
                RunOutcome::Ok(packs) => match parse_littlebit_packs(&packs) {
                    Some(n) => summary.push_str(&format!(" · {n} packs")),
                    None => summary.push_str(" · packs ?"),
                },
                RunOutcome::NotInstalled => {}
                RunOutcome::Timeout => summary.push_str(" · packs timeout"),
                RunOutcome::Failed { .. } => summary.push_str(" · packs err"),
            }
            StackEntry::new("littlebit", health, summary)
        }
    }
}

fn free_council_entry(home: &std::path::Path) -> StackEntry {
    match run_with_timeout("free-council", &["seats", "list"], home, SEATS_TIMEOUT) {
        RunOutcome::NotInstalled => StackEntry::new("free-council", Health::Unknown, "not installed"),
        RunOutcome::Timeout => StackEntry::new("free-council", Health::Down, "timeout"),
        RunOutcome::Failed { code, stderr } => {
            let summary = if stderr.is_empty() {
                format!("exit {}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string()))
            } else {
                format!("exit {} · {stderr}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string()))
            };
            StackEntry::new("free-council", Health::Warn, summary)
        }
        RunOutcome::Ok(out) => match parse_free_council_seats(&out) {
            Some((ready, total)) if total > 0 => {
                let health = if ready > 0 { Health::Ok } else { Health::Warn };
                StackEntry::new("free-council", health, format!("{ready} ready / {total} providers"))
            }
            Some((ready, _)) => {
                let health = if ready > 0 { Health::Ok } else { Health::Warn };
                StackEntry::new("free-council", health, format!("{ready} ready"))
            }
            None => StackEntry::new("free-council", Health::Warn, "unparsed seats output"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_powerkit_plain_ok() {
        let reply = HttpReply { status: 200, body: "ok\n".to_string() };
        assert_eq!(summarize_health(&reply), (Health::Ok, "ok".to_string()));
    }

    #[test]
    fn parses_lobby_json_health() {
        let reply = HttpReply {
            status: 200,
            body: r#"{"ok":true,"service":"lobby-hub","version":"0.1.0","port":8790}"#.to_string(),
        };
        assert_eq!(summarize_health(&reply), (Health::Ok, "ok (lobby-hub 0.1.0)".to_string()));
    }

    #[test]
    fn json_not_ok_is_down() {
        let reply = HttpReply { status: 200, body: r#"{"ok":false}"#.to_string() };
        assert_eq!(summarize_health(&reply).0, Health::Down);
    }

    #[test]
    fn non_200_is_down() {
        let reply = HttpReply { status: 503, body: "busy".to_string() };
        assert_eq!(summarize_health(&reply), (Health::Down, "HTTP 503".to_string()));
    }

    #[test]
    fn mock_http_listener_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 512];
            let _ = sock.read(&mut req);
            let body = r#"{"ok":true,"service":"lobby-hub","version":"0.1.0"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes());
        });
        let reply = http_get(&addr, "/health", Duration::from_millis(800)).unwrap();
        handle.join().unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(summarize_health(&reply), (Health::Ok, "ok (lobby-hub 0.1.0)".to_string()));
    }

    #[test]
    fn closed_port_is_down() {
        // Bind then drop to obtain a port that nothing listens on.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        drop(listener);
        let err = http_get(&addr, "/health", Duration::from_millis(200)).unwrap_err();
        assert!(short_error(&err).contains("refused") || !err.is_empty());
    }

    #[test]
    fn parses_littlebit_status_json() {
        let sample = r#"{
            "linux": {"running": true, "port": 11435, "model_path": "/m/qwen.gguf"},
            "s25_ultra_bridge": {"running": false, "port": 11436}
        }"#;
        let (health, summary) = parse_littlebit_status(sample).unwrap();
        assert_eq!(health, Health::Ok);
        assert_eq!(summary, "linux running :11435, s25 stopped");

        let stopped =
            r#"{"linux": {"running": false, "port": 11435}, "s25_ultra_bridge": {"running": false, "port": 11436}}"#;
        let (health, summary) = parse_littlebit_status(stopped).unwrap();
        assert_eq!(health, Health::Warn);
        assert!(summary.contains("linux stopped"));
        assert!(parse_littlebit_status("not json").is_none());
    }

    #[test]
    fn parses_littlebit_packs_json() {
        assert_eq!(parse_littlebit_packs(r#"{"packs": []}"#), Some(0));
        assert_eq!(parse_littlebit_packs(r#"{"packs": [{}, {}, {}]}"#), Some(3));
        assert_eq!(parse_littlebit_packs(r#"{"other": 1}"#), None);
    }

    #[test]
    fn parses_free_council_seats_text() {
        let text = "Seats: 3 ready of 13 providers\nREADY openrouter   key ...\n  -   groq  no key\n";
        assert_eq!(parse_free_council_seats(text), Some((3, 13)));
        assert_eq!(parse_free_council_seats("Seats: 0 ready of 13 providers\n"), Some((0, 13)));
        assert_eq!(parse_free_council_seats("garbage"), None);
    }

    #[test]
    fn missing_binary_reports_not_installed() {
        let outcome = run_with_timeout(
            "definitely-not-a-real-binary-xyz",
            &[],
            std::path::Path::new("."),
            Duration::from_millis(200),
        );
        assert_eq!(outcome, RunOutcome::NotInstalled);
    }

    #[test]
    fn bounded_run_ok_and_failed() {
        let ok = run_with_timeout("sh", &["-c", "echo hello"], std::path::Path::new("."), Duration::from_secs(2));
        assert_eq!(ok, RunOutcome::Ok("hello\n".to_string()));
        let fail =
            run_with_timeout("sh", &["-c", "echo bad >&2; exit 7"], std::path::Path::new("."), Duration::from_secs(2));
        assert_eq!(fail, RunOutcome::Failed { code: Some(7), stderr: "bad".to_string() });
    }

    #[test]
    fn timeout_kills_child() {
        let outcome = run_with_timeout("sh", &["-c", "sleep 5"], std::path::Path::new("."), Duration::from_millis(150));
        assert_eq!(outcome, RunOutcome::Timeout);
    }

    #[test]
    fn toggle_starts_disabled_with_placeholders() {
        let mut st = StackState::new(false, PathBuf::from("."));
        assert_eq!(st.entries.len(), ENTRY_NAMES.len());
        assert_eq!(st.entries[0].health, Health::Unknown);
        st.toggle();
        assert!(st.enabled);
    }
}
