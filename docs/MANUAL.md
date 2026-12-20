# lobotomy-tui manual

`lobotomy-tui` is a terminal front-end for the Lobotomy stack. One message at a time is sent to
`lobotomy -p <profile> chat --format stream-json --query-file -`; the JSONL stream is rendered as
a chat with markdown, tool cards and a status bar, and a side panel shows measured health for
powerkit-hub, lobby-hub, littlebit and free-council.

## Install

```sh
./install.sh
# builds with cargo (release, locked) and installs ~/.local/bin/lobotomy-tui
```

`PREFIX=/some/dir ./install.sh` installs to `/some/dir/bin/lobotomy-tui`.

Requirements: Rust 1.88+ to build; a UTF-8 terminal with ANSI colours (256 or truecolor
recommended); `lobotomy` on `PATH` (or `--lobotomy <path>`); on Linux/macOS `script` + `stty` only
for `examples/demo.sh`.

## Quick start

```sh
lobotomy-tui                      # profile "default" (or $LOBOTOMY_PROFILE), theme midnight
lobotomy-tui -p dev               # a named Lobotomy Labs profile
lobotomy-tui -p dev --resume latest
lobotomy-tui --cwd ~/Projects/work --theme ember
lobotomy-tui --no-stack           # hide the stack panel; bring it back with /stack
cargo build --release --bin fake-lobotomy
lobotomy-tui --lobotomy target/release/fake-lobotomy   # fake engine, no network
```

Type a message and press Enter. While the turn runs the header and status show `● streaming`
and the last assistant block carries a `▌` cursor. Ctrl-C (or Esc) stops the turn and kills the
child's process group. `/quit` exits; Ctrl-C on empty input also exits.

## CLI flags

| Flag | Argument | Default | Meaning |
| --- | --- | --- | --- |
| `-p`, `--profile` | name | `$LOBOTOMY_PROFILE` or `default` | Lobotomy Labs profile passed as `lobotomy -p <name>`; scopes sessions |
| `--resume` | id or `latest` | none | session resumed by the first message (passed as `--resume`) |
| `-m`, `--model` | model id | profile's `model.default` | passed to `lobotomy chat --model`; `/model` changes it live |
| `--mode` | `chat` \| `plan` \| `build` \| `auto` | `build` | session agent mode; `/mode` changes it live |
| `--style` | `concise` \| `balanced` \| `creative` \| `formal` \| `technical` \| `academic` \| `playful` \| `persuasive` \| `custom` | `balanced` | session writing style; `/style` changes it live |
| `--cwd` | directory | current directory | child working directory and base for `@file` paths |
| `--lobotomy` | path or name | `$LOBOTOMY_BIN` or `lobotomy` | engine binary; resolved on `PATH` when bare |
| `--theme` | `midnight` \| `ember` \| `paper` | `midnight` | colour palette |
| `--no-stack` | — | off | start with the stack panel hidden |
| `-h`, `--help` | — | — | print help, exit 0 |
| `-V`, `--version` | — | — | print `lobotomy-tui <version>`, exit 0 |

Environment: `LOBOTOMY_PROFILE` (default profile), `LOBOTOMY_BIN` (default binary), `HOME` (profiles
listing, stack CLI working directory, `~` shortening in the header).

Exit codes: `0` normal; `1` `lobotomy` binary not found or runtime failure; `2` bad flag, bad
theme, or `--cwd` not a directory. A missing `lobotomy` prints:

```text
lobotomy-tui: lobotomy binary not found: /path
  Install Lobotomy Labs, put `lobotomy` on PATH, or pass --lobotomy <path>.
```

## Screen layout

```text
 lobotomy-tui  profile dev · model deepseek/… · cwd ~/Projects/x            ● ready
 you › the user message
 lobotomy
   ## Markdown heading
   paragraph, **bold**, `code`, • bullets, fenced code blocks (highlighted)
 ╭─ tool: read_file ───────────────────────────────╮
 │ status ok · 9ms                                 │
 │ args   limit=80, path=src/ui.rs                 │
 │ result pub fn draw(frame: &mut Frame, ...       │
 ╰─────────────────────────────────────────────────╯
 • session local-…
╭ message ─────────────────────────────────────────╮
│ type here…                                       │
╰──────────────────────────────────────────────────╯
 ● ready   16.7s  in 31,3xx out 124 cache 0 cost —  dev · deepseek/…   local-0677…
```

- **Header** — `lobotomy-tui` badge, profile, model, working directory (home shortened to `~`),
  and connection state: `● ready` (green), `● streaming` (accent), `● error` (red; last block
  was an error card).
- **Chat** — user messages (`you ›`), assistant markdown (`lobotomy`), tool cards, error cards,
  `•` info lines. Markdown supports headings `#`–`######`, `**bold**`, `*italic*`, `` `code` ``,
  `[label](url)`, `-`/`*`/`+` bullets, `1.` numbered items, `>` blockquotes and fenced code
  (comments, strings, numbers, keywords, calls highlighted for Rust, Python, JS/TS, shell and
  TOML/YAML). Long lines wrap to the chat width; code rows get a full-width dark band.
- **Stack panel** — right side (40 columns) when the terminal is at least 96 columns wide,
  otherwise a bottom panel. Shows a dot per entry: green ok, amber warn/stopped, red down,
  grey unknown/not installed.
- **Message box** — grows to 5 lines; shows a placeholder when empty; cursor is a real terminal
  cursor.
- **Status bar** — `● state`, elapsed seconds of the running/last turn, `in` / `out` / `cache`
  tokens from the last `result`, `cost` (`$x.xxxx` summed from result cost fields, or `—`),
  `profile · model`, and the short session id.

## Keys

| Key | Action |
| --- | --- |
| `Enter` | submit the message, or run a `/command` |
| `Shift+Enter`, `Alt+Enter`, `Ctrl+J` | insert a newline |
| `Tab` | complete the `@path` token at the cursor; Tab again cycles candidates |
| `Up` | previous history entry when the cursor is on the first input line; else move up a line |
| `Down` | next history entry when on the last input line; else move down a line |
| `Left`, `Right` | move one character (respects UTF-8) |
| `Home` / `End`, `Ctrl+A` / `Ctrl+E` | start / end of the current input line |
| `Backspace`, `Delete` | delete before / after the cursor |
| `PgUp`, `PgDn`, mouse wheel | scroll the chat; scrolling back to the bottom resumes tail-follow |
| `Esc` | stop the running turn (no-op when idle) |
| `Ctrl+C` | running turn → stop it; idle with text → clear the input; idle empty → quit |
| bracketed paste | pasted text is inserted at the cursor, `\r\n` normalized to `\n` |

While a turn runs, characters still edit the input, but Enter is ignored and a one-time notice
says the turn is still running. Submit after the turn finishes.

## Commands

| Command | Action |
| --- | --- |
| `/help` | show the command and key summary as an info block |
| `/quit` (also `/exit`) | exit the TUI (stops a running turn) |
| `/clear` | clear transcript, token totals, cost, elapsed, turns, session id and `/resume` target; the next message starts a new session |
| `/profile` | list `~/.lobotomy/profiles/*` (hidden dirs skipped) and the current profile |
| `/profile <name>` | switch profile after validating it exists (or is `default`); starts a new session; keeps the model override |
| `/model` | show current model label and whether an override is active |
| `/model <id>` | set the model override passed as `lobotomy chat --model <id>` on the next messages |
| `/model -` | clear the override back to the profile default |
| `/resume` | show usage |
| `/resume <id\|latest>` | resume that session on the next message; clears the current session id until the next result |
| `/sessions` or `/sessions list [limit]` | list recent sessions through `lobotomy sessions list --limit N` |
| `/sessions search <query>` | search titles and active message text in the profile's `state.db` |
| `/sessions resume <id\|latest>` | same as `/resume`: resume that session on the next message |
| `/sessions rename <id> <title>` | rename the session through `lobotomy sessions rename` |
| `/sessions delete <id>` | delete the session through `lobotomy sessions delete --yes` |
| `/sessions branch [name]` | copy the current session (row + active messages) into a child session and switch to it |
| `/sessions undo [N]` | soft-delete (`active = 0`) the last N user turns of the current session (default 1) |
| `/sessions export <id> [format] [output]` | export through `lobotomy sessions export` (format default `jsonl`, output `-` for stdout) |
| `/stack` | toggle the stack panel; enabling it starts a fresh measurement |
| `/mode` | show the session agent mode and the available modes |
| `/mode chat\|plan\|build\|auto` | set the session agent mode; each turn carries the matching mode directive (`auto` resolves each message to chat, plan or build) |
| `/style` | show the session writing style and the available styles |
| `/style <name>` | set the session writing style; each turn carries the matching style directive |
| `/style custom <text>` | set a custom writing style from your own description |
| `/style -` | reset the writing style to balanced |
| `/usage` or `/usage overview` | command center: live session, pause state, stored usage totals (30 days) |
| `/usage analytics [days]` | token, cost, model and per-day totals from the profile's `state.db` (default 30 days) |
| `/usage insights [days]` | derived highlights: busiest day, top model, pace, average session, cache hit share, costliest session |
| `/usage pause [reason]` | engage the global emergency stop (`$LOBOTOMY_HOME/ESTOP`), like `lobotomy pause` |
| `/usage resume` | lift the emergency stop and remove the sentinel |
| `/spend [<window>] [by <dim>]` | spend report from the `spend` CLI (`--json`, formatted in the TUI): totals, by model/provider/profile/session, savings, burn, budget (default window `7d`; dims `model\|provider\|profile\|session\|day\|source`) |
| `/spend savings [<window>]` | the savings section only: tokens saved, prompt avoided, est $, per-source rows |
| `/spend scan` | run `spend scan --json --offline` to refresh the spend store, then show the report |
| `/spend report [<window>] [by <dim>]` | same as `/spend [<window>] [by <dim>]` |
| `/starmap [all] [query]` | skills/memory/agents graph: totals, ASCII ring map (agents/skills/memory nodes, links), category clusters; optional filter |
| `/starmap agents [query]` | profiles as agents with model, description, owned skill and memory counts |
| `/starmap skills [query]` | skills grouped by category (8 shown per category unless filtered) |
| `/starmap memory [query]` | memory notes from `memories/MEMORY.md` and `USER.md` entries |
| `/starmap links [query]` | edges: agent→skill, agent→memory, `related_skills`, lexical skill↔memory |
| `/import` / `/import list [agent\|codex] [limit]` | list foreign sessions newest first from `~/.claude/projects/*/*.jsonl` (`CLAUDE_CONFIG_DIR`) and `~/.codex/sessions/**/rollout-*.jsonl` (`CODEX_HOME`) |
| `/import <n>` / `/import preview <n>` | dry-run preview of the n-th foreign session: title, path, cwd, turns, state, messages |
| `/import --apply <n>` | import that foreign session into the profile's `state.db` (the only write path) and print the new session id |
| `/import --apply <agent\|codex> <path>` | import an explicit foreign log path (source inferred when omitted) |
| `/cron` / `/cron list [--all]` | list the profile's cron jobs (`$LOBOTOMY_HOME/cron/jobs.json`, or `profiles/<name>/cron/jobs.json`): state, id, name, schedule, next run, last status; `--all` includes paused/finished |
| `/cron show <id>` | one job's details: schedule, next run, paused state/reason, deliver, repeat, last run/status/error, prompt excerpt (id, unique prefix or name) |
| `/cron create <schedule> <prompt> [--name N] [--deliver D] [--paused] [--apply]` | dry-run by default; quote a cron expression (`"0 9 * * *"`), or use `30m`, `every 2h`, `in 30m`, an ISO timestamp; `--apply` writes the job |
| `/cron edit <id> [--schedule S] [--prompt P] [--name N] [--deliver D] [--apply]` | change a job (dry-run unless `--apply`) |
| `/cron pause <id> [--reason R] [--apply]` | pause a job (`enabled=false`, `state=paused`, `paused_at`/`paused_reason`); `--apply` writes |
| `/cron resume <id> [--apply]` | resume a paused job and recompute `next_run_at`; `--apply` writes |
| `/cron trigger <id> [--apply]` | fire on the next scheduler tick (`next_run_at`/`manual_run_at` = now); `--apply` writes |
| `/cron remove <id> [--apply]` | remove the job from `jobs.json`; `--apply` writes |
| `/cron history [id] [limit]` | run history from `cron/executions.db` (read-only): claimed/finished time, status, error excerpt (default 20, max 200) |
| `/inbox` / `/inbox list [limit]` | the profile's inbox: cron runs filed with `deliver=inbox` (the `cron_inbox` marker on the session in `state.db`), newest delivery first, unread marker, job name, age and preview (default 20, max 200) |
| `/inbox show <n\|id>` | one item's details: session id, job, delivered age, read/unread, running/finished, preview, and the `/sessions resume <id>` line that continues it |
| `/inbox read <n\|id> [--apply]` | mark an item read (dry-run unless `--apply`); writes the session's `last_read_at` watermark |
| `/inbox unread <n\|id> [--apply]` | mark an item unread (dry-run unless `--apply`) |
| `/inbox read-all [--apply]` | mark every unread item read (dry-run unless `--apply`) |
| `/approve` | list the oldest pending approval or clarify card (id, command/question, choices) |
| `/approve once\|deny\|session\|always` | answer the pending approval card (`session`/`always` only when the request offered them) and send the decision back on the session |
| `/approve <answer>` | answer the pending clarify card with `<answer>` and send it back on the session |
| `/reasoning` | show whether reasoning events are shown |
| `/reasoning on\|off` | show or hide reasoning (`thinking ›`) blocks in the chat |
| anything else starting with `/` | error card: `unknown command …` |

Stream events: `reasoning`/`thinking` deltas accumulate into one `thinking ›` block (dim italic);
`approval`/`approval_request` becomes an approval card with `/approve` choices; `clarify`/
`clarify_request` (single question or first of a `questions` batch) becomes a clarify card with
its choices. Cards stay pending until `/approve` resolves them. When a turn is running the
decision is queued and sent the moment the turn exits; when idle it starts the next turn on the
same session (`approval <id>: <choice> — continue`, or the clarify answer text).

## `@path` file mentions

- Type `@` followed by a path relative to `--cwd` (or absolute) and press Tab to complete.
  Directories are offered with a trailing `/`; hidden entries only when the typed name starts
  with `.`.
- On submit, every whitespace-separated token beginning with `@` that names an existing regular
  file is read and appended to the prompt inside a context block:

  ```text
  read @src/main.rs and @README.md

  [attached files]
  --- @src/main.rs ---
  <contents>
  --- end @src/main.rs ---
  [end attached files]
  ```

- Limits: 16 KiB per file, 48 KiB per message (UTF-8 boundary safe). Truncated files get a
  `[truncated at N bytes]` marker. Missing paths and directories are ignored and the prompt is
  sent unchanged.
- The transcript shows the message as typed; only the engine sees the attached contents. Tokens
  count attached content as prompt input.

## Stack panel

Every value is a live measurement, refreshed when the panel is enabled (`/stack`) or when the
TUI starts without `--no-stack`. All checks have hard timeouts and run off the UI thread.

| Row | Source | Healthy looks like | Other states |
| --- | --- | --- | --- |
| `powerkit-hub` | `GET http://127.0.0.1:8788/health` | `ok` (plain `ok` body) | `down · …`, `HTTP 503` |
| `lobby-hub` | `GET http://127.0.0.1:8790/health` | `ok (lobby-hub 0.1.0)` from JSON `ok`/`service`/`version` | `not ok`, `HTTP …`, `down · …` |
| `littlebit` | `littlebit runtime status` + `littlebit packs list` (JSON, run from `$HOME`) | `linux running :11435, s25 stopped · N packs` (green if any runtime is up) | `linux stopped, s25 stopped · N packs` (amber), `not installed`, `timeout`, `exit N` |
| `free-council` | `free-council seats list` (text, first line `Seats: N ready of M providers`) | `3 ready / 13 providers` | `0 ready / 13 providers` (amber), `not installed`, `timeout`, `exit N`, `unparsed seats output` |

The footer reads `checking…` while a measurement is running, then `/stack refreshes · /stack hides`.
Hidden panel state persists only for the session.

## Themes

| Name | Look |
| --- | --- |
| `midnight` (default) | dark navy background, blue accent, cyan headings, green user text, amber tool cards |
| `ember` | warm dark brown background, orange accent, mint user text |
| `paper` | light cream background, blue accent, green user text, dark text |

Pick with `--theme <name>`. An unknown name exits 2 and lists the three valid names.

## The fake engine

`src/bin/fake-lobotomy.rs` (built as `fake-lobotomy`) speaks the same argv contract and emits the
same stream-json event shapes as Lobotomy Labs, with no network, model or credentials. It replies to
`-p`, `--model`, `--resume` and `--query-file -`, emits a tool card when the prompt contains `tool`, streams a
short Markdown reply with a Rust code fence, and returns a `result` with tokens and a session id
(`local-demo-0001`, or the `--resume` value).

```sh
lobotomy-tui --lobotomy target/release/fake-lobotomy --cwd . --theme midnight
sh examples/demo.sh        # drives the TUI through a pty: message, /stack, /help, /quit
```

`examples/frame.rs` renders the README frame from `examples/fixtures/session.jsonl`:

```sh
cargo run --example frame -- /tmp/hero.html midnight
```

## Troubleshooting

| Symptom | Check |
| --- | --- |
| `lobotomy binary not found` | `which lobotomy`, or pass `--lobotomy ~/.local/bin/lobotomy` |
| Error card `lobotomy exited (3) without a result` | the one-shot run needed a human; answer with `/approve` (the decision is sent back on the session) |
| Error card `could not start lobotomy:` | bad `--lobotomy` path, permissions, or `--cwd` gone |
| `cost —` after a turn | `lobotomy` stream-json `result` has tokens only; cost needs a `cost`/`cost_usd` field |
| Header model shows `profile default` | no `--model`, no `model.default` found in the profile's `config.yaml` |
| Shift+Enter submits instead of newline | terminal does not send modified Enter; use Ctrl+J |
| Stack row `not installed` | the CLI (`littlebit`, `free-council`) is not on `PATH` for this session |
| Stack row `down · Connection refused` | nothing is listening on that loopback port; start the hub |

## Files it touches

`lobotomy-tui` writes no files of its own. It reads `~/.lobotomy/profiles/` (listing and
`config.yaml` for the default model), reads `@file` targets, spawns `lobotomy` and the stack CLIs,
and opens TCP connections to `127.0.0.1:8788` and `127.0.0.1:8790`. Logs and transcripts live in
`/tmp` only when a test or the demo creates them.

## Credits

Inspired by [@noname-tools/noname](https://github.com/noname-tools/noname), a terminal coding
agent (AGPL-3.0-only). `lobotomy-tui` is a clean-room implementation for the Lobotomy stack; no code
or strings were copied, and it is not affiliated with that project.
