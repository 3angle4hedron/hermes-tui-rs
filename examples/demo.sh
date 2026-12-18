#!/bin/sh
# Run hermes-tui against the fake hermes engine in a pseudo-terminal and feed
# it a scripted conversation. Needs `script` (util-linux), `stty`, and a built
# binary (built here if missing). Exits 0 when the TUI quits cleanly.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
bin=${HERMES_TUI_BIN:-$root/target/release/hermes-tui}
fake=${FAKE_HERMES_BIN:-$root/target/release/fake-hermes}
if [ ! -x "$bin" ] || [ ! -x "$fake" ]; then
  echo "building release binaries..." >&2
  cargo build --release --locked --manifest-path "$root/Cargo.toml" --bin hermes-tui --bin fake-hermes >&2
fi
rows=${LINES_DEMO:-30}
cols=${COLUMNS_DEMO:-112}
cmd="stty rows $rows cols $cols 2>/dev/null; exec $bin --hermes $fake --cwd $root --theme midnight"
# Keys are sent as CR (\\r) for Enter, the same byte a real terminal sends.
{
  sleep 1
  printf 'explain @README.md and show a tool card\r'
  sleep 2
  printf '/stack\r'
  sleep 2
  printf '/help\r'
  sleep 1
  printf '/quit\r'
} | script -qec "$cmd" /dev/null
