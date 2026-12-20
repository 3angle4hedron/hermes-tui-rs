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
- Tests never touch the real `~/.lobotomy` or the network. Integration tests create temp dirs, a
  fake `lobotomy` script, or a `TcpListener` on `127.0.0.1:0`.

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
LOBOTOMY_TUI_BLESS=1 cargo test --locked snapshot_midnight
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

Lobotomy Labs stream-json shapes are verified against the installed Lobotomy Labs CLI:

- `lobotomy chat --help` for flags (`--format stream-json`, `--query-file -`, `--resume`, `--model`).
- `lobotomy_cli/stream_json.py` in the Lobotomy Labs install for event fields (`system/init`, `text`,
  `tool_use`, `tool_result`, `result`).
- `lobotomy -p <profile> chat -q "…" --format stream-json` for a live sample.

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


## Community contribution path — built by community, for community

**Built by community, for community.** Anyone can push a change: you do not need write access to
the repo. The path is always **fork → branch → pull request**.

```sh
# 1. fork on GitHub, clone your fork
git clone git@github.com:<you>/lobotomy-tui-rs.git && cd lobotomy-tui-rs
git remote add upstream https://github.com/Lobotomy-Labs/lobotomy-tui-rs.git
# 2. short-lived branch off main
git switch -c feat/my-change
# 3. commit with a DCO sign-off and a Conventional Commit subject
git commit -s -m "feat(scope): imperative summary"
# 4. push to your fork and open the PR
git push -u origin feat/my-change
gh pr create --repo Lobotomy-Labs/lobotomy-tui-rs --base main --fill
```

- **Branches:** `feat/<slug>`, `fix/<slug>`, `docs/<slug>`, `chore/<slug>`, `refactor/<slug>`,
  `test/<slug>`, `perf/<slug>`, `ci/<slug>`, `build/<slug>`. `main` is the only long-lived branch.
- **Commits:** Conventional Commits (`<type>(<scope>): <imperative summary>`) and a DCO sign-off
  (`git commit -s`, [developercertificate.org](https://developercertificate.org/)). No CLA form.
- **Gates:** the repo's `.github/workflows/ci.yml` is the source of truth; run it locally before
  pushing — `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo test --locked`, `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps`, plus `sh -n`
  on install scripts. A PR merges only with CI green.
- **Licence:** MIT OR Apache-2.0; contributions are accepted under the same dual licence.
- **Labels:** `good first issue` marks scoped starter work (file pointer + expected test);
  `build-request` feeds the community loop. See [docs/LABELS.md](docs/LABELS.md).
- **Community loop:** issues, feature requests and build requests go through
  `community-build scan` → `plan` (master brain) → `build` (branch, gates, PR) → `release`
  (next tagged version); see
  [community-build-rs](https://github.com/Lobotomy-Labs/community-build-rs) and the
  *Community loop* section of
  [HOW-IT-WORKS.md](https://github.com/Lobotomy-Labs/lobotomy-stack/blob/main/HOW-IT-WORKS.md).
- **After merge:** a release is tagged `vX.Y.Z` (matching `Cargo.toml`), the release workflow
  builds artifacts + `SHA256SUMS` and publishes the GitHub release automatically.
- **Conduct:** [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). **Security:** report privately, see
  [SECURITY.md](SECURITY.md).
