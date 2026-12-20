//! Rust twin of the Rattle core (`rattle/core/src/main.rt`): the same `HT1 SUBMIT`
//! stdin/stdout wire (`WIRE.md`) and the same submitted-input dispatch decision. It
//! is the oracle for the vectors and the differential sweep, and the in-process
//! fallback when the Rattle binary is unavailable.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use lobotomy_tui::dispatch::{MAX_REQUEST_BYTES, handle_bytes};

fn main() -> io::Result<ExitCode> {
    let mut buf: Vec<u8> = Vec::new();
    io::stdin().take((MAX_REQUEST_BYTES + 1) as u64).read_to_end(&mut buf)?;
    let response = handle_bytes(&buf);
    let mut out = io::stdout();
    out.write_all(response.as_bytes())?;
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}
