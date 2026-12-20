# lobotomy-tui 0.1.0 — release notes

A ratatui terminal front-end for the Lobotomy stack, in one Rust binary.

## Highlights

- **Streaming Lobotomy Labs chat** via the verified one-shot protocol
  `lobotomy -p <profile> chat --format stream-json --query-file -` (prompt over stdin, argv array,
  no shell). Text deltas stream in; `tool_use`/`tool_result` become cards; `result` fills tokens,
  duration and the session id.
- **Session resume that actually works**: the id from `result` is reused as `--resume <id>` on
  the next message; `/resume <id|latest>` and `--resume` on the CLI seed it; `/clear` starts
  fresh.
- **Markdown + code**: headings, bold/italic, inline code, links, bullets, quotes, and fenced
  code blocks with a small Rust/Python/JS/shell/TOML highlighter on a full-width code band.
- **Tool and error cards**: `tool: read_file` with `status ok · 12ms`, args, result; errors from
  `result.error`, non-zero exit codes, or a child that dies without a result (stderr tail shown,
  exit 3 hint included).
- **`@path` attachments**: Tab-complete paths, submit to attach contents (bounded, UTF-8 safe).
- **Live stack panel**: measured `GET /health` for powerkit-hub (`:8788`) and lobby-hub
  (`:8790`), `littlebit runtime status` + `packs list`, `free-council seats list`; every call
  bounded and off the UI thread.
- **Three themes**: `midnight` (default), `ember`, `paper`.

## Measured on release day (2026-12-18)

- Lobotomy Labs Agent v0.23.6 on this machine accepted the argv and streamed `init`, `text "ok"`,
  `result` (29,259 in / 74 out, 10.5 s) for the one-shot probe.
- A live TUI run over a pty (profile `dev`, prompt "Reply with exactly: ok") showed
  `● streaming` → reply `ok` → `● ready`, 16.7 s, ~31.3k input tokens, 124 output, cache 0,
  `cost —`, session `local-06775934…`, and live stack rows: powerkit-hub ok, lobby-hub
  ok (lobby-hub 0.1.0), littlebit stopped · 0 packs, free-council 3 ready / 13 providers.
- `sh examples/demo.sh` (fake engine through a pty) exits 0 and shows the tool card, code block,
  stack panel and `/help`.
- Gates: fmt, clippy `-D warnings`, 87 tests, rustdoc `-D warnings`, release build, `sh -n`.
- Cost is shown as `—` because Lobotomy Labs stream-json `result` carries tokens only; a `cost` or
  `cost_usd` field, when present, is summed.

## Known gaps (next)

- One-shot engine cannot answer approval or clarify prompts; `lobotomy` exits 3 when it needs a
  human, and the TUI reports that. Live gateway WebSocket support (`lobotomy gateway attach --json`)
  is planned for P1: approvals, clarify, rewind, `/btw`, diff cards, session list, subagent
  panels.
- Not in this release: image attach, lobby group-ask panel, theme files, find bar, mouse
  selection/copy, Windows process-group cleanup.

## Thanks

Inspired by [@noname-tools/noname](https://github.com/noname-tools/noname) — a great terminal
coding agent (AGPL-3.0-only). This is an independent clean-room implementation for the Lobotomy Labs
stack; no code was copied and there is no affiliation.

## Install

```sh
./install.sh        # cargo build --release --locked → ~/.local/bin/lobotomy-tui
lobotomy-tui --version
lobotomy-tui -p <profile>
```
