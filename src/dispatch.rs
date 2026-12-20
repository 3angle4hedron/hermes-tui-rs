//! The pure submitted-input dispatch decision, with two interchangeable backends:
//!
//! * the Rattle core (`rattle/core/src/main.rt`), spawned as a child process and
//!   spoken to over the `HT1 SUBMIT` stdin/stdout wire (`WIRE.md`), and
//! * the Rust twin in this module, used in-process on targets Rattle does not
//!   emit for (non-x86_64 Linux) and whenever the Rattle binary is absent or
//!   fails to answer.
//!
//! The decision is the mode-transition verdict (ignore / busy notice / proceed)
//! and the command-line parse of a submitted input line: `/help`, `/quit`,
//! `/exit`, `/clear`, `/profile [name]`, `/model [name|-]`, `/resume [id]`,
//! `/stack`, `/mode [chat|plan|build|auto]`, `/style [<name>|custom <text>|-]`,
//! `/approve [once|session|always|deny|<answer>]`,
//! `/reasoning [on|off]`, `/errors [status|jobs|fix <id>|report <id>]`,
//! `/sessions [verb] [args]`, `/usage [overview|analytics [days]|insights [days]|pause [reason]|resume]`,
//! `/spend [<window>|savings [<window>]|report [<window>] [by <dim>]|scan]`,
//! `/starmap [all|agents|skills|memory|links] [query]`,
//! `/import [list [agent|codex] [limit]|preview <n>|<n>|--apply <n>|--apply <agent|codex> <path>]`,
//! `/cron [verb] [args]`,
//! `/inbox [verb] [args]`,
//! a plain message, or an unknown command. Executing the action stays in `app.rs`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Largest request body the wire accepts (input above it earns `ERR too_large`).
pub const MAX_REQUEST_BYTES: usize = 1 << 20;

/// One parsed command line's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    /// `/help`.
    Help,
    /// `/quit` or `/exit`.
    Quit,
    /// `/clear`.
    Clear,
    /// `/profile` with no argument: list profiles.
    ProfileList,
    /// `/profile <name>`: switch to the named profile.
    ProfileSwitch(String),
    /// `/model` with no argument: show the model.
    ModelShow,
    /// `/model -`: clear the override.
    ModelClear,
    /// `/model <name>`: set the override.
    ModelSet(String),
    /// `/resume` with no argument: print usage.
    ResumeUsage,
    /// `/resume <id>`: resume that session on the next message.
    ResumeSet(String),
    /// `/stack`: toggle the stack panel.
    StackToggle,
    /// `/mode [chat|plan|build|auto]`: show or set the session agent mode.
    Mode(String),
    /// `/style [<name>|custom <text>|-]`: show or set the session writing style.
    Style(String),
    /// `/approve [choice|answer]`: list or answer the pending approval/clarify card.
    Approve(String),
    /// `/reasoning [on|off]`: show or hide reasoning blocks.
    Reasoning(String),
    /// `/errors`: list jobs.
    ErrorsList,
    /// `/errors status` or `/errors jobs`.
    ErrorsJobs,
    /// `/errors fix <id>`.
    ErrorsFix(String),
    /// `/errors report <id>`.
    ErrorsReport(String),
    /// `/errors` with an unknown or malformed subcommand.
    ErrorsUsage,
    /// `/sessions [verb] [args]`: saved-session management.
    Sessions(String),
    /// `/usage [verb] [args]`: command center — overview, pause/resume, analytics, insights.
    Usage(String),
    /// `/spend [verb] [args]`: spend report — totals, breakdowns, savings, burn, budget.
    Spend(String),
    /// `/starmap [view] [query]`: skills/memory/agents graph.
    Starmap(String),
    /// `/import [verb] [args]`: session import from an agent CLI / Codex.
    Import(String),
    /// `/cron [verb] [args]`: routines — CRUD, pause/resume, trigger, history.
    Cron(String),
    /// `/inbox [verb] [args]`: cron delivery to the inbox.
    Inbox(String),
    /// Any other `/...` command.
    Unknown(String),
}

/// The decision for one submitted input line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitAction {
    /// Nothing happens (empty input, or input while busy and the notice was shown).
    Ignore,
    /// A turn is running: show the busy notice once.
    Busy,
    /// Start a turn with the trimmed message text.
    Message(String),
    /// Run a `/command`.
    Command(CommandAction),
}

/// Which backend answered the last decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The Rattle core process.
    Rattle,
    /// The in-process Rust twin.
    Twin,
}

// ---------------------------------------------------------------- twin decision

/// The pure decision in Rust: mode verdict plus command-line parse.
pub fn twin_decide(running: bool, busy_notice_shown: bool, raw: &str) -> SubmitAction {
    if running {
        if !raw.trim().is_empty() && !busy_notice_shown {
            return SubmitAction::Busy;
        }
        return SubmitAction::Ignore;
    }
    let text = raw.trim();
    if text.is_empty() {
        return SubmitAction::Ignore;
    }
    if text.starts_with('/') {
        return SubmitAction::Command(parse_command(text));
    }
    SubmitAction::Message(text.to_string())
}

fn parse_command(text: &str) -> CommandAction {
    let mut parts = text.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).unwrap_or("");
    match cmd {
        "/help" => CommandAction::Help,
        "/quit" | "/exit" => CommandAction::Quit,
        "/clear" => CommandAction::Clear,
        "/profile" => {
            if arg.is_empty() {
                CommandAction::ProfileList
            } else {
                CommandAction::ProfileSwitch(arg.to_string())
            }
        }
        "/model" => {
            if arg.is_empty() {
                CommandAction::ModelShow
            } else if arg == "-" {
                CommandAction::ModelClear
            } else {
                CommandAction::ModelSet(arg.to_string())
            }
        }
        "/resume" => {
            if arg.is_empty() {
                CommandAction::ResumeUsage
            } else {
                CommandAction::ResumeSet(arg.to_string())
            }
        }
        "/stack" => CommandAction::StackToggle,
        "/mode" => CommandAction::Mode(arg.to_string()),
        "/style" => CommandAction::Style(arg.to_string()),
        "/approve" => CommandAction::Approve(arg.to_string()),
        "/reasoning" => CommandAction::Reasoning(arg.to_string()),
        "/errors" => {
            let parts: Vec<&str> = arg.split_whitespace().collect();
            match parts.as_slice() {
                [] => CommandAction::ErrorsList,
                ["status"] | ["jobs"] => CommandAction::ErrorsJobs,
                ["fix", id] => CommandAction::ErrorsFix((*id).to_string()),
                ["report", id] => CommandAction::ErrorsReport((*id).to_string()),
                _ => CommandAction::ErrorsUsage,
            }
        }
        "/sessions" => CommandAction::Sessions(arg.to_string()),
        "/usage" => CommandAction::Usage(arg.to_string()),
        "/spend" => CommandAction::Spend(arg.to_string()),
        "/starmap" => CommandAction::Starmap(arg.to_string()),
        "/import" => CommandAction::Import(arg.to_string()),
        "/cron" => CommandAction::Cron(arg.to_string()),
        "/inbox" => CommandAction::Inbox(arg.to_string()),
        _ => CommandAction::Unknown(cmd.to_string()),
    }
}

// ---------------------------------------------------------------- wire helpers

/// Encode text as lowercase hex pairs.
pub fn hex_encode(s: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

fn nibble(c: u8) -> Option<u8> {
    if c.is_ascii_digit() {
        Some(c - b'0')
    } else if (b'a'..=b'f').contains(&c) {
        Some(c - b'a' + 10)
    } else {
        None
    }
}

/// Decode lowercase hex pairs to UTF-8 text.
pub fn hex_decode(s: &str) -> Result<String, &'static str> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return Err("bad_hex");
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i < b.len() {
        let hi = nibble(b[i]).ok_or("bad_hex")?;
        let lo = nibble(b[i + 1]).ok_or("bad_hex")?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    String::from_utf8(out).map_err(|_| "bad_utf8")
}

// ---------------------------------------------------------------- request codec

/// Encode one submit request.
pub fn encode_request(running: bool, busy_notice_shown: bool, raw: &str) -> String {
    format!(
        "HT1 SUBMIT\nRUNNING {}\nBUSY {}\nINPUT {}\n",
        if running { 1 } else { 0 },
        if busy_notice_shown { 1 } else { 0 },
        hex_encode(raw)
    )
}

fn parse_flag(text: &str) -> Result<bool, &'static str> {
    match text {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err("bad_flag"),
    }
}

/// Parse one submit request. Every deviation is an error code, never a guess.
pub fn decode_request(input: &str) -> Result<(bool, bool, String), &'static str> {
    let body = input.strip_suffix('\n').ok_or("bad_header")?;
    let mut lines = body.split('\n');
    if lines.next() != Some("HT1 SUBMIT") {
        return Err("bad_header");
    }
    let run_line = lines.next().ok_or("bad_running")?;
    let run_text = run_line.strip_prefix("RUNNING ").ok_or("bad_running")?;
    let running = parse_flag(run_text).map_err(|_| "bad_running")?;
    let busy_line = lines.next().ok_or("bad_busy")?;
    let busy_text = busy_line.strip_prefix("BUSY ").ok_or("bad_busy")?;
    let busy = parse_flag(busy_text).map_err(|_| "bad_busy")?;
    let input_line = lines.next().ok_or("bad_input")?;
    let input_hex = input_line.strip_prefix("INPUT ").ok_or("bad_input")?;
    let text = hex_decode(input_hex)?;
    if lines.next().is_some() {
        return Err("trailing_data");
    }
    Ok((running, busy, text))
}

// ---------------------------------------------------------------- response codec

/// Encode one decision response.
pub fn encode_response(action: &SubmitAction) -> String {
    let mut out = String::from("OK\n");
    match action {
        SubmitAction::Ignore => out.push_str("IGNORE\n"),
        SubmitAction::Busy => out.push_str("BUSY\n"),
        SubmitAction::Message(t) => {
            out.push_str("MESSAGE ");
            out.push_str(&hex_encode(t));
            out.push('\n');
        }
        SubmitAction::Command(cmd) => match cmd {
            CommandAction::Help => out.push_str("CMD HELP\n"),
            CommandAction::Quit => out.push_str("CMD QUIT\n"),
            CommandAction::Clear => out.push_str("CMD CLEAR\n"),
            CommandAction::ProfileList => out.push_str("CMD PROFILE_LIST\n"),
            CommandAction::ProfileSwitch(t) => {
                out.push_str("CMD PROFILE_SWITCH ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::ModelShow => out.push_str("CMD MODEL_SHOW\n"),
            CommandAction::ModelClear => out.push_str("CMD MODEL_CLEAR\n"),
            CommandAction::ModelSet(t) => {
                out.push_str("CMD MODEL_SET ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::ResumeUsage => out.push_str("CMD RESUME_USAGE\n"),
            CommandAction::ResumeSet(t) => {
                out.push_str("CMD RESUME_SET ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::StackToggle => out.push_str("CMD STACK_TOGGLE\n"),
            CommandAction::Mode(t) => {
                out.push_str("CMD MODE ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Style(t) => {
                out.push_str("CMD STYLE ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Approve(t) => {
                out.push_str("CMD APPROVE ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Reasoning(t) => {
                out.push_str("CMD REASONING ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::ErrorsList => out.push_str("CMD ERRORS_LIST\n"),
            CommandAction::ErrorsJobs => out.push_str("CMD ERRORS_JOBS\n"),
            CommandAction::ErrorsFix(t) => {
                out.push_str("CMD ERRORS_FIX ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::ErrorsReport(t) => {
                out.push_str("CMD ERRORS_REPORT ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::ErrorsUsage => out.push_str("CMD ERRORS_USAGE\n"),
            CommandAction::Sessions(t) => {
                out.push_str("CMD SESSIONS ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Usage(t) => {
                out.push_str("CMD USAGE ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Spend(t) => {
                out.push_str("CMD SPEND ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Starmap(t) => {
                out.push_str("CMD STARMAP ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Import(t) => {
                out.push_str("CMD IMPORT ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Cron(t) => {
                out.push_str("CMD CRON ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Inbox(t) => {
                out.push_str("CMD INBOX ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
            CommandAction::Unknown(t) => {
                out.push_str("CMD UNKNOWN ");
                out.push_str(&hex_encode(t));
                out.push('\n');
            }
        },
    }
    out
}

fn hex_action(text: &str, build: fn(String) -> CommandAction) -> Result<CommandAction, &'static str> {
    Ok(build(hex_decode(text)?))
}

fn parse_action_line(line: &str) -> Result<SubmitAction, &'static str> {
    if line == "IGNORE" {
        return Ok(SubmitAction::Ignore);
    }
    if line == "BUSY" {
        return Ok(SubmitAction::Busy);
    }
    if let Some(rest) = line.strip_prefix("MESSAGE ") {
        return Ok(SubmitAction::Message(hex_decode(rest)?));
    }
    let cmd = if line == "CMD HELP" {
        CommandAction::Help
    } else if line == "CMD QUIT" {
        CommandAction::Quit
    } else if line == "CMD CLEAR" {
        CommandAction::Clear
    } else if line == "CMD PROFILE_LIST" {
        CommandAction::ProfileList
    } else if let Some(rest) = line.strip_prefix("CMD PROFILE_SWITCH ") {
        hex_action(rest, CommandAction::ProfileSwitch)?
    } else if line == "CMD MODEL_SHOW" {
        CommandAction::ModelShow
    } else if line == "CMD MODEL_CLEAR" {
        CommandAction::ModelClear
    } else if let Some(rest) = line.strip_prefix("CMD MODEL_SET ") {
        hex_action(rest, CommandAction::ModelSet)?
    } else if line == "CMD RESUME_USAGE" {
        CommandAction::ResumeUsage
    } else if let Some(rest) = line.strip_prefix("CMD RESUME_SET ") {
        hex_action(rest, CommandAction::ResumeSet)?
    } else if line == "CMD STACK_TOGGLE" {
        CommandAction::StackToggle
    } else if let Some(rest) = line.strip_prefix("CMD MODE ") {
        hex_action(rest, CommandAction::Mode)?
    } else if let Some(rest) = line.strip_prefix("CMD STYLE ") {
        hex_action(rest, CommandAction::Style)?
    } else if let Some(rest) = line.strip_prefix("CMD APPROVE ") {
        hex_action(rest, CommandAction::Approve)?
    } else if let Some(rest) = line.strip_prefix("CMD REASONING ") {
        hex_action(rest, CommandAction::Reasoning)?
    } else if line == "CMD ERRORS_LIST" {
        CommandAction::ErrorsList
    } else if line == "CMD ERRORS_JOBS" {
        CommandAction::ErrorsJobs
    } else if let Some(rest) = line.strip_prefix("CMD ERRORS_FIX ") {
        hex_action(rest, CommandAction::ErrorsFix)?
    } else if let Some(rest) = line.strip_prefix("CMD ERRORS_REPORT ") {
        hex_action(rest, CommandAction::ErrorsReport)?
    } else if line == "CMD ERRORS_USAGE" {
        CommandAction::ErrorsUsage
    } else if let Some(rest) = line.strip_prefix("CMD SESSIONS ") {
        hex_action(rest, CommandAction::Sessions)?
    } else if let Some(rest) = line.strip_prefix("CMD USAGE ") {
        hex_action(rest, CommandAction::Usage)?
    } else if let Some(rest) = line.strip_prefix("CMD SPEND ") {
        hex_action(rest, CommandAction::Spend)?
    } else if let Some(rest) = line.strip_prefix("CMD STARMAP ") {
        hex_action(rest, CommandAction::Starmap)?
    } else if let Some(rest) = line.strip_prefix("CMD IMPORT ") {
        hex_action(rest, CommandAction::Import)?
    } else if let Some(rest) = line.strip_prefix("CMD CRON ") {
        hex_action(rest, CommandAction::Cron)?
    } else if let Some(rest) = line.strip_prefix("CMD INBOX ") {
        hex_action(rest, CommandAction::Inbox)?
    } else if let Some(rest) = line.strip_prefix("CMD UNKNOWN ") {
        hex_action(rest, CommandAction::Unknown)?
    } else {
        return Err("bad_header");
    };
    Ok(SubmitAction::Command(cmd))
}

/// Parse one decision response.
pub fn decode_response(input: &str) -> Result<SubmitAction, &'static str> {
    let body = input.strip_suffix('\n').ok_or("bad_header")?;
    let mut lines = body.split('\n');
    if lines.next() != Some("OK") {
        return Err("bad_header");
    }
    let line = lines.next().ok_or("short_body")?;
    if lines.next().is_some() {
        return Err("trailing_data");
    }
    parse_action_line(line)
}

/// Request bytes -> response text, as the twin binary answers them.
pub fn handle_bytes(buf: &[u8]) -> String {
    if buf.len() > MAX_REQUEST_BYTES {
        return "ERR too_large\n".to_string();
    }
    match std::str::from_utf8(buf) {
        Ok(text) => match decode_request(text) {
            Ok((running, busy, raw)) => encode_response(&twin_decide(running, busy, &raw)),
            Err(code) => format!("ERR {code}\n"),
        },
        Err(_) => "ERR bad_utf8\n".to_string(),
    }
}

// ---------------------------------------------------------------- Rattle backend

/// Where the built Rattle core lives: `LOBOTOMY_TUI_RATTLE_BIN`, then a
/// `lobotomy-tui-rattle` sibling of the running binary, then the repo build
/// path (`rattle/build/lobotomy-tui-rattle`).
pub fn rattle_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LOBOTOMY_TUI_RATTLE_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("lobotomy-tui-rattle");
        if p.is_file() {
            return Some(p);
        }
    }
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("rattle/build/lobotomy-tui-rattle");
    if p.is_file() {
        return Some(p);
    }
    None
}

/// One process call per submitted-input decision.
pub fn rattle_decide(bin: &Path, running: bool, busy_notice_shown: bool, raw: &str) -> Result<SubmitAction, String> {
    let request = encode_request(running, busy_notice_shown, raw);
    if request.len() > MAX_REQUEST_BYTES {
        return Err("request too_large".to_string());
    }
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", bin.display()))?;
    {
        let stdin = child.stdin.as_mut().ok_or("no stdin pipe")?;
        stdin.write_all(request.as_bytes()).map_err(|e| format!("write request: {e}"))?;
    }
    let output = child.wait_with_output().map_err(|e| format!("wait: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "rattle core exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| "response bad_utf8".to_string())?;
    decode_response(text).map_err(|code| format!("response {code}"))
}

/// Rattle emits static x86-64 Linux only; every other target stays on the twin.
pub fn rattle_supported() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64"))
}

/// `LOBOTOMY_TUI_CORE=twin|rattle` overrides; by default the Rattle binary is
/// used on x86-64 Linux when present, else the twin.
pub fn default_backend() -> Backend {
    match std::env::var("LOBOTOMY_TUI_CORE").ok().as_deref() {
        Some("twin") => Backend::Twin,
        Some("rattle") => {
            if rattle_supported() && rattle_bin().is_some() {
                Backend::Rattle
            } else {
                Backend::Twin
            }
        }
        _ => {
            if rattle_supported() && rattle_bin().is_some() {
                Backend::Rattle
            } else {
                Backend::Twin
            }
        }
    }
}

/// The decision `app.rs` calls: Rattle when available, the twin as fallback.
pub fn decide_submit(running: bool, busy_notice_shown: bool, raw: &str) -> SubmitAction {
    if default_backend() == Backend::Rattle
        && let Some(bin) = rattle_bin()
        && let Ok(action) = rattle_decide(&bin, running, busy_notice_shown, raw)
    {
        return action;
    }
    twin_decide(running, busy_notice_shown, raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twin_decides_mode_and_commands() {
        assert_eq!(twin_decide(false, false, "  "), SubmitAction::Ignore);
        assert_eq!(twin_decide(true, false, "hello"), SubmitAction::Busy);
        assert_eq!(twin_decide(true, true, "hello"), SubmitAction::Ignore);
        assert_eq!(twin_decide(false, false, " /help "), SubmitAction::Command(CommandAction::Help));
        assert_eq!(
            twin_decide(false, false, "/profile  dev "),
            SubmitAction::Command(CommandAction::ProfileSwitch("dev".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/errors fix abc"),
            SubmitAction::Command(CommandAction::ErrorsFix("abc".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/mode plan"),
            SubmitAction::Command(CommandAction::Mode("plan".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/mode"), SubmitAction::Command(CommandAction::Mode(String::new())));
        assert_eq!(
            twin_decide(false, false, "/style concise"),
            SubmitAction::Command(CommandAction::Style("concise".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/style"), SubmitAction::Command(CommandAction::Style(String::new())));
        assert_eq!(
            twin_decide(false, false, "/approve once"),
            SubmitAction::Command(CommandAction::Approve("once".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/approve "),
            SubmitAction::Command(CommandAction::Approve(String::new()))
        );
        assert_eq!(
            twin_decide(false, false, "/reasoning off"),
            SubmitAction::Command(CommandAction::Reasoning("off".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/reasoning"),
            SubmitAction::Command(CommandAction::Reasoning(String::new()))
        );
        assert_eq!(
            twin_decide(false, false, "/sessions list 5"),
            SubmitAction::Command(CommandAction::Sessions("list 5".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/sessions"),
            SubmitAction::Command(CommandAction::Sessions(String::new()))
        );
        assert_eq!(
            twin_decide(false, false, "/usage pause deploy freeze"),
            SubmitAction::Command(CommandAction::Usage("pause deploy freeze".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/usage"), SubmitAction::Command(CommandAction::Usage(String::new())));
        assert_eq!(
            twin_decide(false, false, "/spend savings 30d"),
            SubmitAction::Command(CommandAction::Spend("savings 30d".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/spend"), SubmitAction::Command(CommandAction::Spend(String::new())));
        assert_eq!(
            twin_decide(false, false, "/starmap skills rust"),
            SubmitAction::Command(CommandAction::Starmap("skills rust".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/starmap"), SubmitAction::Command(CommandAction::Starmap(String::new())));
        assert_eq!(
            twin_decide(false, false, "/import list agent 5"),
            SubmitAction::Command(CommandAction::Import("list agent 5".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/import --apply 2"),
            SubmitAction::Command(CommandAction::Import("--apply 2".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/import"), SubmitAction::Command(CommandAction::Import(String::new())));
        assert_eq!(
            twin_decide(false, false, "/cron list --all"),
            SubmitAction::Command(CommandAction::Cron("list --all".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/cron pause abc123 --apply"),
            SubmitAction::Command(CommandAction::Cron("pause abc123 --apply".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/cron"), SubmitAction::Command(CommandAction::Cron(String::new())));
        assert_eq!(
            twin_decide(false, false, "/inbox list 5"),
            SubmitAction::Command(CommandAction::Inbox("list 5".to_string()))
        );
        assert_eq!(
            twin_decide(false, false, "/inbox read 1 --apply"),
            SubmitAction::Command(CommandAction::Inbox("read 1 --apply".to_string()))
        );
        assert_eq!(twin_decide(false, false, "/inbox"), SubmitAction::Command(CommandAction::Inbox(String::new())));
        assert_eq!(twin_decide(false, false, "hello world"), SubmitAction::Message("hello world".to_string()));
    }

    #[test]
    fn wire_round_trips() {
        for action in [
            SubmitAction::Ignore,
            SubmitAction::Busy,
            SubmitAction::Message("héllo\nworld".to_string()),
            SubmitAction::Command(CommandAction::ProfileSwitch("beta".to_string())),
            SubmitAction::Command(CommandAction::ErrorsReport("id-9".to_string())),
            SubmitAction::Command(CommandAction::Approve("once".to_string())),
            SubmitAction::Command(CommandAction::Mode("auto".to_string())),
            SubmitAction::Command(CommandAction::Mode(String::new())),
            SubmitAction::Command(CommandAction::Style("custom terse, no emoji".to_string())),
            SubmitAction::Command(CommandAction::Style(String::new())),
            SubmitAction::Command(CommandAction::Reasoning("off".to_string())),
            SubmitAction::Command(CommandAction::Sessions("branch feature".to_string())),
            SubmitAction::Command(CommandAction::Sessions(String::new())),
            SubmitAction::Command(CommandAction::Usage("analytics 7".to_string())),
            SubmitAction::Command(CommandAction::Usage(String::new())),
            SubmitAction::Command(CommandAction::Spend("report 30d by provider".to_string())),
            SubmitAction::Command(CommandAction::Spend(String::new())),
            SubmitAction::Command(CommandAction::Starmap("links parity".to_string())),
            SubmitAction::Command(CommandAction::Starmap(String::new())),
            SubmitAction::Command(CommandAction::Import("list agent 5".to_string())),
            SubmitAction::Command(CommandAction::Import(String::new())),
            SubmitAction::Command(CommandAction::Cron("list --all".to_string())),
            SubmitAction::Command(CommandAction::Cron(String::new())),
            SubmitAction::Command(CommandAction::Inbox("list 5".to_string())),
            SubmitAction::Command(CommandAction::Inbox(String::new())),
            SubmitAction::Command(CommandAction::Unknown("/café".to_string())),
        ] {
            let text = encode_response(&action);
            assert_eq!(decode_response(&text).unwrap(), action);
        }
        let request = encode_request(true, false, "hi");
        assert_eq!(decode_request(&request).unwrap(), (true, false, "hi".to_string()));
    }

    #[test]
    fn handle_bytes_refuses_bad_requests() {
        assert_eq!(handle_bytes(b"nope\n"), "ERR bad_header\n");
        assert_eq!(handle_bytes(b"HT1 SUBMIT\nRUNNING 2\nBUSY 0\nINPUT \n"), "ERR bad_running\n");
        assert_eq!(handle_bytes(b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT zz\n"), "ERR bad_hex\n");
        assert_eq!(handle_bytes(b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT ff\n"), "ERR bad_utf8\n");
        assert_eq!(handle_bytes(b"HT1 SUBMIT\nRUNNING 0\nBUSY 0\nINPUT \nEXTRA\n"), "ERR trailing_data\n");
    }
}
