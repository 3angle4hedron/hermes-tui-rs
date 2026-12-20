#!/bin/bash
# Builds the Rattle core and holds it to the same conformance vectors and
# differential sweep as the Rust twin: every vector in vectors/submit-v1.jsonl,
# the malformed-request table and the randomized differential sweep, all
# through the built binary. Needs RATTLE_HOME (see build.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/build.sh"
cd "$here/.."
export LOBOTOMY_TUI_RATTLE_BIN="$here/build/lobotomy-tui-rattle"
export LOBOTOMY_TUI_REQUIRE_RATTLE=1
cargo test --locked --test conformance --test differential </dev/null
