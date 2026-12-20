//! `lobotomy-tui` — a terminal front-end for the Lobotomy stack.
//!
//! One message at a time is sent to `lobotomy chat --format stream-json`; the
//! newline-delimited JSON stream is parsed into [`event::Event`] values, folded
//! into chat [`app::Block`]s, and drawn with ratatui. A side panel reports the
//! measured health of the local hubs and CLIs (`powerkit-hub`, `lobby-hub`,
//! `littlebit`, `free-council`).
//!
//! This crate is a clean-room implementation for the Lobotomy stack. It was
//! inspired by [noname](https://github.com/noname-tools/noname) (AGPL-3.0-only)
//! in spirit only; no code, comments, tables or tests were copied from it.

pub mod app;
pub mod cli;
pub mod cron;
pub mod dispatch;
pub mod engine;
pub mod event;
pub mod import;
pub mod inbox;
pub mod markdown;
pub mod mentions;
pub mod mode;
pub mod sessions;
pub mod spend;
pub mod stack;
pub mod starmap;
pub mod style;
pub mod theme;
pub mod ui;
pub mod usage;

/// Crate version, from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
