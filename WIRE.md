# HT1 SUBMIT wire format: the lobotomy-tui submitted-input dispatch core

Request on stdin, response on stdout: one process call per submitted input line
(one call per Enter, never per keystroke). Every line ends in LF, the last line
too.

    HT1 SUBMIT
    RUNNING <0|1>              a turn is running
    BUSY <0|1>                 the busy notice has already been shown this turn
    INPUT <hex>                the raw editor text, hex-encoded UTF-8

The core trims the text with Unicode whitespace (`str::trim` semantics) and
decides:

* `RUNNING 1`: non-empty trimmed input with `BUSY 0` gives `BUSY` (show the
  notice once); everything else gives `IGNORE`.
* `RUNNING 0`: empty trimmed input gives `IGNORE`; text starting with `/` is
  parsed as a command; anything else gives `MESSAGE <trimmed text>`.

Command parse: split at the first Unicode whitespace into verb and remainder;
trim the remainder. `/help`, `/quit` and `/exit` ignore the argument. `/profile`
lists with no argument, else switches to the trimmed argument. `/model` shows
with no argument, clears on `-`, else sets the trimmed argument. `/resume`
prints usage with no argument, else sets it. `/stack` toggles. `/errors` splits
the trimmed argument on whitespace: no token lists, `status` or `jobs` reports
jobs, `fix <id>` fixes, `report <id>` reports, anything else is usage. `/sessions`
keeps its trimmed argument verbatim (the app parses the verb and arguments). `/usage`
does the same for the command center (`overview`, `analytics`, `insights`, `pause`,
`resume`); `/spend`, `/starmap`, `/import`, `/cron` and `/inbox` do the same for the spend report, the
skills/memory/agents graph, the agent CLI / Codex session importer, the routines manager and the
cron-delivery inbox.
Any other verb is an unknown command. Neither execution (block updates, engine spawn,
profile listing, errfix calls, screen) nor the busy notice text is part of the
wire.

Response, `OK` plus one decision line + LF:

    OK
    IGNORE
    BUSY
    MESSAGE <hex>
    CMD HELP | QUIT | CLEAR | PROFILE_LIST | MODEL_SHOW | MODEL_CLEAR | RESUME_USAGE
        | STACK_TOGGLE | ERRORS_LIST | ERRORS_JOBS | ERRORS_USAGE
    CMD PROFILE_SWITCH <hex> | MODEL_SET <hex> | RESUME_SET <hex>
        | ERRORS_FIX <hex> | ERRORS_REPORT <hex> | SESSIONS <hex> | USAGE <hex> | SPEND <hex>
        | STARMAP <hex> | IMPORT <hex> | CRON <hex> | INBOX <hex> | UNKNOWN <hex>

Hex is lowercase `[0-9a-f]` pairs; decoded bytes must be UTF-8.

Errors are one line:

    ERR <code>  bad_header | bad_running | bad_busy | bad_input | bad_hex | bad_utf8 | trailing_data | too_large

Input above 1 MiB gets `ERR too_large`. A malformed request never yields `OK`.

The Rattle core (`rattle/core/src/main.rt`) and the Rust twin (`src/dispatch.rs`,
binary `lobotomy-tui-core-twin`) implement this exact wire. Callers fall back to
the in-process twin on any refusal, spawn failure, or non-x86_64-Linux target.
