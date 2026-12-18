# Contributing

## Ground rules

- Rust only. No Python, Node, Go, C# or shell for logic; shell is limited to `install.sh`,
  `examples/*.sh` and CI glue around the binary.
- Clean room. This crate is MIT and must stay that way. Do **not** copy code, comments, string
  tables, palettes or tests from AGPL projects, including
  [noname-tools/noname](https://github.com/noname-tools/noname) (the project this one is credited
  as inspired by). Reimplement behaviour from the public protocol and your own design.
- Zero warnings: `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test --locked` and `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --document-private-items`
  must pass.
- No secrets, tokens, real session ids from private chats, or machine-specific private paths in
  git, tests, fixtures, screenshots, logs or docs. Fixtures use obvious fake ids like
  `local-fake-0001`.
- Tests never touch the real `~/.hermes` or the network. Integration tests create temp dirs, a
  fake `hermes` script, or a `TcpListener` on `127.0.0.1:0`.

## Build and test

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --locked
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --document-private-items
cargo build --release --locked
sh -n install.sh
```

The golden frame test compares `TestBackend` output with
`tests/fixtures/frame_midnight_96x26.txt`. After an intentional rendering change, re-bless it and
inspect the diff:

```sh
HERMES_TUI_BLESS=1 cargo test --locked snapshot_midnight
git diff tests/fixtures/
```

README screenshot: `examples/frame.rs` renders the real `App`/`ui::draw` output from
`examples/fixtures/session.jsonl` into HTML, with live stack measurements; screenshot it with
headless Chrome:

```sh
cargo run --example frame -- /tmp/hero.html midnight
/usr/bin/google-chrome --headless --disable-gpu --no-sandbox --hide-scrollbars \
  --force-device-scale-factor=2 --window-size=1200,830 \
  --screenshot=docs/img/hero.png file:///tmp/hero.html
```

The frame is clearly a fixture session (caption says so). Do not edit screenshots by hand.

## Changing the engine protocol

Hermes stream-json shapes are verified against the installed Hermes CLI:

- `hermes chat --help` for flags (`--format stream-json`, `--query-file -`, `--resume`, `--model`).
- `hermes_cli/stream_json.py` in the Hermes install for event fields (`system/init`, `text`,
  `tool_use`, `tool_result`, `result`).
- `hermes -p <profile> chat -q "…" --format stream-json` for a live sample.

Add a parser test in `src/event.rs` for every new field, keep unknown fields ignored, and update
`examples/fixtures/session.jsonl` if the README frame should show it.

## Adding a stack check

1. Parse the output in a pure function (`src/stack.rs`) and test it with a literal sample.
2. Bound the call: `http_get` has a timeout; `run_with_timeout` kills the CLI after its timeout.
3. Map failures to `Health::{Ok, Warn, Down, Unknown}` and a short summary under ~28 characters
   (the panel is 40 columns wide).
4. Add the entry name to `ENTRY_NAMES` and to the manual's stack table.

## Adding a theme

Add a `Theme` constructor in `src/theme.rs` with distinct colours for every field, extend
`THEME_NAMES` and `by_name`, and add it to the manual's theme table. Palettes must be original.

## Pull requests

- One change per PR, with the reason in the title or body.
- Describe what you measured (command + result), not just what you changed.
- Credit upstream ideas honestly in the PR body when behaviour is modelled on another project.
