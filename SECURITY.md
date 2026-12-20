# Security

## What lobotomy-tui touches

| Asset / action | Access |
| --- | --- |
| `lobotomy` binary | spawned once per message from an argv array; never through a shell |
| prompt text | written to the child's stdin (`--query-file -`), then the pipe is closed |
| `~/.lobotomy/profiles/` | listed for `/profile`; `profiles/<name>/config.yaml` read for `model.default` |
| `@file` targets | read only when named as `@path` in a submitted message; 16 KiB/file, 48 KiB/message |
| `http://127.0.0.1:8788/health`, `http://127.0.0.1:8790/health` | loopback HTTP GET with 800 ms timeout; 64 KiB cap |
| `littlebit`, `free-council` CLIs | run with fixed argv, stdin closed, stdout/stderr captured, hard timeout |
| terminal | raw mode, alternate screen, bracketed paste, mouse capture; restored on exit and panic |

No credentials are read, written or logged. No files are created by the TUI (the golden fixture,
HTML frame and temp dirs are test/example artefacts only). No telemetry, analytics or listening
sockets. There is no phone relay, self-updater, PTY screen-scraping or nested agent.

## Trust boundaries

- **Lobotomy Labs owns the model, tools and sessions.** Anything Lobotomy Labs can read or run is outside
  this front-end's control; `lobotomy-tui` only displays what the child writes to stdout.
- **Child is treated as untrusted output.** Stream lines are parsed as JSON with unknown fields
  ignored; non-JSON lines are dropped; ANSI escape sequences from the child are never written to
  the terminal (text is rendered as ratatui `Span`s, so escape bytes cannot drive the terminal).
- **Loopback only.** Health checks connect to fixed addresses (`127.0.0.1:8788`, `127.0.0.1:8790`)
  and send `GET /health`; no user-supplied URL is parsed. The mock listener in tests binds
  `127.0.0.1:0`.
- **No shell interpolation.** Args are passed as `Vec<String>` to `Command::new`; prompts and
  `@file` contents go over stdin. File paths from `@` tokens are joined to `--cwd` and read only
  as regular files; nothing is executed.
- **Bounded input from disk.** `@file` reads are capped per file and per message and cut on UTF-8
  boundaries. A huge file cannot exhaust memory or argv limits.
- **Process hygiene.** On Unix the child runs in its own process group; Ctrl-C/Esc and `Drop`
  send `SIGKILL` to the group, so tool subprocesses started by Lobotomy Labs cannot outlive the turn.
  Stdin is closed after the prompt, and stderr/stdout are read on dedicated threads so a chatty
  child cannot deadlock on a full pipe.

## What could still go wrong

- **Lobotomy Labs runs with your privileges.** A prompt injection or tool call that Lobotomy Labs executes has
  the same reach as running `lobotomy` yourself. One-shot stream-json runs exit 3 rather than
  prompting for approval; a wrapped binary could pass `--yolo`, which the TUI does not add.
- **Attached files enter the model prompt.** `@path` contents are sent to whatever provider the
  Lobotomy Labs profile uses. Do not attach files you would not paste into that provider.
- **The stack panel executes `littlebit` and `free-council` from `PATH`.** A rogue binary earlier
  on `PATH` would run when the panel refreshes. Put trusted directories first in `PATH`.
- **Terminal restoration on hard kills.** `SIGKILL` to the TUI itself cannot run cleanup; the
  terminal may need `reset` (or `stty sane`). A panic hook restores the terminal on normal panics.
- **Windows is not covered by process-group cleanup**; only the direct child is killed.

## Reporting

Open a private security advisory on the GitHub repository
(https://github.com/Lobotomy-Labs/lobotomy-tui-rs/security/advisories/new) with reproduction
steps and the version (`lobotomy-tui --version`). Please do not include real keys or private session
transcripts in the report.
