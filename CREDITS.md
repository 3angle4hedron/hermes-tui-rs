# Credits

Lobotomy Labs thanks everyone whose work this part stands on.

## Upstream and inspiration

- [NousResearch/hermes-agent](https://github.com/NousResearch/hermes-agent) — Hermes Agent
  (Nous Research, MIT), the gateway, CLI, protocol and docs this part plugs into; thank you to
  Nous Research and every Hermes contributor.
- Claude Code (Anthropic) — the session log format read by `/import` (`~/.claude/projects`,
  `CLAUDE_CONFIG_DIR`) and AI assistance via the Claude Code CLI (`claude -p`).
- OpenAI Codex CLI (`codex exec`) — the session log format read by `/import` and AI assistance.
- DeepSeek (`deepseek/deepseek-v4.1-flash-1214`, via OpenRouter) — AI assistance for delegated
  parts, run under the Hermes Agent profile with Hermes Powerkit tooling.
- [@noname-tools/noname](https://github.com/noname-tools/noname) — a polished terminal coding
  agent (AGPL-3.0-only) that inspired the UX. This project is an independent **clean-room**
  implementation: no code, comments, string tables, palettes or tests were copied, and the two
  projects are not affiliated.
- [Lobotomy-Labs/lobotomy-stack](https://github.com/Lobotomy-Labs/lobotomy-stack) — the umbrella
  manifest, install order and stack contract this part lives in; thank you, Hunter.

## Rust and tooling

- **Rust, Cargo, clippy and rustfmt** — the Rust Project Developers and contributors
  (rust-lang.org); everything here is Rust.

## Direct dependencies (`Cargo.toml`; versions from `Cargo.lock`)

| Crate | Version | Used for | Thanks |
|---|---|---|---|
| [crossterm](https://crates.io/crates/crossterm) | 0.29 | terminal control | thanks for the great crate |
| [libc](https://crates.io/crates/libc) | 0.2 | OS libc bindings | thanks for the great crate |
| [ratatui](https://crates.io/crates/ratatui) | 0.30 | terminal UI widgets | thanks for the great crate |
| [rusqlite](https://crates.io/crates/rusqlite) | 0.32 | profile `state.db` reads and writes | thanks for the great crate |
| [serde_json](https://crates.io/crates/serde_json) | 1.0 | JSON parsing and writing | thanks for the great crate |
| [unicode-width](https://crates.io/crates/unicode-width) | 0.2 | display width of text | thanks for the great crate |

Original code in this repository is dual-licensed MIT OR Apache-2.0 — see `LICENSE-MIT` and
`LICENSE-APACHE`; third-party work keeps its own licence. Built by Lobotomy Labs.
