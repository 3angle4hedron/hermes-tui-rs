//! Application state: transcript blocks, multiline input editor, history,
//! commands, turn lifecycle and the status counters. No rendering here.

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::cron;
use crate::dispatch::{self, CommandAction, SubmitAction};
use crate::engine::{Engine, Turn, TurnMessage};
use crate::event::{ApprovalRequest, ClarifyRequest, Event, Tokens, session_id_from_stderr};
use crate::import;
use crate::inbox;
use crate::mentions::{self, MentionLimits};
use crate::mode::{AGENT_MODES, AgentMode};
use crate::sessions;
use crate::spend;
use crate::stack::StackState;
use crate::starmap;
use crate::style::{WRITING_STYLES, WritingStyle};
use crate::theme::Theme;
use crate::usage;

/// In-chat command help, shown by `/help`.
pub const COMMAND_HELP: &str = "\
/help              show this help
/quit              exit (or Ctrl-C on empty input)
/clear             clear the transcript and start a new session
/profile [name]    list profiles in ~/.lobotomy/profiles, or switch profile
/model [id]        show or set the model override (`/model -` clears it)
/resume <id|latest> resume a session on the next message
/stack             toggle the stack health panel
/mode [chat|plan|build|auto]  show or set the agent mode for this session
/style [concise|balanced|creative|formal|technical|academic|playful|persuasive|custom <text>|-]
                   show or set the writing style for this session (`-` resets to balanced)
/approve [once|session|always|deny|<answer>]  answer a pending approval or clarify card
/reasoning [on|off]  show or hide reasoning events in the chat
/errors [fix <id>|status]  report Lobotomy Labs errors via errfix (list, fix one, job status)
/sessions [list|search <q>|resume <id|latest>|rename <id> <title>|delete <id>|branch [name]|undo [N]|export <id> [fmt] [out]]
                   saved sessions: list, search, resume, rename, delete, branch, undo, export
/usage [overview|analytics [days]|insights [days]|pause [reason]|resume]
                   command center: overview, pause/resume, usage analytics, insights
/spend [<window>|savings [<window>]|report [<window>] [by <dim>]|scan]
                   spend report: totals, by model/provider/profile/session, savings, burn, budget
/starmap [all|agents|skills|memory|links] [query]
                   skills/memory/agents graph: totals, ASCII map, clusters, links
/import [list [agent|codex] [limit]|preview <n>|<n>|--apply <n>|--apply <agent|codex> <path>]
                   import sessions from an agent CLI / Codex (dry-run preview; --apply writes)
/cron [list [--all]|show <id>|create <schedule> <prompt> [--name N] [--deliver D] [--paused] [--apply]|edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]|pause <id> [--reason R] [--apply]|resume <id> [--apply]|trigger <id> [--apply]|remove <id> [--apply]|history [id] [limit]]
                   routines/cron: CRUD, pause/resume, trigger, run history (dry-run; --apply writes)
/inbox [list [limit]|show <n|id>|read <n|id>|unread <n|id>|read-all] [--apply]  cron inbox (dry-run; --apply writes)

@path              attach a file (Tab completes the path; contents go with the next message)

Enter submit · Shift+Enter or Ctrl+J newline · Tab complete @path
Up/Down history on the first/last input line · PgUp/PgDn or wheel scroll the chat
Ctrl-C stop the running turn, or quit on empty input · Esc stop the running turn";

/// Binary used for `/errors` (`ERRFIX_BIN` overrides it; default `errfix`).
fn errfix_bin() -> String {
    std::env::var("ERRFIX_BIN").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "errfix".to_string())
}

/// Run the errfix CLI with fixed argv and return stdout, or a plain install/exit message.
fn errfix_run(args: &[&str]) -> Result<String, String> {
    let bin = errfix_bin();
    let out = Command::new(&bin).args(args).output().map_err(|e| {
        format!("errfix is not installed ({e}) — install errfix-rs: sh ~/projects/errfix-rs/install.sh")
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg =
            if err.trim().is_empty() { String::from_utf8_lossy(&out.stdout).into_owned() } else { err.into_owned() };
        return Err(format!(
            "errfix exited {}: {}",
            out.status.code().unwrap_or(-1),
            msg.trim().chars().take(200).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn errfix_list() -> Result<String, String> {
    let text = errfix_run(&["scan", "--json"])?;
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("errfix scan returned invalid JSON: {e}"))?;
    let errors = v["errors"].as_array().cloned().unwrap_or_default();
    if errors.is_empty() {
        return Ok("Report errors — no open errors".to_string());
    }
    let mut lines =
        vec![format!("Report errors — {} open (fix: /errors fix <id> · jobs: /errors status)", errors.len())];
    for e in errors.iter().take(60) {
        let sev = e["severity"].as_str().unwrap_or("error");
        lines.push(format!(
            "  {:5} ×{:<3} {}  [{}] {}",
            if sev == "error" { "ERROR" } else { "WARN" },
            e["occurrences"].as_u64().unwrap_or(0),
            e["id"].as_str().unwrap_or(""),
            e["source"].as_str().unwrap_or(""),
            e["title"].as_str().unwrap_or("")
        ));
    }
    Ok(lines.join(
        "
",
    ))
}

fn errfix_jobs() -> Result<String, String> {
    let text = errfix_run(&["fix", "--status", "--json"])?;
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("errfix jobs returned invalid JSON: {e}"))?;
    let jobs = v["jobs"].as_array().cloned().unwrap_or_default();
    if jobs.is_empty() {
        return Ok("errfix jobs — none".to_string());
    }
    let mut lines = vec![format!("errfix jobs — {}", jobs.len())];
    for j in &jobs {
        lines.push(format!(
            "  {:<9} {}  {}  {}",
            j["status"].as_str().unwrap_or(""),
            j["id"].as_str().unwrap_or(""),
            j["kind"].as_str().unwrap_or(""),
            j["title"].as_str().unwrap_or("")
        ));
        if let Some(r) = j["reason"].as_str().filter(|r| !r.is_empty()) {
            lines.push(format!("            {r}"));
        }
    }
    Ok(lines.join(
        "
",
    ))
}

fn errfix_fix(id: &str) -> Result<String, String> {
    let safe = !id.is_empty()
        && id.len() <= 80
        && id.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
    if !safe {
        return Err(format!("invalid error id: {id}"));
    }
    let text = errfix_run(&["fix", id, "--yes", "--json"])?;
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("errfix fix returned invalid JSON: {e}"))?;
    let jobs = v["jobs"].as_array().cloned().unwrap_or_default();
    if jobs.is_empty() {
        let notes: Vec<String> = v["notes"]
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        return Ok(format!(
            "errfix fix {} — {}",
            id,
            if notes.is_empty() { "no job".to_string() } else { notes.join("; ") }
        ));
    }
    let mut lines = Vec::new();
    for j in &jobs {
        lines.push(format!(
            "{} {}  {}",
            j["status"].as_str().unwrap_or(""),
            j["id"].as_str().unwrap_or(""),
            j["reason"].as_str().unwrap_or("")
        ));
    }
    Ok(lines.join("\n"))
}

/// CLI-derived configuration for one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    /// Lobotomy Labs profile.
    pub profile: String,
    /// Model override passed to `lobotomy chat --model`.
    pub model: Option<String>,
    /// Model label shown before the first result.
    pub model_label: String,
    /// Agent mode for this session.
    pub mode: AgentMode,
    /// Writing style for this session.
    pub style: WritingStyle,
    /// Working directory for the child process and `@file` paths.
    pub cwd: PathBuf,
    /// Path or name of the `lobotomy` binary.
    pub lobotomy: PathBuf,
    /// Session id (or `latest`) passed as `--resume` on the first message.
    pub resume: Option<String>,
    /// Start with the stack panel shown.
    pub stack_enabled: bool,
}

/// The result half of a tool card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResultView {
    /// Tool output (may be long).
    pub output: String,
    /// Whether the tool call failed.
    pub is_error: bool,
    /// Duration reported by Lobotomy Labs.
    pub duration_ms: Option<u64>,
}

/// An approval request shown as a card in the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCard {
    /// Request id from the child process.
    pub id: Option<String>,
    /// Command or tool call waiting for a decision.
    pub command: String,
    /// Human explanation of the request.
    pub description: String,
    /// Whether "session" is offered.
    pub allow_session: bool,
    /// Whether "always" is offered.
    pub allow_permanent: bool,
    /// Decision recorded by `/approve`; `None` while pending.
    pub decision: Option<String>,
}

/// A clarify question shown as a card in the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClarifyCard {
    /// Prompt id from the child process.
    pub id: Option<String>,
    /// Question text.
    pub question: String,
    /// Suggested answers.
    pub choices: Vec<String>,
    /// Whether several choices may be picked.
    pub multi_select: bool,
    /// Answer recorded by `/approve`; `None` while pending.
    pub answer: Option<String>,
}

/// One chat transcript block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// User message, as typed.
    User(String),
    /// Assistant text (Markdown), accumulated from `text` deltas.
    Assistant(String),
    /// Reasoning / thinking deltas, shown when `/reasoning` is on.
    Reasoning(String),
    /// Approval request card.
    Approval(ApprovalCard),
    /// Clarify question card.
    Clarify(ClarifyCard),
    /// Tool call card.
    Tool {
        /// Tool name.
        name: String,
        /// Call id used to pair `tool_use` with `tool_result`.
        id: Option<String>,
        /// Formatted arguments.
        args: String,
        /// Result, once the `tool_result` arrived.
        result: Option<ToolResultView>,
    },
    /// Error card.
    Error(String),
    /// Informational line (commands, session id, notices).
    Info(String),
}

/// Multiline input editor with a byte cursor that always sits on a char boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// Full text, lines separated by `\n`.
    pub text: String,
    /// Cursor byte offset into `text`.
    pub cursor: usize,
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(j, _)| j).unwrap_or(0)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
}

fn line_start(s: &str, i: usize) -> usize {
    s[..i].rfind('\n').map(|j| j + 1).unwrap_or(0)
}

fn line_end(s: &str, i: usize) -> usize {
    s[i..].find('\n').map(|j| i + j).unwrap_or(s.len())
}

impl Input {
    /// Empty input.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the text and move the cursor to the end.
    pub fn set_text(&mut self, text: String) {
        self.text = text;
        self.cursor = self.text.len();
    }

    /// True when there is no text.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Insert one character at the cursor.
    pub fn insert_char(&mut self, ch: char) {
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    /// Insert a string at the cursor (newlines kept, `\r\n` normalized).
    pub fn insert_str(&mut self, s: &str) {
        let norm = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &norm);
        self.cursor += norm.len();
    }

    /// Delete the character before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = prev_boundary(&self.text, self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
    }

    /// Delete the character after the cursor.
    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = next_boundary(&self.text, self.cursor);
        self.text.replace_range(self.cursor..next, "");
    }

    /// Move one character left.
    pub fn left(&mut self) {
        if self.cursor > 0 {
            self.cursor = prev_boundary(&self.text, self.cursor);
        }
    }

    /// Move one character right.
    pub fn right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor = next_boundary(&self.text, self.cursor);
        }
    }

    /// Move to the start of the current line.
    pub fn home(&mut self) {
        self.cursor = line_start(&self.text, self.cursor);
    }

    /// Move to the end of the current line.
    pub fn end(&mut self) {
        self.cursor = line_end(&self.text, self.cursor);
    }

    /// Move up one line, keeping the display column. Returns false on the first line.
    pub fn move_up(&mut self) -> bool {
        let ls = line_start(&self.text, self.cursor);
        if ls == 0 {
            return false;
        }
        let col = self.text[ls..self.cursor].chars().count();
        let prev_end = ls - 1;
        let prev_start = line_start(&self.text, prev_end);
        let mut idx = prev_start;
        let mut seen = 0usize;
        while idx < prev_end && seen < col {
            idx = next_boundary(&self.text, idx);
            seen += 1;
        }
        self.cursor = idx;
        true
    }

    /// Move down one line, keeping the display column. Returns false on the last line.
    pub fn move_down(&mut self) -> bool {
        let le = line_end(&self.text, self.cursor);
        if le >= self.text.len() {
            return false;
        }
        let ls = line_start(&self.text, self.cursor);
        let col = self.text[ls..self.cursor].chars().count();
        let next_start = le + 1;
        let next_end = line_end(&self.text, next_start);
        let mut idx = next_start;
        let mut seen = 0usize;
        while idx < next_end && seen < col {
            idx = next_boundary(&self.text, idx);
            seen += 1;
        }
        self.cursor = idx;
        true
    }

    /// Zero-based line index of the cursor.
    pub fn cursor_line(&self) -> usize {
        self.text[..self.cursor].matches('\n').count()
    }

    /// Display width of the text before the cursor on its line.
    pub fn cursor_col(&self) -> usize {
        let ls = line_start(&self.text, self.cursor);
        UnicodeWidthStr::width(&self.text[ls..self.cursor])
    }

    /// Lines of the input.
    pub fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }
}

/// Format tool arguments (an optional JSON object) as `key=value` pairs.
pub fn format_tool_args(input: Option<&Value>) -> String {
    let Some(v) = input else { return String::new() };
    if let Some(obj) = v.as_object() {
        let mut parts = Vec::with_capacity(obj.len());
        for (k, val) in obj {
            let rendered = match val {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            parts.push(format!("{k}={rendered}"));
        }
        parts.join(", ")
    } else if v.is_null() {
        String::new()
    } else {
        v.to_string()
    }
}

/// One-line description of a pending approval or clarify card, for `/approve`.
fn describe_pending(block: &Block) -> String {
    match block {
        Block::Approval(c) => {
            let id = c.id.as_deref().unwrap_or("pending");
            let mut opts = vec!["once", "deny"];
            if c.allow_session {
                opts.push("session");
            }
            if c.allow_permanent {
                opts.push("always");
            }
            let mut line = format!("pending approval {id} · {} · /approve <{}>", c.command, opts.join("|"));
            if !c.description.is_empty() {
                line.push_str(&format!(" · {}", c.description));
            }
            line
        }
        Block::Clarify(c) => {
            let id = c.id.as_deref().unwrap_or("question");
            let mut line = format!("pending clarify {id} · {} · /approve <answer>", c.question);
            if !c.choices.is_empty() {
                line.push_str(&format!(" · choices: {}", c.choices.join(", ")));
            }
            line
        }
        _ => "no pending approval or clarify card".to_string(),
    }
}

/// Truncate to `max` characters, appending `…` when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// List profile directory names under `~/.lobotomy/profiles` (hidden dirs skipped).
pub fn list_profiles(home: &std::path::Path) -> Vec<String> {
    let dir = home.join(".lobotomy").join("profiles");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// Shorten a path for the header by replacing the home prefix with `~`.
pub fn short_path(path: &std::path::Path, home: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Comma-grouped integer.
pub fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    let len = s.len();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format a cost in USD.
pub fn fmt_cost(cost: f64) -> String {
    format!("${cost:.4}")
}

struct TabCycle {
    typed: String,
    candidates: Vec<String>,
    index: usize,
    token_start: usize,
}

/// Full application state.
pub struct App {
    /// Static configuration from the CLI.
    pub config: AppConfig,
    /// Active theme.
    pub theme: Theme,
    /// Home directory used for profiles and the stack panel.
    pub home: PathBuf,
    /// Transcript blocks.
    pub blocks: Vec<Block>,
    /// Input editor.
    pub input: Input,
    /// Submitted user messages, oldest first.
    pub history: Vec<String>,
    /// Current history index while browsing.
    pub hist_idx: Option<usize>,
    draft: String,
    /// Active Lobotomy Labs profile.
    pub profile: String,
    /// Session id captured from the last `result`, reused as `--resume`.
    pub session_id: Option<String>,
    /// Explicit `/resume` target for the next message.
    pub resume_target: Option<String>,
    /// Model override passed to `lobotomy chat --model`.
    pub model_override: Option<String>,
    /// Model label shown in the header and status bar.
    pub model_label: String,
    initial_model_label: String,
    /// Agent mode for this session (`/mode`).
    pub mode: AgentMode,
    /// Writing style for this session (`/style`).
    pub style: WritingStyle,
    /// Free-text description used when the style is `custom`.
    pub style_custom: String,
    /// A turn is running.
    pub running: bool,
    /// The last turn reported a `result` event.
    pub turn_got_result: bool,
    turn_text_len: usize,
    turn_stderr: Vec<String>,
    stopped_note: bool,
    busy_notice_shown: bool,
    announced_session: bool,
    /// Start instant of the running (or last) turn.
    pub started: Option<Instant>,
    /// Elapsed time of the running (or last) turn.
    pub elapsed: Duration,
    /// Token counts from the last `result` (covers the session on resumed runs).
    pub tokens: Tokens,
    /// Sum of any cost fields reported by result events.
    pub cost_usd: Option<f64>,
    /// Turns started in this transcript.
    pub turns: u32,
    /// Render reasoning blocks in the chat (`/reasoning`).
    pub show_reasoning: bool,
    /// Answer recorded by `/approve` while a turn was running; sent on exit.
    queued_answer: Option<String>,
    /// Set by `/quit`, Ctrl-C on empty input, or the main loop.
    pub should_quit: bool,
    /// First visible chat line.
    pub scroll: usize,
    /// Follow the tail of the transcript.
    pub follow: bool,
    /// Chat viewport height, updated by the renderer.
    pub viewport: usize,
    /// Total rendered chat lines, updated by the renderer.
    pub total_lines: usize,
    /// Stack panel state.
    pub stack: StackState,
    engine: Engine,
    turn: Option<Turn>,
    /// Output of a background `/sessions` CLI command still running, if any.
    job: Option<Receiver<Block>>,
    tab: Option<TabCycle>,
}

impl App {
    /// Create the app. Starts a stack measurement when the panel is enabled.
    pub fn new(config: AppConfig, theme: Theme, home: PathBuf) -> Self {
        let engine =
            Engine::new(config.lobotomy.clone(), config.profile.clone(), config.model.clone(), config.cwd.clone());
        let mut stack = StackState::new(config.stack_enabled, home.clone());
        if config.stack_enabled {
            stack.refresh();
        }
        let profile = config.profile.clone();
        let model_override = config.model.clone();
        let model_label = config.model_label.clone();
        let initial_model_label = model_label.clone();
        let mode = config.mode;
        let style = config.style;
        let resume_target = config.resume.clone();
        let mut app = Self {
            profile,
            session_id: None,
            resume_target,
            model_override,
            model_label,
            initial_model_label,
            mode,
            style,
            style_custom: String::new(),
            config,
            theme,
            home,
            blocks: Vec::new(),
            input: Input::new(),
            history: Vec::new(),
            hist_idx: None,
            draft: String::new(),
            running: false,
            turn_got_result: false,
            turn_text_len: 0,
            turn_stderr: Vec::new(),
            stopped_note: false,
            busy_notice_shown: false,
            announced_session: false,
            started: None,
            elapsed: Duration::default(),
            tokens: Tokens::default(),
            cost_usd: None,
            turns: 0,
            show_reasoning: true,
            queued_answer: None,
            should_quit: false,
            scroll: 0,
            follow: true,
            viewport: 20,
            total_lines: 0,
            stack,
            engine,
            turn: None,
            job: None,
            tab: None,
        };
        app.blocks.push(Block::Info(format!(
            "lobotomy-tui {} · profile {} · /help for commands · @path attaches a file",
            crate::VERSION,
            app.profile
        )));
        app
    }

    /// Current working directory.
    pub fn cwd(&self) -> &std::path::Path {
        &self.config.cwd
    }

    /// Header connection label and state keyword: `ready`, `running`, `error`.
    pub fn connection(&self) -> &'static str {
        if self.running {
            "streaming"
        } else if self.blocks.last().is_some_and(|b| matches!(b, Block::Error(_))) {
            "error"
        } else {
            "ready"
        }
    }

    /// Short session id for the status bar.
    pub fn short_session(&self) -> String {
        match &self.session_id {
            Some(id) if id.chars().count() > 18 => {
                let head: String = id.chars().take(14).collect();
                format!("{head}…")
            }
            Some(id) => id.clone(),
            None => "new session".to_string(),
        }
    }

    /// Insert pasted text at the cursor.
    pub fn paste(&mut self, text: &str) {
        self.input.insert_str(text);
        self.tab = None;
    }

    /// Submit the input: run a command when it starts with `/`, else start a turn.
    pub fn submit(&mut self) {
        match dispatch::decide_submit(self.running, self.busy_notice_shown, &self.input.text) {
            SubmitAction::Ignore => {}
            SubmitAction::Busy => {
                self.busy_notice_shown = true;
                self.blocks.push(Block::Info("a turn is still running — Ctrl-C stops it".to_string()));
            }
            SubmitAction::Message(text) => {
                self.input = Input::new();
                self.hist_idx = None;
                self.draft.clear();
                self.tab = None;
                self.history.push(text.clone());
                self.blocks.push(Block::User(text.clone()));
                let prompt = mentions::expand_mentions(&self.config.cwd, &text, MentionLimits::default());
                let effective = self.mode.resolve_turn(&text);
                let prompt = effective.apply_directive(&prompt);
                let prompt = self.style.apply_directive(&self.style_custom, &prompt);
                self.start_turn(&prompt);
            }
            SubmitAction::Command(action) => {
                self.input = Input::new();
                self.hist_idx = None;
                self.draft.clear();
                self.tab = None;
                self.command(action);
            }
        }
    }

    fn start_turn(&mut self, prompt: &str) {
        let resume = self.session_id.clone().or_else(|| self.resume_target.clone());
        match self.engine.start_turn(prompt, resume.as_deref()) {
            Ok(turn) => {
                self.turn = Some(turn);
                self.running = true;
                self.turn_got_result = false;
                self.turn_text_len = 0;
                self.turn_stderr.clear();
                self.stopped_note = false;
                self.busy_notice_shown = false;
                self.started = Some(Instant::now());
                self.elapsed = Duration::default();
                self.follow = true;
                self.turns += 1;
            }
            Err(e) => {
                self.blocks.push(Block::Error(format!("could not start lobotomy: {e}")));
                self.running = false;
            }
        }
    }

    fn command(&mut self, action: CommandAction) {
        match action {
            CommandAction::Help => self.blocks.push(Block::Info(COMMAND_HELP.to_string())),
            CommandAction::Quit => self.should_quit = true,
            CommandAction::Clear => {
                self.blocks.clear();
                self.session_id = None;
                self.resume_target = None;
                self.announced_session = false;
                self.queued_answer = None;
                self.tokens = Tokens::default();
                self.cost_usd = None;
                self.elapsed = Duration::default();
                self.turns = 0;
                self.scroll = 0;
                self.follow = true;
                self.blocks.push(Block::Info("cleared · the next message starts a new session".to_string()));
            }
            CommandAction::ProfileList => {
                let list = list_profiles(&self.home);
                let text = if list.is_empty() {
                    "no profiles found under ~/.lobotomy/profiles".to_string()
                } else {
                    format!("profiles ({}): {}\ncurrent: {}", list.len(), list.join(", "), self.profile)
                };
                self.blocks.push(Block::Info(text));
            }
            CommandAction::ProfileSwitch(name) => self.switch_profile(&name),
            CommandAction::ModelShow => {
                self.blocks.push(Block::Info(format!(
                    "model: {} · override: {}",
                    self.model_label,
                    self.model_override.as_deref().unwrap_or("none (profile default)")
                )));
            }
            CommandAction::ModelClear => {
                self.model_override = None;
                self.model_label = self.initial_model_label.clone();
                self.engine.set_model(None);
                self.blocks.push(Block::Info(format!("model override cleared · {}", self.model_label)));
            }
            CommandAction::ModelSet(arg) => {
                self.model_override = Some(arg.clone());
                self.model_label = arg.clone();
                self.engine.set_model(Some(arg.clone()));
                self.blocks.push(Block::Info(format!("model → {arg} (passed as --model)")));
            }
            CommandAction::ResumeUsage => {
                self.blocks
                    .push(Block::Info("usage: /resume <session-id|latest> · applies to the next message".to_string()));
            }
            CommandAction::ResumeSet(arg) => {
                self.session_id = None;
                self.resume_target = Some(arg.clone());
                self.announced_session = false;
                self.blocks.push(Block::Info(format!("next message resumes session {arg}")));
            }
            CommandAction::StackToggle => self.stack.toggle(),
            CommandAction::Mode(arg) => {
                if arg.trim().is_empty() {
                    self.blocks.push(Block::Info(format!(
                        "agent mode: {} (this session) · modes: {}",
                        self.mode.as_str(),
                        AGENT_MODES.join(", ")
                    )));
                } else {
                    match AgentMode::parse(&arg) {
                        Some(mode) => {
                            self.mode = mode;
                            self.blocks.push(Block::Info(format!(
                                "agent mode → {} · {}",
                                mode.as_str(),
                                mode.description()
                            )));
                        }
                        None => self.blocks.push(Block::Error(format!("usage: /mode [{}]", AGENT_MODES.join("|")))),
                    }
                }
            }
            CommandAction::Style(arg) => self.style_command(&arg),
            CommandAction::Approve(arg) => {
                if arg.is_empty() {
                    let text = match self.pending_card() {
                        Some(idx) => describe_pending(&self.blocks[idx]),
                        None => "no pending approval or clarify card".to_string(),
                    };
                    self.blocks.push(Block::Info(text));
                } else {
                    match self.resolve_pending(&arg) {
                        Ok((summary, follow_up)) => {
                            self.blocks.push(Block::Info(summary));
                            self.send_answer(follow_up);
                        }
                        Err(e) => self.blocks.push(Block::Error(e)),
                    }
                }
            }
            CommandAction::Reasoning(arg) => match arg.to_ascii_lowercase().as_str() {
                "" => self.blocks.push(Block::Info(format!(
                    "reasoning: {} · /reasoning on|off toggles",
                    if self.show_reasoning { "shown" } else { "hidden" }
                ))),
                "on" => {
                    self.show_reasoning = true;
                    self.blocks.push(Block::Info("reasoning → shown".to_string()));
                }
                "off" => {
                    self.show_reasoning = false;
                    self.blocks.push(Block::Info("reasoning → hidden".to_string()));
                }
                "toggle" => {
                    self.show_reasoning = !self.show_reasoning;
                    self.blocks.push(Block::Info(format!(
                        "reasoning → {}",
                        if self.show_reasoning { "shown" } else { "hidden" }
                    )));
                }
                _ => self.blocks.push(Block::Error("usage: /reasoning [on|off]".to_string())),
            },
            CommandAction::ErrorsList => {
                let result = errfix_list();
                self.show_errors_result(result);
            }
            CommandAction::ErrorsJobs => {
                let result = errfix_jobs();
                self.show_errors_result(result);
            }
            CommandAction::ErrorsFix(id) => {
                let result = errfix_fix(&id);
                self.show_errors_result(result);
            }
            CommandAction::ErrorsReport(id) => {
                let result =
                    errfix_run(&["report", &id, "--json"]).map(|t| match serde_json::from_str::<Value>(t.trim()) {
                        Ok(v) => format!(
                            "{} · {} · {} ×{} · {}\n{}\nsignature: {}",
                            v["id"].as_str().unwrap_or(id.as_str()),
                            v["severity"].as_str().unwrap_or(""),
                            v["source"].as_str().unwrap_or(""),
                            v["occurrences"].as_u64().unwrap_or(0),
                            v["title"].as_str().unwrap_or(""),
                            v["detail"].as_str().unwrap_or(""),
                            v["signature"].as_str().unwrap_or("")
                        ),
                        Err(_) => t,
                    });
                self.show_errors_result(result);
            }
            CommandAction::ErrorsUsage => {
                let result = Err("usage: /errors [fix <id>|report <id>|status]".to_string());
                self.show_errors_result(result);
            }
            CommandAction::Sessions(arg) => self.sessions_command(&arg),
            CommandAction::Usage(arg) => self.usage_command(&arg),
            CommandAction::Spend(arg) => self.spend_command(&arg),
            CommandAction::Starmap(arg) => self.starmap_command(&arg),
            CommandAction::Import(arg) => self.import_command(&arg),
            CommandAction::Cron(arg) => self.cron_command(&arg),
            CommandAction::Inbox(arg) => self.inbox_command(&arg),
            CommandAction::Unknown(cmd) => {
                self.blocks.push(Block::Error(format!("unknown command {cmd} · /help lists commands")));
            }
        }
    }

    /// `/style`: show, set, reset or customize the writing style.
    fn style_command(&mut self, arg: &str) {
        let arg = arg.trim();
        if arg.is_empty() {
            let custom = if self.style == WritingStyle::Custom && !self.style_custom.is_empty() {
                format!(" · custom: \"{}\"", self.style_custom)
            } else {
                String::new()
            };
            self.blocks.push(Block::Info(format!(
                "writing style: {} · {}{} · styles: {}",
                self.style.as_str(),
                self.style.hint(),
                custom,
                WRITING_STYLES.join(", ")
            )));
            return;
        }
        if arg == "-" {
            self.style = WritingStyle::Balanced;
            self.blocks.push(Block::Info(format!("writing style → balanced · {}", WritingStyle::Balanced.hint())));
            return;
        }
        let mut parts = arg.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("");
        let rest = parts.next().map(str::trim).unwrap_or("");
        match WritingStyle::parse(name) {
            Some(WritingStyle::Custom) => {
                if !rest.is_empty() {
                    self.style_custom = rest.to_string();
                }
                if self.style_custom.is_empty() {
                    self.blocks.push(Block::Error("usage: /style custom <description>".to_string()));
                    return;
                }
                self.style = WritingStyle::Custom;
                self.blocks.push(Block::Info(format!("writing style → custom · \"{}\"", self.style_custom)));
            }
            Some(style) => {
                self.style = style;
                self.blocks.push(Block::Info(format!("writing style → {} · {}", style.as_str(), style.hint())));
            }
            None => self.blocks.push(Block::Error(format!("usage: /style [{}]", WRITING_STYLES.join("|")))),
        }
    }

    /// `/sessions`: list, search, resume, rename, delete, branch, undo, export.
    fn sessions_command(&mut self, arg: &str) {
        let action = match sessions::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        match &action {
            sessions::Action::Search { query } => match sessions::search(&self.home, &self.profile, query) {
                Ok(text) => self.blocks.push(Block::Info(text)),
                Err(e) => self.blocks.push(Block::Error(e)),
            },
            sessions::Action::Resume { target } => {
                self.session_id = None;
                self.resume_target = Some(target.clone());
                self.announced_session = false;
                self.blocks.push(Block::Info(format!("next message resumes session {target}")));
            }
            sessions::Action::Branch { name } => {
                let Some(parent) = self.current_session() else {
                    self.blocks.push(Block::Error(
                        "no current session to branch · send a message or /resume <id> first".into(),
                    ));
                    return;
                };
                match sessions::branch(&self.home, &self.profile, &parent, name.as_deref()) {
                    Ok(out) => {
                        self.session_id = Some(out.id.clone());
                        self.resume_target = Some(out.id.clone());
                        self.announced_session = true;
                        self.blocks.push(Block::Info(format!(
                            "branched {parent} → {} · {} · {} message(s)",
                            out.id, out.title, out.messages
                        )));
                    }
                    Err(e) => self.blocks.push(Block::Error(e)),
                }
            }
            sessions::Action::Undo { turns } => {
                let Some(current) = self.current_session() else {
                    self.blocks
                        .push(Block::Error("no current session to undo · send a message or /resume <id> first".into()));
                    return;
                };
                match sessions::undo(&self.home, &self.profile, &current, *turns) {
                    Ok(out) => {
                        self.session_id = Some(out.id.clone());
                        self.resume_target = Some(out.id.clone());
                        self.announced_session = true;
                        self.trim_undone_blocks(out.turns);
                        let preview =
                            if out.preview.is_empty() { String::new() } else { format!(" · \"{}\"", out.preview) };
                        self.blocks.push(Block::Info(format!(
                            "undid {} turn(s) · {} message(s) archived · session {}{preview}",
                            out.turns, out.messages, out.id
                        )));
                    }
                    Err(e) => self.blocks.push(Block::Error(e)),
                }
            }
            _ => match sessions::cli_argv(&self.profile, &action) {
                Ok(Some(argv)) => self.start_job(argv),
                Ok(None) => self.blocks.push(Block::Error(sessions::USAGE.to_string())),
                Err(e) => self.blocks.push(Block::Error(e)),
            },
        }
    }

    /// `/usage`: command center — overview, pause/resume, analytics, insights.
    fn usage_command(&mut self, arg: &str) {
        let action = match usage::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        let result = match &action {
            usage::Action::Pause { reason } => usage::engage(&self.home, reason.as_deref()),
            usage::Action::Resume => usage::disengage(&self.home),
            usage::Action::Analytics { days } => usage::analytics(&self.home, &self.profile, *days),
            usage::Action::Insights { days } => usage::insights(&self.home, &self.profile, *days),
            usage::Action::Overview => {
                let live = usage::Live {
                    session: self.session_id.as_deref().or(self.resume_target.as_deref()),
                    model: &self.model_label,
                    mode: self.mode.as_str(),
                    style: self.style.as_str(),
                    running: self.running,
                    turns: self.turns,
                    input_tokens: self.tokens.input,
                    output_tokens: self.tokens.output,
                    total_tokens: self.tokens.total,
                    cost_usd: self.cost_usd,
                    elapsed: self.elapsed,
                };
                usage::overview(&self.home, &self.profile, &live, usage::DEFAULT_DAYS)
            }
        };
        match result {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// `/spend`: spend report — totals, breakdowns, savings, burn, budget.
    fn spend_command(&mut self, arg: &str) {
        let action = match spend::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        let result = match &action {
            spend::Action::Report { since, by } => spend::report(&self.home, since, *by),
            spend::Action::Savings { since } => spend::savings(&self.home, since),
            spend::Action::Scan => spend::scan(&self.home),
        };
        match result {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// `/starmap`: skills/memory/agents graph from the local Lobotomy Labs tree.
    fn starmap_command(&mut self, arg: &str) {
        let action = match starmap::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        match starmap::render(&self.home, action.view, action.query.as_deref()) {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// `/import`: session import from an agent CLI / Codex (dry-run preview; `--apply` writes).
    fn import_command(&mut self, arg: &str) {
        let action = match import::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        let result = match action {
            import::Action::List { source, limit } => import::list(&self.home, source, limit),
            import::Action::Preview { target } => import::preview(&self.home, &self.profile, &target),
            import::Action::Import { target } => import::apply(&self.home, &self.profile, &target).map(|out| {
                if out.already {
                    format!("already imported as {} · {}", out.id, out.title)
                } else {
                    format!(
                        "imported {} message(s) as {} · {} · continue with /sessions resume {}",
                        out.messages, out.id, out.title, out.id
                    )
                }
            }),
        };
        match result {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// `/cron`: routines — CRUD, pause/resume, trigger, run history.
    fn cron_command(&mut self, arg: &str) {
        let action = match cron::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        match cron::run(&self.home, &self.profile, &action) {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// `/inbox`: cron delivery to the inbox.
    fn inbox_command(&mut self, arg: &str) {
        let action = match inbox::parse(arg) {
            Ok(a) => a,
            Err(e) => {
                self.blocks.push(Block::Error(e));
                return;
            }
        };
        match inbox::run(&self.home, &self.profile, &action) {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// Session id for branch/undo: the live id, else an explicit resume target.
    fn current_session(&self) -> Option<String> {
        self.session_id.clone().or_else(|| self.resume_target.clone())
    }

    /// Drop the trailing transcript blocks for the `turns` undone user turns.
    fn trim_undone_blocks(&mut self, turns: usize) {
        let mut seen = 0usize;
        for i in (0..self.blocks.len()).rev() {
            if matches!(self.blocks[i], Block::User(_)) {
                seen += 1;
                if seen == turns {
                    self.blocks.truncate(i);
                    return;
                }
            }
        }
    }

    /// Run a CLI-backed `/sessions` command off the UI thread; [`App::poll`] shows the result.
    fn start_job(&mut self, argv: Vec<String>) {
        if self.job.is_some() {
            self.blocks.push(Block::Info("a command is still running — wait for its output".to_string()));
            return;
        }
        let label = argv.get(2..).map(|a| a.join(" ")).unwrap_or_default();
        self.blocks.push(Block::Info(format!("running lobotomy sessions {label} …")));
        let (tx, rx) = mpsc::channel();
        let (lobotomy, cwd) = (self.config.lobotomy.clone(), self.config.cwd.clone());
        std::thread::spawn(move || {
            let block = match sessions::run_cli(&lobotomy, &argv, &cwd, sessions::TIMEOUT) {
                Ok(text) => Block::Info(text),
                Err(e) => Block::Error(e),
            };
            let _ = tx.send(block);
        });
        self.job = Some(rx);
        self.follow = true;
    }

    fn show_errors_result(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) => self.blocks.push(Block::Info(text)),
            Err(e) => self.blocks.push(Block::Error(e)),
        }
    }

    /// Index of the oldest pending approval or clarify card.
    fn pending_card(&self) -> Option<usize> {
        self.blocks.iter().position(|b| match b {
            Block::Approval(c) => c.decision.is_none(),
            Block::Clarify(c) => c.answer.is_none(),
            _ => false,
        })
    }

    /// Record the answer to the oldest pending card. Returns the transcript
    /// summary and the follow-up message sent back on the session.
    fn resolve_pending(&mut self, arg: &str) -> Result<(String, String), String> {
        let Some(idx) = self.pending_card() else {
            return Err("no pending approval or clarify card".to_string());
        };
        match &self.blocks[idx] {
            Block::Approval(c) => {
                let choice = arg.trim().to_ascii_lowercase();
                let allowed = match choice.as_str() {
                    "once" | "deny" => true,
                    "session" => c.allow_session,
                    "always" => c.allow_permanent,
                    _ => false,
                };
                if !allowed {
                    let mut opts = vec!["once", "deny"];
                    if c.allow_session {
                        opts.push("session");
                    }
                    if c.allow_permanent {
                        opts.push("always");
                    }
                    return Err(format!("usage: /approve <{}>", opts.join("|")));
                }
                let id = c.id.clone().unwrap_or_else(|| "pending".to_string());
                let command = c.command.clone();
                if let Block::Approval(card) = &mut self.blocks[idx] {
                    card.decision = Some(choice.clone());
                }
                let summary = format!("approval {id} → {choice} · {command}");
                let follow_up = format!("approval {id}: {choice} — continue");
                Ok((summary, follow_up))
            }
            Block::Clarify(c) => {
                let answer = arg.trim();
                if answer.is_empty() {
                    return Err("usage: /approve <answer>".to_string());
                }
                let id = c.id.clone().unwrap_or_else(|| "question".to_string());
                let question = c.question.clone();
                if let Block::Clarify(card) = &mut self.blocks[idx] {
                    card.answer = Some(answer.to_string());
                }
                Ok((format!("clarify {id} → {answer} · {question}"), answer.to_string()))
            }
            _ => Err("no pending approval or clarify card".to_string()),
        }
    }

    /// Send an answer back on the session: immediately when idle, else queued
    /// for the moment the running turn ends.
    fn send_answer(&mut self, prompt: String) {
        if self.running {
            self.queued_answer = Some(prompt);
            self.blocks.push(Block::Info("answer recorded — it will be sent when the turn ends".to_string()));
            return;
        }
        self.history.push(prompt.clone());
        self.blocks.push(Block::User(prompt.clone()));
        self.start_turn(&prompt);
    }

    fn switch_profile(&mut self, name: &str) {
        if name != "default" {
            let list = list_profiles(&self.home);
            if !list.iter().any(|p| p == name) {
                self.blocks.push(Block::Error(format!(
                    "profile not found: {name} · available: {}",
                    if list.is_empty() { "none".to_string() } else { list.join(", ") }
                )));
                return;
            }
        }
        self.profile = name.to_string();
        self.config.profile = name.to_string();
        self.engine.set_profile(name.to_string());
        self.session_id = None;
        self.resume_target = None;
        self.announced_session = false;
        self.blocks.push(Block::Info(format!("profile → {name} · new session")));
    }

    /// Stop the running turn (Ctrl-C / Esc). Marks it as user-stopped.
    pub fn stop_turn(&mut self) {
        if let Some(turn) = &self.turn {
            turn.stop();
            self.stopped_note = true;
        }
    }

    /// Ctrl-C: stop a running turn; quit on empty input; clear the input otherwise.
    fn interrupt(&mut self) {
        if self.running {
            self.stop_turn();
        } else if self.input.text.is_empty() {
            self.should_quit = true;
        } else {
            self.input = Input::new();
            self.hist_idx = None;
            self.draft.clear();
            self.tab = None;
        }
    }

    /// Scroll up `n` lines and stop following the tail.
    pub fn scroll_up(&mut self, n: usize) {
        self.follow = false;
        self.scroll = self.scroll.saturating_sub(n);
    }

    /// Scroll down `n` lines; re-enable tail following at the bottom.
    pub fn scroll_down(&mut self, n: usize) {
        let max_scroll = self.total_lines.saturating_sub(self.viewport);
        self.scroll = (self.scroll + n).min(max_scroll);
        if self.scroll >= max_scroll {
            self.follow = true;
        }
    }

    /// Handle one key press.
    pub fn handle_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let shift = mods.contains(KeyModifiers::SHIFT);
        let alt = mods.contains(KeyModifiers::ALT);
        match code {
            KeyCode::Char('c') if ctrl => self.interrupt(),
            KeyCode::Char('j') if ctrl => {
                self.input.insert_char('\n');
                self.tab = None;
            }
            KeyCode::Char('a') if ctrl => self.input.home(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Enter if shift || alt => {
                self.input.insert_char('\n');
                self.tab = None;
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Backspace => {
                self.input.backspace();
                self.tab = None;
            }
            KeyCode::Delete => {
                self.input.delete();
                self.tab = None;
            }
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up => self.key_up(),
            KeyCode::Down => self.key_down(),
            KeyCode::Tab => self.complete(),
            KeyCode::PageUp => {
                let n = (self.viewport / 2).max(1);
                self.scroll_up(n);
            }
            KeyCode::PageDown => {
                let n = (self.viewport / 2).max(1);
                self.scroll_down(n);
            }
            KeyCode::Esc => {
                if self.running {
                    self.stop_turn();
                }
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.input.insert_char(c);
                self.tab = None;
            }
            _ => {}
        }
    }

    fn key_up(&mut self) {
        if self.input.move_up() {
            return;
        }
        if self.history.is_empty() {
            return;
        }
        match self.hist_idx {
            None => {
                self.draft = self.input.text.clone();
                let idx = self.history.len() - 1;
                self.hist_idx = Some(idx);
                self.input.set_text(self.history[idx].clone());
            }
            Some(0) => {}
            Some(i) => {
                self.hist_idx = Some(i - 1);
                self.input.set_text(self.history[i - 1].clone());
            }
        }
    }

    fn key_down(&mut self) {
        if self.input.move_down() {
            return;
        }
        let Some(i) = self.hist_idx else { return };
        if i + 1 < self.history.len() {
            self.hist_idx = Some(i + 1);
            self.input.set_text(self.history[i + 1].clone());
        } else {
            self.hist_idx = None;
            let draft = std::mem::take(&mut self.draft);
            self.input.set_text(draft);
        }
    }

    /// Tab: complete the `@path` token under the cursor, cycling on repeat.
    fn complete(&mut self) {
        let cursor = self.input.cursor;
        let before = &self.input.text[..cursor];
        let token_start = before.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
        let token = &before[token_start..];
        let Some(at_rel) = token.rfind('@') else {
            return;
        };
        let at = token_start + at_rel;
        let typed_now = token[at_rel + 1..].to_string();

        let (candidates, index, typed_orig) = match &self.tab {
            Some(cycle) if cycle.token_start == at && cursor == at + 1 + cycle.candidates[cycle.index].len() => {
                let next = (cycle.index + 1) % cycle.candidates.len();
                (cycle.candidates.clone(), next, cycle.typed.clone())
            }
            _ => {
                let fresh = mentions::complete_paths(&self.config.cwd, &typed_now);
                if fresh.is_empty() {
                    return;
                }
                (fresh, 0, typed_now)
            }
        };
        let Some(candidate) = candidates.get(index).cloned() else {
            return;
        };
        self.input.text.replace_range(at + 1..cursor, &candidate);
        self.input.cursor = at + 1 + candidate.len();
        self.tab = Some(TabCycle { typed: typed_orig, candidates, index, token_start: at });
    }

    /// Drain engine and stack channels and refresh timers. Call once per frame.
    pub fn poll(&mut self) {
        let mut messages = Vec::new();
        if let Some(turn) = &self.turn {
            while let Ok(msg) = turn.rx.try_recv() {
                messages.push(msg);
            }
        }
        let mut turn_finished = false;
        for msg in messages {
            match msg {
                TurnMessage::Stderr(line) => {
                    if let Some(id) = session_id_from_stderr(&line)
                        && self.session_id.is_none()
                    {
                        self.session_id = Some(id);
                    }
                    if !line.trim().is_empty() {
                        self.turn_stderr.push(line);
                        if self.turn_stderr.len() > 8 {
                            self.turn_stderr.remove(0);
                        }
                    }
                }
                TurnMessage::Event(ev) => self.apply_event(ev),
                TurnMessage::Exited { code, stopped } => {
                    self.on_exit(code, stopped);
                    turn_finished = true;
                }
            }
        }
        if turn_finished {
            self.turn = None;
        }
        if self.running
            && let Some(started) = self.started
        {
            self.elapsed = started.elapsed();
        }
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok(block) => {
                    self.blocks.push(block);
                    self.job = None;
                }
                Err(TryRecvError::Disconnected) => self.job = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        self.stack.poll();
    }

    fn on_exit(&mut self, code: Option<i32>, stopped: bool) {
        let was_stopped = stopped || self.stopped_note;
        if was_stopped {
            self.running = false;
            self.stopped_note = false;
            self.blocks.push(Block::Info("■ stopped".to_string()));
        } else if !self.turn_got_result {
            self.running = false;
            let code_text = code.map(|c| c.to_string()).unwrap_or_else(|| "signal".to_string());
            let mut msg = format!("lobotomy exited ({code_text}) without a result{}", crate::engine::exit_hint(code));
            if !self.turn_stderr.is_empty() {
                let tail: Vec<&str> = self.turn_stderr.iter().rev().take(3).rev().map(|s| s.trim()).collect();
                msg.push('\n');
                msg.push_str(&tail.join("\n"));
            }
            self.blocks.push(Block::Error(msg));
        } else {
            // Result already recorded the elapsed time; just settle the state.
            self.running = false;
        }
        // An approval/clarify answer typed while the turn ran goes out now.
        if !was_stopped && let Some(prompt) = self.queued_answer.take() {
            self.history.push(prompt.clone());
            self.blocks.push(Block::User(prompt.clone()));
            self.start_turn(&prompt);
        }
    }

    /// Apply one parsed stream event to the transcript.
    pub fn apply_event(&mut self, ev: Event) {
        match ev {
            Event::Init { model, session_id } => {
                if let Some(m) = model
                    && !m.is_empty()
                    && self.model_override.is_none()
                    && self.model_label == self.initial_model_label
                {
                    self.model_label = m;
                }
                if let Some(s) = session_id {
                    self.session_id = Some(s);
                }
            }
            Event::Text(t) => {
                if t.is_empty() {
                    return;
                }
                self.turn_text_len += t.len();
                match self.blocks.last_mut() {
                    Some(Block::Assistant(text)) => text.push_str(&t),
                    _ => self.blocks.push(Block::Assistant(t)),
                }
            }
            Event::Reasoning(t) => {
                if t.is_empty() {
                    return;
                }
                match self.blocks.last_mut() {
                    Some(Block::Reasoning(text)) => text.push_str(&t),
                    _ => self.blocks.push(Block::Reasoning(t)),
                }
            }
            Event::Approval(req) => {
                let ApprovalRequest { id, command, description, allow_session, allow_permanent } = req;
                self.blocks.push(Block::Approval(ApprovalCard {
                    id,
                    command,
                    description,
                    allow_session,
                    allow_permanent,
                    decision: None,
                }));
            }
            Event::Clarify(req) => {
                let ClarifyRequest { id, question, choices, multi_select } = req;
                self.blocks.push(Block::Clarify(ClarifyCard { id, question, choices, multi_select, answer: None }));
            }
            Event::ToolUse { name, id, input } => {
                let args = format_tool_args(input.as_ref());
                self.blocks.push(Block::Tool { name, id, args, result: None });
            }
            Event::ToolResult { name, id, output, duration_ms, is_error } => {
                let view = ToolResultView { output, is_error, duration_ms };
                let mut placed = false;
                for block in self.blocks.iter_mut().rev() {
                    if let Block::Tool { name: n, id: bid, result, .. } = block {
                        if result.is_some() {
                            continue;
                        }
                        let id_match = id.is_some() && bid == &id;
                        if id_match || n == &name {
                            *result = Some(view.clone());
                            placed = true;
                            break;
                        }
                    }
                }
                if !placed {
                    self.blocks.push(Block::Tool { name, id, args: String::new(), result: Some(view) });
                }
            }
            Event::Result { session_id, exit_code, text, tokens, duration_ms, error, cost_usd } => {
                self.turn_got_result = true;
                if let Some(s) = session_id {
                    self.session_id = Some(s);
                }
                if let Some(t) = tokens {
                    self.tokens = t;
                }
                if let Some(c) = cost_usd {
                    *self.cost_usd.get_or_insert(0.0) += c;
                }
                if let Some(ms) = duration_ms {
                    self.elapsed = Duration::from_millis(ms);
                } else if let Some(started) = self.started {
                    self.elapsed = started.elapsed();
                }
                let err = error.filter(|e| !e.is_empty());
                if let Some(final_text) = text
                    && !final_text.is_empty()
                    && self.turn_text_len == 0
                {
                    self.blocks.push(Block::Assistant(final_text));
                }
                if !self.announced_session
                    && let Some(id) = &self.session_id
                    && !id.is_empty()
                {
                    self.announced_session = true;
                    self.blocks.push(Block::Info(format!("session {id}")));
                }
                if let Some(e) = &err {
                    self.blocks.push(Block::Error(e.clone()));
                } else if exit_code.unwrap_or(0) != 0 {
                    self.blocks.push(Block::Error(format!("lobotomy result exit code {}", exit_code.unwrap_or(0))));
                }
                self.running = false;
            }
            Event::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-app-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".lobotomy").join("profiles").join("alpha")).unwrap();
        fs::create_dir_all(dir.join(".lobotomy").join("profiles").join("beta")).unwrap();
        fs::create_dir_all(dir.join(".lobotomy").join("profiles").join(".deleted")).unwrap();
        dir
    }

    fn app_with(home: &std::path::Path) -> App {
        let cfg = AppConfig {
            profile: "default".to_string(),
            model: None,
            model_label: "profile-default-model".to_string(),
            mode: AgentMode::Build,
            style: WritingStyle::Balanced,
            cwd: home.to_path_buf(),
            lobotomy: PathBuf::from("/nonexistent/lobotomy-does-not-exist"),
            resume: None,
            stack_enabled: false,
        };
        App::new(cfg, Theme::midnight(), home.to_path_buf())
    }

    fn type_text(app: &mut App, s: &str) {
        for ch in s.chars() {
            if ch == '\n' {
                app.handle_key(KeyCode::Enter, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
            } else {
                app.handle_key(KeyCode::Char(ch), KeyModifiers::NONE);
            }
        }
    }

    #[test]
    fn typing_and_shift_enter_newline() {
        let home = scratch("typing-keys");
        let mut app = app_with(&home);
        type_text(&mut app, "a\nb");
        assert_eq!(app.input.text, "a\nb");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn input_editing_basics() {
        let mut input = Input::new();
        input.insert_str("hello");
        input.left();
        input.insert_char('X');
        assert_eq!(input.text, "hellXo");
        input.backspace();
        assert_eq!(input.text, "hello");
        input.home();
        assert_eq!(input.cursor, 0);
        input.end();
        assert_eq!(input.cursor, 5);
        input.left();
        input.delete();
        assert_eq!(input.text, "hell");
        input.insert_char('o');
        assert_eq!(input.text, "hello");
    }

    #[test]
    fn input_multiline_up_down_and_home_end() {
        let mut input = Input::new();
        input.insert_str("one\ntwo\nthree");
        input.cursor = input.text.find("two").unwrap() + 2; // "tw|o"
        assert!(input.move_up());
        assert_eq!(input.cursor_col(), 2);
        assert_eq!(input.cursor_line(), 0);
        assert!(input.move_down());
        assert_eq!(input.cursor_line(), 1);
        assert_eq!(input.cursor_col(), 2);
        input.end();
        assert_eq!(&input.text[input.cursor..input.cursor + 1], "\n");
        input.home();
        assert_eq!(input.cursor_line(), 1);
        assert_eq!(input.cursor_col(), 0);
        // First line: move_up returns false.
        input.cursor = 1;
        assert!(!input.move_up());
        // Last line: move_down returns false.
        input.cursor = input.text.len();
        assert!(!input.move_down());
    }

    #[test]
    fn input_handles_unicode_boundaries() {
        let mut input = Input::new();
        input.insert_str("héllo");
        input.left();
        input.backspace();
        assert_eq!(input.text, "hélo");
        input.left();
        input.left();
        input.delete();
        assert_eq!(input.text, "hlo");
    }

    #[test]
    fn newline_keys_and_submit() {
        let home = scratch("typing");
        let mut app = app_with(&home);
        app.handle_key(KeyCode::Char('a'), KeyModifiers::NONE);
        app.handle_key(KeyCode::Char('b'), KeyModifiers::NONE);
        app.handle_key(KeyCode::Enter, KeyModifiers::SHIFT);
        app.handle_key(KeyCode::Char('c'), KeyModifiers::NONE);
        app.handle_key(KeyCode::Char('j'), KeyModifiers::CONTROL);
        app.handle_key(KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(app.input.text, "ab\nc\nd");
        // Ctrl-J is a newline, not a submit.
        assert!(app.blocks.iter().all(|b| !matches!(b, Block::User(_))));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn ctrl_c_quits_on_empty_and_clears_text() {
        let home = scratch("ctrlc");
        let cfg = AppConfig {
            profile: "default".to_string(),
            model: None,
            model_label: "m".to_string(),
            mode: AgentMode::Build,
            style: WritingStyle::Balanced,
            cwd: home.to_path_buf(),
            lobotomy: PathBuf::from("lobotomy"),
            resume: None,
            stack_enabled: false,
        };
        let mut app = App::new(cfg, Theme::default(), home.clone());
        app.handle_key(KeyCode::Char('x'), KeyModifiers::NONE);
        app.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!app.should_quit);
        assert!(app.input.is_empty());
        app.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(app.should_quit);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn help_and_unknown_commands() {
        let home = scratch("commands");
        let mut app = app_with(&home);
        app.input.set_text("/help".to_string());
        app.submit();
        assert!(app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("/resume"))));
        app.input.set_text("/nope".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("unknown command")));
        app.input.set_text("/quit".to_string());
        app.submit();
        assert!(app.should_quit);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn profile_listing_and_switching() {
        let home = scratch("profiles");
        let mut app = app_with(&home);
        app.input.set_text("/profile".to_string());
        app.submit();
        let listed = app.blocks.last().cloned().unwrap();
        match listed {
            Block::Info(t) => {
                assert!(t.contains("alpha"), "{t}");
                assert!(t.contains("beta"), "{t}");
                assert!(!t.contains(".deleted"), "{t}");
                assert!(t.contains("current: default"));
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/profile missing".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("profile not found")));
        assert_eq!(app.profile, "default");
        app.input.set_text("/profile beta".to_string());
        app.submit();
        assert_eq!(app.profile, "beta");
        assert_eq!(app.engine.profile(), "beta");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn model_and_resume_commands() {
        let home = scratch("model");
        let mut app = app_with(&home);
        app.input.set_text("/model acme/one".to_string());
        app.submit();
        assert_eq!(app.model_override.as_deref(), Some("acme/one"));
        assert_eq!(app.model_label, "acme/one");
        assert!(app.engine.args(None).contains(&"acme/one".to_string()));
        app.input.set_text("/model".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("acme/one")));
        app.input.set_text("/model -".to_string());
        app.submit();
        assert!(app.model_override.is_none());
        assert_eq!(app.model_label, "profile-default-model");
        app.input.set_text("/resume latest".to_string());
        app.submit();
        assert_eq!(app.resume_target.as_deref(), Some("latest"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn style_command_shows_sets_resets_and_customizes() {
        let home = scratch("style");
        let mut app = app_with(&home);
        assert_eq!(app.style, WritingStyle::Balanced);
        app.input.set_text("/style".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("writing style: balanced")));
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("concise, balanced")));
        app.input.set_text("/style concise".to_string());
        app.submit();
        assert_eq!(app.style, WritingStyle::Concise);
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("writing style → concise")));
        app.input.set_text("/style bogus".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("usage: /style")));
        assert_eq!(app.style, WritingStyle::Concise);
        app.input.set_text("/style custom terse, no emoji".to_string());
        app.submit();
        assert_eq!(app.style, WritingStyle::Custom);
        assert_eq!(app.style_custom, "terse, no emoji");
        app.input.set_text("/style".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("writing style: custom")));
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("terse, no emoji")));
        app.input.set_text("/style -".to_string());
        app.submit();
        assert_eq!(app.style, WritingStyle::Balanced);
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("writing style → balanced")));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn mode_command_shows_and_sets_mode() {
        let home = scratch("mode");
        let mut app = app_with(&home);
        assert_eq!(app.mode, AgentMode::Build);
        app.input.set_text("/mode".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("agent mode: build")));
        app.input.set_text("/mode plan".to_string());
        app.submit();
        assert_eq!(app.mode, AgentMode::Plan);
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("agent mode → plan")));
        app.input.set_text("/mode bogus".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("usage: /mode")));
        assert_eq!(app.mode, AgentMode::Plan);
        app.input.set_text("/mode auto".to_string());
        app.submit();
        assert_eq!(app.mode, AgentMode::Auto);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn clear_resets_transcript_and_session() {
        let home = scratch("clear");
        let mut app = app_with(&home);
        app.blocks.push(Block::User("hi".to_string()));
        app.blocks.push(Block::Assistant("hello".to_string()));
        app.session_id = Some("local-1".to_string());
        app.tokens = Tokens { input: 5, output: 2, total: 7, cache_read: 0, cache_write: 0 };
        app.input.set_text("/clear".to_string());
        app.submit();
        assert_eq!(app.blocks.len(), 1);
        assert!(app.session_id.is_none());
        assert_eq!(app.tokens.total, 0);
        assert_eq!(app.turns, 0);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn history_up_down_recalls_and_restores_draft() {
        let home = scratch("history");
        let mut app = app_with(&home);
        app.history = vec!["first".to_string(), "second".to_string()];
        app.input.set_text("draft".to_string());
        app.handle_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(app.input.text, "second");
        app.handle_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(app.input.text, "first");
        app.handle_key(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(app.input.text, "first");
        app.handle_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.input.text, "second");
        app.handle_key(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app.input.text, "draft");
        assert!(app.hist_idx.is_none());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn tab_completes_at_mentions_and_cycles() {
        let home = scratch("tab");
        fs::write(home.join("README.md"), "readme\n").unwrap();
        fs::write(home.join("ROADMAP.md"), "roadmap\n").unwrap();
        let mut app = app_with(&home);
        app.input.set_text("look at @R".to_string());
        app.handle_key(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.input.text, "look at @README.md");
        app.handle_key(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.input.text, "look at @ROADMAP.md");
        app.handle_key(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.input.text, "look at @README.md");
        // No @ token: Tab does nothing.
        app.input.set_text("plain".to_string());
        app.handle_key(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.input.text, "plain");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn applies_a_stream_into_blocks_and_totals() {
        let home = scratch("stream");
        let mut app = app_with(&home);
        app.blocks.clear();
        app.apply_event(Event::Init { model: Some("stream-model".to_string()), session_id: None });
        app.apply_event(Event::Text("hello ".to_string()));
        app.apply_event(Event::Text("world".to_string()));
        app.apply_event(Event::ToolUse {
            name: "read_file".to_string(),
            id: Some("call-1".to_string()),
            input: Some(serde_json::json!({"path": "README.md"})),
        });
        app.apply_event(Event::ToolResult {
            name: "read_file".to_string(),
            id: Some("call-1".to_string()),
            output: "data".to_string(),
            duration_ms: Some(4),
            is_error: false,
        });
        app.apply_event(Event::Text(" done".to_string()));
        app.apply_event(Event::Result {
            session_id: Some("local-sess".to_string()),
            exit_code: Some(0),
            text: Some("hello world done".to_string()),
            tokens: Some(Tokens { input: 100, output: 20, total: 120, cache_read: 50, cache_write: 0 }),
            duration_ms: Some(900),
            error: None,
            cost_usd: Some(0.5),
        });
        assert_eq!(app.model_label, "stream-model");
        assert_eq!(app.session_id.as_deref(), Some("local-sess"));
        assert!(!app.running);
        assert_eq!(app.tokens.input, 100);
        assert_eq!(app.cost_usd, Some(0.5));
        assert_eq!(app.elapsed, Duration::from_millis(900));
        let assistants: Vec<&String> = app
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Assistant(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(assistants, vec!["hello world", " done"]);
        let tool = app
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::Tool { name, args, result, .. } => Some((name, args, result)),
                _ => None,
            })
            .unwrap();
        assert_eq!(tool.0, "read_file");
        assert_eq!(tool.1, "path=README.md");
        assert_eq!(tool.2.as_ref().unwrap().duration_ms, Some(4));
        assert!(app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("session local-sess"))));
    }

    #[test]
    fn result_text_used_when_no_deltas_arrived() {
        let home = scratch("resultonly");
        let mut app = app_with(&home);
        app.blocks.clear();
        app.apply_event(Event::Result {
            session_id: None,
            exit_code: Some(0),
            text: Some("final only".to_string()),
            tokens: None,
            duration_ms: None,
            error: None,
            cost_usd: None,
        });
        assert_eq!(app.blocks, vec![Block::Assistant("final only".to_string())]);
    }

    #[test]
    fn result_error_becomes_error_card() {
        let home = scratch("resulterr");
        let mut app = app_with(&home);
        app.blocks.clear();
        app.apply_event(Event::Result {
            session_id: Some("s".to_string()),
            exit_code: Some(1),
            text: Some(String::new()),
            tokens: None,
            duration_ms: None,
            error: Some("provider down".to_string()),
            cost_usd: None,
        });
        assert_eq!(app.blocks.last(), Some(&Block::Error("provider down".to_string())));
        assert!(!app.running);
    }

    #[test]
    fn format_args_and_truncate() {
        let v = serde_json::json!({"path": "a.rs", "limit": 10});
        assert_eq!(format_tool_args(Some(&v)), "limit=10, path=a.rs");
        assert_eq!(format_tool_args(None), "");
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        assert_eq!(truncate_chars("abc", 4), "abc");
        assert_eq!(fmt_int(1234567), "1,234,567");
        assert_eq!(fmt_cost(0.01234), "$0.0123");
    }

    #[test]
    fn short_path_replaces_home() {
        let home = std::path::Path::new("/home/someone");
        assert_eq!(short_path(std::path::Path::new("/home/someone"), home), "~");
        assert_eq!(short_path(std::path::Path::new("/home/someone/work/x"), home), "~/work/x");
        assert_eq!(short_path(std::path::Path::new("/opt/y"), home), "/opt/y");
    }

    #[test]
    fn failed_spawn_becomes_error_card() {
        let home = scratch("badspawn");
        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("hello".to_string());
        app.submit();
        assert!(!app.running);
        match app.blocks.last() {
            Some(Block::Error(e)) => assert!(e.starts_with("could not start lobotomy:"), "{e}"),
            other => panic!("unexpected {other:?}"),
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn scroll_clamps_and_follow_toggles() {
        let home = scratch("scroll");
        let mut app = app_with(&home);
        app.total_lines = 100;
        app.viewport = 20;
        app.follow = true;
        app.scroll_up(5);
        assert!(!app.follow);
        assert_eq!(app.scroll, 0);
        app.scroll_down(3);
        assert_eq!(app.scroll, 3);
        app.scroll_down(200);
        assert!(app.follow);
        assert_eq!(app.scroll, 80);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn approve_and_reasoning_commands_are_wired() {
        assert!(COMMAND_HELP.contains("/approve"));
        assert!(COMMAND_HELP.contains("/reasoning"));
        let home = scratch("approvecmd");
        let mut app = app_with(&home);
        app.blocks.clear();

        // /reasoning reports and toggles the reasoning view.
        app.input.set_text("/reasoning".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("shown")), "{:?}", app.blocks);
        app.input.set_text("/reasoning off".to_string());
        app.submit();
        assert!(!app.show_reasoning);
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("hidden")));
        app.input.set_text("/reasoning on".to_string());
        app.submit();
        assert!(app.show_reasoning);
        app.input.set_text("/reasoning sideways".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("usage: /reasoning")));

        // /approve with nothing pending says so.
        app.input.set_text("/approve".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("no pending approval or clarify card")),
            "{:?}",
            app.blocks
        );

        // An approval event renders a pending card; /approve lists and resolves it.
        app.apply_event(Event::Approval(ApprovalRequest {
            id: Some("req-1".to_string()),
            command: "rm -rf tmp".to_string(),
            description: "clean temp".to_string(),
            allow_session: true,
            allow_permanent: false,
        }));
        app.input.set_text("/approve".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("pending approval req-1") && t.contains("/approve <once|deny|session>")),
            "{:?}",
            app.blocks
        );
        // `always` is refused when the request did not offer a permanent allow.
        app.input.set_text("/approve always".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("usage: /approve")));
        app.input.set_text("/approve once".to_string());
        app.submit();
        let card = app
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::Approval(c) => Some(c),
                _ => None,
            })
            .expect("approval card");
        assert_eq!(card.decision.as_deref(), Some("once"));
        assert!(
            app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("approval req-1 → once"))),
            "{:?}",
            app.blocks
        );

        // A clarify event renders a card; /approve <answer> answers it.
        app.blocks.clear();
        app.apply_event(Event::Clarify(ClarifyRequest {
            id: Some("q-1".to_string()),
            question: "Which branch?".to_string(),
            choices: vec!["main".to_string(), "dev".to_string()],
            multi_select: false,
        }));
        app.input.set_text("/approve dev".to_string());
        app.submit();
        let card = app
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::Clarify(c) => Some(c),
                _ => None,
            })
            .expect("clarify card");
        assert_eq!(card.answer.as_deref(), Some("dev"));
        assert!(
            app.blocks.iter().any(|b| matches!(b, Block::Info(t) if t.contains("clarify q-1 → dev"))),
            "{:?}",
            app.blocks
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn reasoning_events_accumulate_into_one_block() {
        let home = scratch("reasoning-events");
        let mut app = app_with(&home);
        app.blocks.clear();
        app.apply_event(Event::Reasoning("weigh ".to_string()));
        app.apply_event(Event::Reasoning("options".to_string()));
        app.apply_event(Event::Text("answer".to_string()));
        let reasoning: Vec<&str> = app
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Reasoning(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(reasoning, vec!["weigh options"]);
        assert!(matches!(app.blocks.last(), Some(Block::Assistant(t)) if t == "answer"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn sessions_command_is_wired() {
        assert!(COMMAND_HELP.contains("/sessions"));
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("sessionscmd");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db = sessions::state_db_path(&home, "default");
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
        drop(conn);

        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/sessions resume s1".to_string());
        app.submit();
        assert_eq!(app.resume_target.as_deref(), Some("s1"));

        app.input.set_text("/sessions search first".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("s1") && t.contains("Parent chat")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/sessions branch try-one".to_string());
        app.submit();
        let branch_id = app.session_id.clone().expect("branch sets the session id");
        assert_ne!(branch_id, "s1");
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("branched s1") && t.contains("try-one")),
            "{:?}",
            app.blocks
        );

        app.blocks.push(Block::User("typed turn".to_string()));
        app.input.set_text("/sessions undo 1".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("undid 1 turn") && t.contains("first question")),
            "{:?}",
            app.blocks
        );
        assert!(!app.blocks.iter().any(|b| matches!(b, Block::User(t) if t == "typed turn")));

        // CLI-backed verb runs through the background job and reports the child output.
        #[cfg(not(windows))]
        let echo = PathBuf::from("/bin/echo");
        #[cfg(windows)]
        let echo = home.join("echo.cmd");
        #[cfg(windows)]
        fs::write(&echo, "@echo %*\r\n").unwrap();
        app.config.lobotomy = echo;
        app.input.set_text("/sessions list 3".to_string());
        app.submit();
        for _ in 0..200 {
            app.poll();
            if app.job.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("sessions list --limit 3")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/sessions bogus".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /sessions verb")));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn usage_command_is_wired() {
        assert!(COMMAND_HELP.contains("/usage"));
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("usagecmd");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db = sessions::state_db_path(&home, "default");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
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
                message_count, input_tokens, output_tokens, estimated_cost_usd)
                VALUES ('s1', 'cli', 'model-a', CAST(strftime('%s', 'now') AS REAL), 'chat one',
                        CAST(strftime('%s', 'now') AS REAL), 3, 1200, 300, 0.05);",
        )
        .unwrap();
        drop(conn);

        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/usage".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("command center · profile default · ready"), "{t}");
                assert!(t.contains("pause: off"), "{t}");
                assert!(t.contains("usage (30d): 1 session(s) · 3 messages · 1,500 tokens"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text("/usage analytics 7".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("usage analytics · profile default · last 7 days") && t.contains("tokens 1,500")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/usage insights 7".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("top model model-a · 100% of tokens")),
            "{:?}",
            app.blocks
        );

        // pause writes the ESTOP sentinel; the overview reports it; resume removes it.
        app.input.set_text("/usage pause maintenance".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("pause engaged")), "{:?}", app.blocks);
        assert!(home.join(".lobotomy").join("ESTOP").is_file());
        app.input.set_text("/usage".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("pause: ENGAGED") && t.contains("reason \"maintenance\"")),
            "{:?}",
            app.blocks
        );
        app.input.set_text("/usage resume".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("pause lifted")), "{:?}", app.blocks);
        assert!(!home.join(".lobotomy").join("ESTOP").exists());

        app.input.set_text("/usage bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /usage verb")),
            "{:?}",
            app.blocks
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    #[cfg(unix)]
    fn errors_command_and_help_are_wired() {
        assert!(COMMAND_HELP.contains("/errors"));
        let home = scratch("errorscmd");
        let bin = home.join("fake-errfix.sh");
        fs::write(&bin, "#!/bin/sh\nprintf '{\"errors\":[{\"id\":\"e123\",\"severity\":\"error\",\"occurrences\":2,\"source\":\"gateway-log\",\"title\":\"boom\"}]}'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin, perms).unwrap();
        }
        unsafe { std::env::set_var("ERRFIX_BIN", &bin) };
        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/errors".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("Report errors — 1 open"), "{t}");
                assert!(t.contains("e123"));
                assert!(t.contains("boom"));
            }
            other => panic!("unexpected {other:?}"),
        }
        unsafe { std::env::set_var("ERRFIX_BIN", "/nonexistent/errfix-does-not-exist") };
        app.input.set_text("/errors".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Error(e)) => assert!(e.contains("not installed"), "{e}"),
            other => panic!("unexpected {other:?}"),
        }
        unsafe { std::env::remove_var("ERRFIX_BIN") };
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn spend_command_is_wired() {
        assert!(COMMAND_HELP.contains("/spend"));
        let home = scratch("spendcmd");
        let bin = home.join("fake-spend.sh");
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
        fs::write(&bin, format!("#!/bin/sh\nprintf '%s' '{}'\n", report.replace('\'', "'\\''"))).unwrap();
        #[cfg(windows)]
        let bin = {
            let json = home.join("report.json");
            fs::write(&json, report).unwrap();
            let cmd = home.join("fake-spend.cmd");
            fs::write(&cmd, format!("@type \"{}\"\r\n", json.display())).unwrap();
            cmd
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin, perms).unwrap();
        }
        unsafe { std::env::set_var("SPEND_BIN", &bin) };
        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/spend".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("spend report · since 7d"), "{t}");
                assert!(t.contains("totals · 2 records · 2 sessions · 10 requests"), "{t}");
                assert!(t.contains("by model"), "{t}");
                assert!(t.contains("by provider"), "{t}");
                assert!(t.contains("by profile"), "{t}");
                assert!(t.contains("by session"), "{t}");
                assert!(t.contains("savings · 500 tokens in window"), "{t}");
                assert!(t.contains("burn · today $0.1000"), "{t}");
                assert!(t.contains("budget · daily $10.00 (ok)"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/spend savings 30d".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("spend savings · since 7d")),
            "{:?}",
            app.blocks
        );
        app.input.set_text("/spend bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("bad window bogus")),
            "{:?}",
            app.blocks
        );
        unsafe { std::env::set_var("SPEND_BIN", "/nonexistent/spend-does-not-exist") };
        app.input.set_text("/spend".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Error(e)) => assert!(e.contains("spend is not installed"), "{e}"),
            other => panic!("unexpected {other:?}"),
        }
        unsafe { std::env::remove_var("SPEND_BIN") };
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn starmap_command_is_wired() {
        assert!(COMMAND_HELP.contains("/starmap"));
        let home = scratch("starmapcmd");
        let _ = fs::remove_dir_all(home.join(".lobotomy").join("profiles").join("beta"));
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
        fs::write(lobotomy.join("profiles").join("alpha").join("config.yaml"), "model:\n  default: alpha-model\n")
            .unwrap();
        fs::write(lobotomy.join("profiles").join("alpha").join("profile.yaml"), "description: 'Alpha agent'\n")
            .unwrap();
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
        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/starmap".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("starmap · 2 agents · 3 skills · 3 memory notes"), "{t}");
                assert!(t.contains("legend · A agent · * skill · m memory · . link"), "{t}");
                assert!(t.contains("clusters · cat (2)"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/starmap agents".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("agent default · 2 skills · 2 memory · Default profile · model-x via sable"), "{t}");
                assert!(t.contains("agent alpha · 1 skills · 1 memory · Alpha agent · alpha-model"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/starmap skills rust".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("filter \"rust\" · 3 matching node(s)"), "{t}");
                assert!(t.contains("skill rust-skill"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/starmap memory".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("memory default · rust toolchain lives under"), "{t}");
                assert!(t.contains("memory alpha · alpha remembers rust builds"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/starmap links".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("agent → skill default ─ rust-skill"), "{t}");
                assert!(t.contains("skill ─ skill other ─ rust-skill"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/starmap bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /starmap view bogus")),
            "{:?}",
            app.blocks
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn import_command_is_wired() {
        assert!(COMMAND_HELP.contains("/import"));
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("importcmd");
        let saved_agent = std::env::var_os("CLAUDE_CONFIG_DIR");
        let saved_codex = std::env::var_os("CODEX_HOME");
        // SAFETY: the test holds `ENV_LOCK`, so no other test thread races here.
        unsafe {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
            std::env::remove_var("CODEX_HOME");
        }
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db = sessions::state_db_path(&home, "default");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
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
        let log = home.join(".claude").join("projects").join("proj").join("s1.jsonl");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(
            &log,
            concat!(
                "{\"type\":\"summary\",\"summary\":\"Pricing review\"}\n",
                "{\"type\":\"user\",\"cwd\":\"/tmp/proj\",\"sessionId\":\"c1\",\"message\":{\"role\":\"user\",\"content\":\"How should we price it?\"}}\n",
                "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Start with value.\"}]}}\n",
            ),
        )
        .unwrap();

        let mut app = app_with(&home);
        app.blocks.clear();
        app.input.set_text("/import".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("Pricing review"), "{t}");
                assert!(t.contains("Agent CLI"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/import 1".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("dry run"), "{t}");
                assert!(t.contains("How should we price it?"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/import --apply 1".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("imported 2 message(s)"), "{t}");
                assert!(t.contains("Imported from Agent CLI: How should we price it?"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }
        app.input.set_text("/import --apply 1".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("already imported")),
            "{:?}",
            app.blocks
        );
        app.input.set_text("/import --apply 9".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("no foreign session 9")),
            "{:?}",
            app.blocks
        );
        app.input.set_text("/import list bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /import list argument")),
            "{:?}",
            app.blocks
        );

        // SAFETY: the test still holds `ENV_LOCK`.
        unsafe {
            match saved_agent {
                Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
                None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
            }
            match saved_codex {
                Some(v) => std::env::set_var("CODEX_HOME", v),
                None => std::env::remove_var("CODEX_HOME"),
            }
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn cron_command_is_wired() {
        assert!(COMMAND_HELP.contains("/cron"));
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("croncmd");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let mut app = app_with(&home);
        app.blocks.clear();

        app.input.set_text("/cron".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => assert!(t.contains("Routines — no jobs"), "{t}"),
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text("/cron create \"0 9 * * *\" daily digest --name Digest".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => assert!(t.contains("dry run: would create cron job"), "{t}"),
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text("/cron create \"0 9 * * *\" daily digest --name Digest --apply".to_string());
        app.submit();
        let id = match app.blocks.last() {
            Some(Block::Info(t)) if t.contains("created cron job") => t.split_whitespace().nth(3).unwrap().to_string(),
            other => panic!("unexpected {other:?}"),
        };

        app.input.set_text("/cron list".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("Digest"), "{t}");
                assert!(t.contains("0 9 * * *"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text(format!("/cron pause {id} --apply"));
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.starts_with("paused ")), "{:?}", app.blocks);

        app.input.set_text(format!("/cron resume {id} --apply"));
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.starts_with("resumed ")), "{:?}", app.blocks);

        app.input.set_text(format!("/cron trigger {id} --apply"));
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.starts_with("triggered ")), "{:?}", app.blocks);

        app.input.set_text("/cron history".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => assert!(t.contains("Run history — none yet"), "{t}"),
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text(format!("/cron remove {id} --apply"));
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.starts_with("removed ")), "{:?}", app.blocks);

        app.input.set_text("/cron bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /cron verb bogus")),
            "{:?}",
            app.blocks
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn inbox_command_is_wired() {
        assert!(COMMAND_HELP.contains("/inbox"));
        let _lock = sessions::ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let home = scratch("inboxcmd");
        let _guard = sessions::LobotomyLabsHomeGuard::set(&home);
        let db = sessions::state_db_path(&home, "default");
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
             INSERT INTO sessions (id, source, model_config, started_at, ended_at, last_activity_at, last_read_at)
             VALUES ('run1', 'cron',
                     '{\"cron_inbox\":{\"job_id\":\"j1\",\"job_name\":\"Daily Digest\",\"delivered_at\":1700000100.0,\"preview\":\"morning summary\"}}',
                     1700000000.0, 1700000050.0, 1700000050.0, 1700000040.0);",
        )
        .unwrap();
        drop(conn);
        let mut app = app_with(&home);
        app.blocks.clear();

        app.input.set_text("/inbox".to_string());
        app.submit();
        match app.blocks.last() {
            Some(Block::Info(t)) => {
                assert!(t.contains("Inbox — 1 item(s) · 1 unread"), "{t}");
                assert!(t.contains("Daily Digest"), "{t}");
                assert!(t.contains("morning summary"), "{t}");
            }
            other => panic!("unexpected {other:?}"),
        }

        app.input.set_text("/inbox show 1".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("inbox item run1") && t.contains("unread")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/inbox read 1".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("dry run: would mark run1")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/inbox read 1 --apply".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("marked run1") && t.contains("read")),
            "{:?}",
            app.blocks
        );

        app.input.set_text("/inbox".to_string());
        app.submit();
        assert!(matches!(app.blocks.last(), Some(Block::Info(t)) if t.contains("0 unread")), "{:?}", app.blocks);

        app.input.set_text("/inbox bogus".to_string());
        app.submit();
        assert!(
            matches!(app.blocks.last(), Some(Block::Error(t)) if t.contains("unknown /inbox verb bogus")),
            "{:?}",
            app.blocks
        );
        let _ = fs::remove_dir_all(&home);
    }
}
