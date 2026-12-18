#!/bin/sh
# Install hermes-tui: build the release binary from this checkout and copy it
# to ~/.local/bin/hermes-tui. Safe to run again; PREFIX overrides ~/.local and
# HERMES_TUI_BIN overrides the binary that gets installed.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)

if [ -n "${HERMES_TUI_BIN:-}" ] && [ -x "${HERMES_TUI_BIN}" ]; then
  bin=${HERMES_TUI_BIN}
else
  command -v cargo >/dev/null || {
    echo "missing: cargo (install Rust from https://rustup.rs and run again)" >&2
    exit 1
  }
  cargo build --release --locked --manifest-path "$here/Cargo.toml" --bin hermes-tui
  bin="$here/target/release/hermes-tui"
  [ -x "$bin" ] || bin="$(cargo metadata --format-version 1 --no-deps --manifest-path "$here/Cargo.toml" \
    | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/release/hermes-tui"
fi

[ -x "$bin" ] || {
  echo "build produced no binary at $bin" >&2
  exit 1
}
mkdir -p "$prefix/bin"
cp "$bin" "$prefix/bin/hermes-tui"
chmod 755 "$prefix/bin/hermes-tui"
echo "installed: $prefix/bin/hermes-tui ($version)"
"$prefix/bin/hermes-tui" --version
