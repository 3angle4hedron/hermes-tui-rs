# hermes-tui

**A ratatui terminal front-end for the Hermes stack: streaming chat, markdown and tool cards, `@file` mentions, session resume, token/cost bars, and live stack health.**

<br>

[![ci](https://img.shields.io/github/actions/workflow/status/hunterlaidlawwork/hermes-tui-rs/ci.yml?branch=main&label=ci)](https://github.com/hunterlaidlawwork/hermes-tui-rs/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![version 0.1.0](https://img.shields.io/badge/version-0.1.0-informational.svg)](https://github.com/hunterlaidlawwork/hermes-tui-rs/releases/latest)
[![rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)

```
█  █  ████  ████  █ █ █  ████  ████        ████  █  █  █
█  █  █     █  █  █████  █     █            █    █  █   
████  ████  ████  █ █ █  ████  ████  ████   █    █  █  █
█  █  █     █ █   █ █ █  █        █         █    █  █  █
█  █  ████  █  █  █ █ █  ████  ████         █    ████  █
```

## What this part is

**What:** One Rust terminal binary that drives the Hermes CLI as an argv child and renders its stream-json output as chat beside a measured health panel for powerkit-hub, lobby-hub, littlebit and free-council.
**Why:** Gives the stack a fast terminal chat surface that shows whether the other parts are up at a glance.
**Interfaces:** CLI `hermes-tui -p PROFILE`, `hermes-tui -p PROFILE --resume latest`, `hermes-tui --hermes PATH`, `hermes-tui --no-stack`
**Health:** `hermes-tui --version`
**Depends on:** none · **Used by:** none · self-description: `stack-part.json`

## About

`hermes-tui` is one Rust binary for the terminal. It drives the Hermes CLI you already have
(`hermes -p <profile> chat --format stream-json --query-file -`), renders the newline-delimited
JSON stream as a chat, and puts a measured health panel for the rest of the stack beside it
(powerkit-hub, lobby-hub, littlebit, free-council).

## Quick start

```sh
hermes-tui -p eni                 # chat with Hermes profile "eni"
hermes-tui -p eni --resume latest # pick up the most recent session
cargo build --release --bin fake-hermes
hermes-tui --hermes target/release/fake-hermes   # try it with no model or network
```

<p align="center"><img src="docs/img/hero.png" alt="hermes-tui: markdown chat, a tool card, a highlighted Rust code fence and the stack panel" width="900"></p>

<p align="center"><sub>Real renderer output: a fixture stream-json session fed through the real event parser, <code>App</code> and <code>ui::draw</code> on ratatui's <code>TestBackend</code> (120×39 cells), exported to HTML by <code>examples/frame.rs</code> and screenshotted with headless Chrome. The stack panel in the picture is a live measurement from this machine (2026-12-18).</sub></p>

## What it does

- **Streaming chat** — each message spawns `hermes` with an argv array (never a shell) and reads
  `system/init` → `text` deltas → `tool_use` / `tool_result` → terminal `result`. Text streams into
  the viewport with a block cursor while the turn runs.
- **Markdown** — headings, bold/italic, inline code, links, bullets, numbered items, blockquotes and
  fenced code blocks with a small language-aware highlighter (Rust, Python, JS/TS, shell, TOML/YAML).
- **Tool cards** — one bordered card per tool call: name, status (`running…`, `ok · 12ms`,
  `error · 4ms`), truncated arguments and result.
- **Errors as cards** — failed results, `error` fields, non-zero exit codes and a child that exits
  without a result all land in an error card; stderr's last lines are included.
- **Multiline editor** — insert, backspace/delete, left/right, Home/End, Up/Down history on the
  first/last line, Shift+Enter or Ctrl+J for a newline, Enter to submit. Ctrl-C stops a running
  turn, clears text when idle, and quits on empty input.
- **Session resume** — the `session_id` from the `result` event is kept and passed as
  `--resume <id>` on the next message; `/resume <id|latest>` sets it by hand; `--resume` on the CLI
  seeds it. `/clear` starts fresh.
- **`@path` mentions** — Tab completes paths under the working directory; on submit, existing files
  named as `@path` are read (16 KiB per file, 48 KiB per message) and appended to the prompt as a
  plain-text context block. The transcript still shows what you typed.
- **Status bar** — connection state, elapsed time, token counts from the `result` event (`in`,
  `out`, `cache read`), cost when the stream reports one, profile, model and a short session id.
- **Stack panel** — `/stack` toggles a side panel (or bottom panel on narrow terminals) with
  **measured** results: HTTP `GET /health` on `127.0.0.1:8788` (powerkit-hub) and `:8790`
  (lobby-hub); `littlebit runtime status` + `littlebit packs list`; `free-council seats list`.
  Every check runs on a worker thread with a hard timeout, so a dead hub never stalls the UI.
- **Three themes** — `midnight` (default), `ember`, `paper`.
- **In-chat commands** — `/help`, `/quit`, `/clear`, `/profile [name]`, `/model [id]`,
  `/resume <id|latest>`, `/stack`.

## Stack

| Component | How `hermes-tui` uses it |
| --- | --- |
| `hermes` CLI | Spawns `hermes -p <profile> chat --format stream-json --query-file -` with an argv array, never a shell |
| **powerkit-hub** (:8788) | Health check in the `/stack` panel |
| **lobby-hub** (:8790) | Health check in the `/stack` panel |
| **littlebit** | `littlebit runtime status` + `littlebit packs list` in the `/stack` panel |
| **free-council** | `free-council seats list` in the `/stack` panel |
| **fake-hermes** (bundled Rust binary) | Offline demo and integration-test engine with no model or network |

## How it talks to Hermes

Verified against Hermes Agent **v0.23.6** on this machine (2026-12-18) with
`hermes chat --help`, `hermes gateway --help`, `hermes sessions --help`, and real runs:

```text
hermes -p <profile> chat --format stream-json --query-file - [--model <id>] [--resume <id|latest>]
```

- `-p/--profile` is pre-parsed by Hermes from argv; the profile is read from `~/.hermes/profiles/<name>`.
- `--format stream-json` requires `-q/--query-file` and implies quiet mode.
- `--query-file -` reads the one query from stdin, so prompts with `@file` content are never
  shell-interpreted and never hit argv length limits. The pipe is closed right after the write.
- The stream is newline-delimited JSON. Observed live: `system/init` (empty `model`/`session_id`),
  `text` deltas, and a terminal `result` carrying `session_id`, `exit_code`, `text`,
  `tokens {input, output, total, cache_read, cache_write}` and `duration_ms`. `tool_use` and
  `tool_result` (from `hermes_cli/stream_json.py`) are parsed when present.
- The stream has **no cost field**; the bar shows `cost —` unless an event carries `cost_usd` or
  `cost`. Tokens come straight from the `result` event.
- A resumed run returns the same `session_id`. One-shot runs that need a human exit with code 3;
  the error card says so and suggests `--yolo` or the gateway path.
- The child is started in its own process group (`process_group(0)`) and killed as a group on
  Ctrl-C, so tool subprocesses do not outlive the turn.

## Tests

### What was measured (2026-12-18)

| Check | Result |
| --- | --- |
| `hermes --version` | Hermes Agent v0.23.6+1.g5ff4931.dirty · stable |
| One-shot stream | `hermes -p eni chat -q "Reply with just: ok" --format stream-json` → `init` + `text "ok"` + `result` (29,259 in / 74 out, 10.5 s) |
| Session resume (CLI) | `--resume latest` on the second call returned the same `local-fef58e4b…` id (58,600 in / 90 out, cache_read 16,896, 9.8 s) |
| Live TUI over a pty | prompt in profile `eni` → `● streaming` → reply `ok`, `● ready`, 16.7 s, ~31.3k in / 124 out / cache 0, `cost —`, session `local-06775934…`; stack panel showed live hub values |
| Stack panel | `powerkit-hub  ok` · `lobby-hub  ok (lobby-hub 0.1.0)` · `littlebit  linux stopped, s25 stopped · 0 packs` · `free-council  3 ready / 13 providers` |
| Demo with fake engine | `sh examples/demo.sh` under a pty → exit 0; tool card, highlighted code, stack panel, `/help`, `/quit` |
| Tests | 87 total: 81 unit + 6 integration (fake `hermes` script for stream/argv/resume, mock TCP listener for `/health`) |
| Gates | `cargo fmt --check`, `clippy --all-targets -D warnings`, `cargo test`, `RUSTDOCFLAGS=-D warnings cargo doc`, `cargo build --release --locked`, `sh -n install.sh` all clean |

## Install

```sh
./install.sh        # cargo build --release --locked, then ~/.local/bin/hermes-tui
```

`PREFIX` overrides `~/.local`. From a checkout:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build --release --locked
```

## Requirements

Rust 1.88+, a terminal with ANSI colours, and `hermes` on `PATH` (or `--hermes <path>`).
Without `hermes` the binary prints what is missing and exits 1; build the bundled Rust fake engine
with `cargo build --release --bin fake-hermes` and run `--hermes target/release/fake-hermes` for
the whole UI with no network.

## Keys and commands

| Key | Action |
| --- | --- |
| Enter | submit the message or run a `/command` |
| Shift+Enter / Ctrl+J | newline in the input |
| Tab | complete the `@path` token under the cursor (Tab again cycles) |
| Up / Down | history on the first/last input line, otherwise move between input lines |
| Left / Right, Home / End, Backspace, Delete | edit the input (Ctrl+A / Ctrl+E also work) |
| PgUp / PgDn, mouse wheel | scroll the transcript; the view follows the tail again at the bottom |
| Ctrl-C | stop the running turn; on empty input quit; with text, clear the input |
| Esc | stop the running turn |

| Command | Action |
| --- | --- |
| `/help` | list the commands and keys |
| `/quit` | exit |
| `/clear` | clear the transcript, token totals and session; the next message starts fresh |
| `/profile [name]` | list profiles in `~/.hermes/profiles`, or switch profile (new session) |
| `/model [id]` | show/set the `--model` override; `/model -` clears it |
| `/resume <id\|latest>` | resume that session on the next message |
| `/stack` | toggle the stack panel; enabling it takes a fresh measurement |

CLI flags: `--profile/-p`, `--resume`, `--model/-m`, `--cwd`, `--hermes`, `--theme`, `--no-stack`,
`--help`, `--version`. Full table in [docs/MANUAL.md](docs/MANUAL.md).

## Limits (read this before filing a bug)

- **One-shot engine, no approvals.** Hermes `chat --format stream-json` runs non-interactively; a
  turn that needs a human exits 3. The TUI reports that in an error card. Live sessions with
  approval/clarify prompts need the gateway WebSocket path (P1, not built yet). `--yolo` is passed
  through only if you put it in `HERMES_BIN`-style wrappers; it is not exposed as a flag here.
- **Cost is usually blank.** `hermes` stream-json `result` has tokens but no price; `cost —` is
  expected. Events that do carry `cost_usd`/`cost` are summed across turns.
- **No thinking/reasoning view, images, rewind, `/btw`, diff cards, find bar, or mouse selection**
  in this release. See the roadmap below.
- **`Shift+Enter`** only arrives as a distinct key on terminals that send modified Enter; `Ctrl+J`
  works everywhere.
- **Unix only for process-group cleanup.** Windows would fall back to killing the direct child.
- **Stack panel checks are loopback-only and bounded** (800 ms HTTP, 1.5–2.5 s CLIs); values are
  whatever the local hub reports, nothing is cached to disk.

## Development

```sh
cargo test --locked                                   # 81 unit + 6 integration tests
HERMES_TUI_BLESS=1 cargo test --locked snapshot       # re-bless tests/fixtures/frame_midnight_96x26.txt
cargo run --example frame -- /tmp/hero.html midnight  # render the README frame from examples/fixtures/session.jsonl
sh examples/demo.sh                                   # pty demo against the Rust fake engine
```

Layout and data flow: [ARCHITECTURE.md](ARCHITECTURE.md). Contributing rules:
[CONTRIBUTING.md](CONTRIBUTING.md). Security notes: [SECURITY.md](SECURITY.md).

### Roadmap (P1 and beyond)

- `hermes gateway attach --json` WebSocket client: approvals, clarify, rewind, `/btw`, diff cards,
  live session list, subagent/process panels.
- Image attach (`--image` / gateway `image.attach_bytes`), lobby group-ask panel
  (`lobby-hub` `POST /ask`), theme files, user config file.

## Docs

- [User manual](docs/MANUAL.md)
- [Architecture](ARCHITECTURE.md)
- [Contributing](CONTRIBUTING.md)
- [Security](SECURITY.md)
- [Changelog](CHANGELOG.md) · [Release notes](RELEASE_NOTES.md)

## Credits

Inspired by [@noname-tools/noname](https://github.com/noname-tools/noname), a polished terminal
coding agent (AGPL-3.0-only). This project is an independent **clean-room** implementation for the
Hermes stack: features and UX ideas were inspired by it, but **no code, comments, string tables,
palettes or tests were copied**, and the two projects are not affiliated. The same credit is noted
in [CHANGELOG.md](CHANGELOG.md) and [docs/MANUAL.md](docs/MANUAL.md).

## License

MIT — see [LICENSE](LICENSE).