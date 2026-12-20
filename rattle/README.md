# lobotomy-tui Rattle core

The pure submitted-input dispatch decision of `lobotomy-tui` lives here as a
Rattle core (`core/src/main.rt`, Rust dialect) with a Rust twin in
`../src/dispatch.rs`. Both speak the `HT1 SUBMIT` wire (`../WIRE.md`) and must
answer every line identically.

## Slice

Moved to Rattle: the mode-transition verdict on submit (ignore, show the busy
notice once, proceed) and the command-line parse of a submitted input line —
`/help`, `/quit`/`/exit`, `/clear`, `/profile [name]`, `/model [name|-]`,
`/resume [id]`, `/stack`, `/mode`, `/style`, `/approve`, `/reasoning`,
`/errors [status|jobs|fix <id>|report <id>]`, `/sessions [verb] [args]`,
`/usage [verb] [args]`, `/spend [verb] [args]`, `/starmap [view] [query]`, `/import [verb] [args]`, the usage refusal for malformed `/errors` arguments,
unknown commands, and plain messages.

Stays in Rust: executing the decided action (transcript blocks, engine spawn,
profile directory listing, stack toggle, errfix calls, profile switching),
`@path` file reads, rendering, terminal I/O and the key editor.

## Build and check

```bash
RATTLE_HOME=~/.local/share/rattle-toolchain/rattle-main/rattle bash rattle/check.sh
```

`build.sh` runs `rattle build --unproved` (no proof is checked; this carries no
theorem) and emits the static x86-64 Linux binary `rattle/build/lobotomy-tui-rattle`.
`check.sh` builds it, then runs:

- `tests/conformance.rs`: the pinned vectors in `vectors/submit-v1.jsonl` (every
  outcome: ignore, busy, busy-suppressed, message, every command, `/errors`
  subcommands and usage refusals, unknown commands, Unicode whitespace and
  arguments) plus the malformed-request table and the oversize case, through the
  twin in-process, the twin binary and the Rattle binary.
- `tests/differential.rs`: a deterministic 1200-case randomized sweep; Rattle
  and the twin binary must return byte-identical responses.

## Wiring

`src/app.rs` calls `dispatch::decide_submit` on submit, which spawns the Rattle
binary once per submitted input line on x86-64 Linux when the binary is present
(`LOBOTOMY_TUI_RATTLE_BIN` or `rattle/build/lobotomy-tui-rattle`), and falls back to
the in-process Rust twin on other targets or when the binary is missing or
fails. `LOBOTOMY_TUI_CORE=twin` forces the twin, `=rattle` prefers the binary. The
twin stays the oracle.

Built with `--unproved`: no proof is claimed.
