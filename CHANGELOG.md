# Changelog

All notable changes to `lobotomy-tui`. Format: keep a short Added / Changed / Fixed list per
release; dates are UTC.

## Unreleased

- **Inbox (`/inbox`).** `/inbox [list [limit]|show <n|id>|read <n|id> [--apply]|unread <n|id> [--apply]|read-all [--apply]]`
  shows cron delivery to the inbox natively in `src/inbox.rs`: it reads the profile's
  `state.db` with `rusqlite` for live sessions whose `model_config` carries the `cron_inbox`
  marker (filed by a `deliver=inbox` cron run), newest delivery first, skipping compressed
  roots, with unread from the shared `last_read_at` watermark (NULL = read, 0 = unread,
  activity postdates the watermark). `list`/`show` are read-only; `read`, `unread` and
  `read-all` are dry-run unless `--apply` (the only write path). In `COMMAND_HELP`,
  dispatch (Rust twin and Rattle core), WIRE, conformance vectors, differential sweep and
  a PTY test.

- **Routines / cron (`/cron`).** `/cron [list [--all]|show <id>|create <schedule> <prompt> [--name N] [--deliver D] [--paused] [--apply]|edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]|pause <id> [--reason R] [--apply]|resume <id> [--apply]|trigger <id> [--apply]|remove <id> [--apply]|history [id] [limit]]`
  manages the profile's cron routines natively in `src/cron.rs`: reads and writes the same
  `cron/jobs.json` the Lobotomy Labs scheduler ticks (atomic tmp+rename, 0600, unknown fields
  preserved) and reads run history from `cron/executions.db` with `rusqlite` — no child
  process, no Python gateway. Schedules: cron expressions (quoted, 5 fields), `30m` /
  `every 2h`, `in 30m`, ISO timestamps; next-run is computed in the host's local zone.
  `list`, `show` and `history` are read-only; every write verb is dry-run unless `--apply`.
  `trigger` sets `next_run_at`/`manual_run_at` to now so the next scheduler tick fires.
  In `COMMAND_HELP`, dispatch (Rust twin and Rattle core), conformance vectors and
  differential sweep; PTY test drives list, create, show, pause, resume, trigger, remove and
  history.

- **Session import (`/import`).** `/import [list [agent|codex] [limit]|preview <n>|<n>|--apply <n>|--apply <agent|codex> <path>]`
  imports sessions from an agent CLI and Codex CLI natively in `src/import.rs`: discovery under
  `~/.claude/projects/*/*.jsonl` (`CLAUDE_CONFIG_DIR`) and `~/.codex/sessions/**/rollout-*.jsonl`
  (`CODEX_HOME`), JSONL parsing (agent-CLI summaries/user/assistant blocks with tool_use, image and
  wrapper-tag handling; Codex session_meta and response_item messages/tool calls), consecutive
  same-role merge with a leading-user stub for strict alternation. Listing and preview are
  dry-run; `--apply` is the only write path, inserting the session and turns into the profile's
  `state.db` with `origin_json.imported_from` provenance, unique-title suffixing and
  re-import detection. In `COMMAND_HELP`, dispatch (Rust twin and Rattle core), conformance
  vectors and differential sweep; PTY test drives list, preview, apply, re-apply and bad index.
- **Starmap (`/starmap`).** `/starmap [all|agents|skills|memory|links] [query]` builds the
  skills/memory/agents graph natively from the local Lobotomy Labs tree in `src/starmap.rs`:
  profiles as agents (model + description from `config.yaml` / `profile.yaml`), skills from
  `~/.agents/skills` and profile `skills/` directories (frontmatter `name`, `description`,
  `category`, `related_skills`), and memory notes from `memories/MEMORY.md` and `USER.md`
  entries. Edges: agent→skill ownership, agent→memory ownership, declared `related_skills`
  and lexical skill↔memory links. `all` draws a deterministic ASCII ring map (capped, with
  totals and category clusters); `agents`, `skills`, `memory` and `links` list their slice
  with an optional case-insensitive filter. In `COMMAND_HELP`, dispatch (Rust twin and
  Rattle core), conformance vectors and differential sweep; PTY test drives every view.
- **Spend report (`/spend`).** `/spend [<window>|savings [<window>]|report [<window>] [by <dim>]|scan]`
  runs the Rust `spend` CLI (token-spend-rs) with a fixed argv (`spend report --since
  <window> --json`, `spend scan --json --offline`) and formats the report natively in
  `src/spend.rs`: totals (tokens, cost, cost basis, cache hit, cost/request), breakdowns by
  model, provider, profile and session (plus day/source when asked), savings (window, prompt
  avoided, est $, per-source rows with no-ledger markers), burn rate (today, 7-day average,
  month-to-date, projected month), budget caps/status/alerts and subscriptions. `SPEND_BIN`
  overrides the binary, `~/.local/bin/spend` is the fallback, exit 3 (budget breach) still
  prints the report. In `COMMAND_HELP`, dispatch (Rust twin and Rattle core), conformance
  vectors and differential sweep; PTY test drives every verb.
- **Command center (`/usage`).** `/usage [overview|analytics [days]|insights [days]|pause [reason]|resume]`
  shows the live session next to the pause state and stored usage totals; `pause` writes the same
  ESTOP sentinel as `lobotomy pause` (`$LOBOTOMY_HOME/ESTOP` with `{"reason", "engaged_at"}`) and
  `resume` lifts it; `analytics` and `insights` aggregate the profile's `state.db` directly with
  `rusqlite` (sessions, messages, tool calls, input/output/reasoning/cache tokens, estimated cost,
  per-model and per-day breakdowns, busiest day, top model, pace, cache hit share, costliest
  session). In `COMMAND_HELP`, dispatch (Rust twin and Rattle core), conformance vectors and
  differential sweep; PTY test drives every verb.
- **Writing style picker (`/style`).** `/style [concise|balanced|creative|formal|technical|academic|playful|persuasive|custom <text>|-]`
  shows or sets the session writing style (default balanced), shown in the header and status bar
  when non-default. Each turn carries the matching style directive; `custom` takes free text and
  `-` resets to balanced. New `--style <name>` CLI flag; `/style` in `COMMAND_HELP`, dispatch
  (Rust twin and Rattle core), conformance vectors and differential sweep; PTY test drives the
  command.
- **Agent mode picker (`/mode`).** `/mode [chat|plan|build|auto]` shows or sets the session agent
  mode (default build), shown in the header and status bar. Each turn carries the matching mode
  directive; `auto` resolves each message locally to chat, plan or build like the desktop picker.
  New `--mode <name>` CLI flag; `/mode` in `COMMAND_HELP`, dispatch (Rust twin and Rattle core),
  conformance vectors and differential sweep; PTY test drives every mode word.
- **Sessions (`/sessions`).** List, search, resume, rename, delete, branch, undo and export
  saved sessions. `list`/`rename`/`delete`/`export` run the matching `lobotomy sessions` verb as
  an argv child off the UI thread; `search` (titles and active message text), `branch` (copies
  the parent row and its active messages into a child session) and `undo` (soft-deletes from
  the N-th-newest user turn on) work on the profile's `state.db` with `rusqlite`; `resume`
  sets the next turn's `--resume`. In `COMMAND_HELP`, dispatch (Rust twin and Rattle core) and
  vectors; PTY test drives every verb.
- **Approvals, clarify cards and reasoning events in chat.** The stream parser now reads
  `reasoning`/`thinking`, `approval`/`approval_request` and `clarify`/`clarify_request`
  events; the chat renders a dim italic `thinking ›` block, an approval card (status, command,
  description, `/approve` choices) and a clarify card (status, question, choices). New commands
  `/approve [once|session|always|deny|<answer>]` (list or answer the oldest pending card and send
  the decision back on the session; queued while a turn runs) and `/reasoning [on|off]` (show or
  hide reasoning blocks), in `COMMAND_HELP` and dispatch. PTY test drives both commands against
  the fake engine.
- P1 candidates: gateway WebSocket client (`lobotomy gateway attach --json`) for live in-turn
  approvals and clarify, rewind and `/btw`; image attach; lobby group-ask panel; theme files.

## 0.1.0 (18 Dec 2026)

First release. One Rust crate, one binary: `lobotomy-tui` (MIT).

- **TUI (ratatui 0.30 / crossterm 0.29).** Header (profile, model, cwd, connection state),
  scrolling chat viewport, multiline message box up to 5 lines with real cursor, status bar,
  stack panel (40-column side panel at ≥96 columns, bottom panel on narrow terminals).
- **Streaming engine.** Spawns `lobotomy -p <profile> chat --format stream-json --query-file -`
  with an argv array (never a shell), prompt over stdin, `--model` and `--resume` pass-through.
  Reader threads parse `system/init`, `text` deltas, `tool_use`, `tool_result` and terminal
  `result`; unknown event types and non-JSON lines are ignored. Child runs in its own process
  group on Unix; Ctrl-C/Esc kill the whole group.
- **Transcript blocks.** User messages, assistant Markdown (headings, bold/italic, inline code,
  links, bullets, numbered items, quotes, fenced code with highlighting for Rust, Python, JS/TS,
  shell and TOML/YAML), tool cards (name, status, args, result, `ok · Nms`/`error`), error cards
  (result errors, non-zero exits, missing results with stderr tail, exit-3 hint), info lines.
- **Session resume.** Session id from `result` kept and passed as `--resume <id>` on the next
  message; `/resume <id|latest>` and CLI `--resume` seed it; session id announced in the
  transcript and shown short in the status bar.
- **`@path` mentions.** Tab completion of paths under `--cwd` (directories with `/`, cycling on
  repeat Tab); on submit, files are attached to the prompt as a `[attached files]` context block
  (16 KiB per file, 48 KiB per message, UTF-8 safe truncation, missing paths ignored).
- **Commands.** `/help`, `/quit`, `/clear`, `/profile [name]` (lists `~/.lobotomy/profiles`, validates
  switches), `/model [id]` (`-` clears), `/resume <id|latest>`, `/stack`.
- **Status bar.** Connection state, elapsed time, tokens in/out/cache from the `result`, cost
  summed from optional `cost`/`cost_usd` fields (shows `—` when absent, which is the Lobotomy Labs
  default), profile, model, short session id.
- **Stack panel.** Measured values with timeouts on a worker thread: `GET /health` on
  powerkit-hub `127.0.0.1:8788` and lobby-hub `127.0.0.1:8790`; `littlebit runtime status` +
  `littlebit packs list`; `free-council seats list`.
- **CLI.** `--profile/-p`, `--resume`, `--model/-m`, `--cwd`, `--lobotomy`, `--theme
  midnight|ember|paper`, `--no-stack`, `--help`, `--version`. Clear message and exit 1 when
  `lobotomy` is missing; exit 2 for bad flags/theme/cwd.
- **Tests.** 81 unit tests plus 6 integration tests: fake `lobotomy` script (argv capture, streaming
  into blocks, session reuse, `@file` expansion, error exit, Ctrl-C kill) and a mock TCP `/health`
  listener. Golden `TestBackend` frame in `tests/fixtures/`.
- **Docs & tooling.** README with a real renderer frame (`examples/frame.rs` → HTML → headless
  Chrome → `docs/img/hero.png`), ARCHITECTURE, docs/MANUAL, CONTRIBUTING, SECURITY, CI workflow
  (fmt, clippy `-D warnings`, tests, rustdoc, release build, demo, shell syntax, cargo-deny),
  release workflow, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `install.sh`, `examples/demo.sh`
  with the Rust `fake-lobotomy` engine (`src/bin/fake-lobotomy.rs`).
- **Credits.** Inspired by [@noname-tools/noname](https://github.com/noname-tools/noname)
  (AGPL-3.0-only). Clean-room: no code, comments, string tables, palettes or tests were copied;
  no affiliation.
