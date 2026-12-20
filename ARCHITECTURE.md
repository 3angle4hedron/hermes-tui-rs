# Architecture

One crate: the shipped `lobotomy-tui` binary (library `lobotomy_tui`) plus the `fake-lobotomy`
demo/test engine. No async runtime, no tokio, no webview, no shell. The UI thread owns state and rendering; two short-lived threads per turn read
the child's stdout/stderr, and one worker thread per refresh measures the stack.

```
src/
  main.rs      CLI dispatch, terminal setup/teardown, event loop (40 ms poll)
  lib.rs       module exports and VERSION
  cli.rs       hand-rolled argv parser (--profile, --resume, --model, --mode, --style, --cwd, --lobotomy, --theme, --no-stack)
  engine.rs    spawns `lobotomy`, builds argv, reader threads, process-group kill
  event.rs     stream-json parser (`Event`, `Tokens`) and stderr session_id fallback
  app.rs       App state, Block transcript, Input editor, history, commands, @path Tab cycle
  mentions.rs  @path completion and bounded prompt expansion
  mode.rs      agent modes (chat | plan | build | auto), per-turn AUTO resolution, directives
  style.rs     writing styles (concise … custom), directives, custom free text
  markdown.rs  Markdown -> ratatui Lines, inline spans, code highlighter, word wrap
  stack.rs     HTTP /health probe, bounded CLI runner, littlebit/free-council parsers, StackState
  theme.rs     three built-in palettes
  ui.rs        full-frame renderer: header, chat viewport, tool/error cards, stack panel, input, status
src/bin/
  fake-lobotomy.rs   Rust fake engine that speaks the real stream-json protocol (demo + test scenarios)
examples/
  demo.sh          pty script that drives the TUI against the fake engine
  frame.rs         renders docs/img/hero.png's HTML from examples/fixtures/session.jsonl
  fixtures/session.jsonl  recorded-shape stream-json used by frame.rs
tests/
  fake_engine.rs   integration: argv capture, streaming into blocks, --resume reuse, @file expansion, Ctrl-C kill
  stack_mock.rs    integration: mock TCP /health listener and CLI output parsers
  fixtures/frame_midnight_96x26.txt  golden TestBackend frame
```

Dependencies: `ratatui 0.30` (MIT), `crossterm 0.29` (MIT), `serde_json 1` (MIT/Apache-2.0),
`unicode-width 0.2` (MIT/Apache-2.0), and `libc 0.2` on Unix only (MIT/Apache-2.0) for
`kill(-pgid, SIGKILL)`.

## Data flow

```
                      ┌──────────────────────────── one thread per turn ───────────────────────────┐
  ui thread           │  stdin  : prompt written, pipe closed (--query-file -)                      │
┌──────────────┐      │  stdout : BufReader lines -> event::parse_event_line -> tx.send(Event)      │
│ App::submit  │─────▶│  stderr : BufReader lines -> tx.send(Stderr) -> session_id fallback        │
│ engine.start │      │  wait   : exit code + stopped flag -> tx.send(Exited)                       │
└──────┬───────┘      └────────────────────────────────────────────┬───────────────────────────────┘
       │                                                           │ mpsc channel (Turn.rx)
       │  App::poll()  ◀───────────────────────────────────────────┘
       │    apply_event()  -> Block::{User, Assistant, Tool, Error, Info}
       │    on_exit()      -> stopped / error card / settle
       ▼
  ui::draw(frame, &mut App)
    header (1) │ chat (+ stack side 40 cols when width ≥ 96) │ [stack bottom] │ input (1–5 lines + 2) │ status (1)
```

### Engine (`engine.rs`)

`Engine::start_turn(prompt, resume)` spawns the child with:

```text
lobotomy -p <profile> chat --format stream-json --query-file - [--model <id>] [--resume <id|latest>]
```

- argv array only (`Command::new(...).args(...)`); nothing is interpolated into a shell.
- `current_dir(cwd)` sets both the child's working directory and the scope for `--resume latest`.
- The prompt is written to stdin and the handle dropped, so one-shot Lobotomy Labs runs cannot wait on an
  open pipe. A child that exits before reading stdin is reported through the reader thread.
- On Unix the child starts in its own process group (`CommandExt::process_group(0)`). `Turn::stop()`
  sends `SIGKILL` to `-pgid` and to the child; `Drop` does the same if the child is still alive.
- The reader thread parses each stdout line with `event::parse_event_line`, forwards `Event`s,
  then waits for the exit status and sends `TurnMessage::Exited { code, stopped }`.
- `App::poll()` drains the channel with `try_recv` every frame, so rendering never blocks.

### Protocol (`event.rs`)

| Event | Fields used | UI effect |
| --- | --- | --- |
| `system`, `subtype: init` | `model`, `session_id` (non-empty) | fills model/session when the result has not yet |
| `text` | `text` | appended to the open `Assistant` block, byte for byte |
| `tool_use` | `name`, `tool_call_id`, `input` | new `Tool` card, args formatted as `key=value, …` |
| `tool_result` | `name`, `tool_call_id`, `output`, `duration_ms`, `is_error` | paired into the open tool card (by id, else name); orphan results become their own card |
| `result` | `session_id`, `exit_code`, `text`, `tokens`, `duration_ms`, `error`, `cost_usd`/`cost` | session id kept for `--resume`, token totals, elapsed, cost sum, error card, fallback text |
| anything else / non-JSON | — | ignored (`Event::Other` / `None`) |

Unknown fields are ignored; missing fields default. Token totals from the latest `result` are
shown as-is (a resumed run's input already covers the whole session).

### State (`app.rs`)

- `Block` is the transcript unit: `User(String)`, `Assistant(String)`, `Tool { name, id, args,
  result }`, `Error(String)`, `Info(String)`. One `Text` after a tool creates a new `Assistant`
  block, so the transcript reads in true order.
- `Input` is a `String` plus a byte cursor that is always on a char boundary; `move_up`/`move_down`
  keep the character column, `cursor_line`/`cursor_col` feed the renderer's cursor placement.
- History: saved `draft` is restored when Down leaves the newest entry.
- Tab completion: `TabCycle { typed, candidates, index, token_start }` cycles through
  `mentions::complete_paths(cwd, typed)`; any edit clears the cycle.
- Commands are parsed in `submit` when the trimmed text starts with `/`. `/profile` validates
  against `~/.lobotomy/profiles` (plus `default`), `/clear` resets transcript, tokens and session.
- `@path` expansion happens only in the prompt sent to the engine; `Block::User` keeps the text
  as typed.

### Mentions (`mentions.rs`)

`complete_paths` lists directory entries relative to `cwd` (hidden entries only when the typed
name starts with `.`), sorts them, marks directories with `/`. `expand_mentions` scans
whitespace-separated tokens starting with `@`, reads regular files only, caps each file and the
total (default 16 KiB / 48 KiB), cuts on UTF-8 boundaries, marks truncation, and appends:

```text
<original prompt>

[attached files]
--- @path ---
<content>
--- end @path ---
[end attached files]
```

Missing paths and directories are left out; if nothing attached the prompt is unchanged.

### Renderer (`ui.rs`, `markdown.rs`)

- Layout: vertical `[1, min 4, stack-bottom (0–10), input (3–7), 1]`; the middle row splits
  horizontally into chat + a 40-column stack panel when the panel is enabled and width ≥ 96.
- `chat_lines` flattens the transcript into `Vec<Line>`: user text wrapped with `you › ` and
  BOLD; assistant label + Markdown indented by two columns with a `▌` cursor while streaming;
  tool cards; error cards; `•` info lines. One column of left margin is added last.
- Cards are drawn line-by-line (`╭─ title ─╮`, `│ rows │`, `╰───╯`) with width clipped to the
  chat column and `…` truncation for args/results.
- Markdown: headings keep their `#` prefix in heading colour, bullets become `•`, blockquotes
  use `│`, code fences render with a solid `code_bg` band (padded to full width) and a token
  highlighter for comments, strings, numbers, keywords, calls and capitalised identifiers. Inline
  spans are converted to whitespace-separated tokens without inserting spaces, then greedily
  wrapped; over-long words are split.
- Scrolling: the renderer records `viewport` and `total_lines`; `follow` pins the view to the
  tail. PgUp/PgDn or wheel set `follow = false`; scrolling back to the bottom re-arms it.
- Input: 1–5 visible lines (viewport scrolls to keep the cursor line visible), placeholder when
  empty, cursor placed with `Frame::set_cursor_position`.
- Status: `● state`, elapsed, `in/out/cache` tokens, `cost`, `profile · model`, and the short
  session id right-aligned.

### Stack (`stack.rs`)

Each refresh runs on a worker thread and returns a `Vec<StackEntry>` over an `mpsc` channel;
`StackState::poll` picks it up without blocking. Checks:

| Entry | Check | Timeout |
| --- | --- | --- |
| `powerkit-hub` | HTTP/1.1 `GET /health` on `127.0.0.1:8788`; plain `ok` body | 800 ms |
| `lobby-hub` | HTTP/1.1 `GET /health` on `127.0.0.1:8790`; JSON `ok`, `service`, `version` | 800 ms |
| `littlebit` | `littlebit runtime status` JSON (`linux`, `s25_ultra_bridge`) + `littlebit packs list` JSON | 1.5 s each |
| `free-council` | `free-council seats list` text: `Seats: N ready of M providers` | 2.5 s |

`http_get` is a hand-written TCP GET (no HTTP crate): connect timeout, read/write timeouts,
64 KiB cap, parse the status line and body. `run_with_timeout` spawns the CLI with stdin closed,
captures stdout/stderr on helper threads, polls `try_wait`, and kills on timeout. Missing
binaries become `not installed` (`Health::Unknown`), timeouts `timeout` (`Down`).

### Themes (`theme.rs`)

`Theme` is a struct of ratatui colours: background, foreground, accent, heading, user, assistant,
tool, error, ok, warn, muted, code background and five code token colours, plus input/header/status
backgrounds. Three built-ins: `midnight`, `ember`, `paper`.

## Tests

- 81 unit tests in `src/**` cover event parsing, the input editor, history, Tab completion, command
  handling, event application, markdown spans/wrapping/highlighting, mention bounds, stack parsing
  and timeouts, CLI parsing, and `TestBackend` frames (including a golden snapshot
  `tests/fixtures/frame_midnight_96x26.txt`, blessed with `LOBOTOMY_TUI_BLESS=1`).
- `tests/fake_engine.rs` writes a real `#!/bin/sh` fake `lobotomy`, runs the real `Engine`/`App`
  and asserts the argv log (`-p testprof chat --format stream-json --query-file -`, then
  `--resume local-fake-0001`, then `--model acme/test-model`), streamed blocks, tool pairing,
  token totals, `@file` prompt expansion, error-exit card and prompt Ctrl-C kill.
- `tests/stack_mock.rs` binds `TcpListener` on `127.0.0.1:0`, replies to `GET /health`, and
  checks `http_get` + `summarize_health`, plus the littlebit/free-council parsers.

## Design rules

- Clean-room for the Lobotomy stack; inspired by
  [noname-tools/noname](https://github.com/noname-tools/noname) (AGPL-3.0-only) in feature spirit
  only, with no code or string reuse.
- The TUI owns no model credentials and no telemetry. Lobotomy Labs owns sessions, config, keys and
  tools; `/sessions` shells to `lobotomy sessions` for list/rename/delete/export and reads/writes
  the profile's `state.db` directly (with `rusqlite`) for search, branch and undo, which have
  no CLI verb. `/usage` is the command center: it reads/writes the ESTOP sentinel
  (`$LOBOTOMY_HOME/ESTOP`) for pause/resume and aggregates `state.db` read-only for usage
  analytics and insights. `/spend` runs the Rust `spend` CLI (token-spend-rs) with fixed
  argv (`spend report --since <window> --json`, `spend scan --json --offline`) and formats
  the JSON report natively in `src/spend.rs` (totals, by model/provider/profile/session,
  savings, burn, budget); `SPEND_BIN` overrides the binary, `~/.local/bin/spend` is the
  fallback, exit 3 (budget breach) still prints the report. `/starmap` builds the
  skills/memory/agents graph natively from disk in `src/starmap.rs` — profiles under
  `~/.lobotomy/profiles/*`, shared skills under `~/.agents/skills`, profile-local skills, and
  memory notes (`memories/MEMORY.md`, `USER.md`) — with `related_skills`, ownership and
  lexical skill↔memory edges; no gateway or plugin. Views: `all` (ASCII ring map +
  clusters), `agents`, `skills`, `memory`, `links`, each with an optional filter query.
  `/import` reads an agent CLI (`~/.claude/projects/*/*.jsonl`, `CLAUDE_CONFIG_DIR`) and
  Codex CLI (`~/.codex/sessions/**/rollout-*.jsonl`, `CODEX_HOME`) logs natively in
  `src/import.rs`; listing and preview are dry-run and `--apply` is the only write path,
  inserting the session and turns into the profile's `state.db` with
  `origin_json.imported_from` provenance and re-import detection.
  `/cron` manages routines natively in `src/cron.rs`: it reads and writes the profile's
  `cron/jobs.json` (atomic tmp+rename, 0600, unknown fields preserved) and reads run
  history from `cron/executions.db` with `rusqlite` — no child process, no gateway.
  `list`, `show` and `history` are read-only; `create`, `edit`, `pause`, `resume`,
  `trigger` and `remove` are dry-run unless `--apply` (the only write path). Schedules
  are parsed and next-run is computed in the host's local zone.
  `/inbox` shows cron delivery to the inbox natively in `src/inbox.rs`: it reads the
  profile's `state.db` with `rusqlite` for live sessions whose `model_config` carries
  the `cron_inbox` marker (the row the scheduler files on a `deliver=inbox` run),
  newest delivery first, unread from the same `last_read_at` watermark every client
  shares; `list`/`show` are read-only and `read`/`unread`/`read-all` are dry-run
  unless `--apply` (the only write path).
- No shell interpolation anywhere; all children come from argv arrays.
- Loopback only for health checks; no listening sockets.
