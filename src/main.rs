//! `hermes-tui` binary entry: CLI, terminal setup, event loop, teardown.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;

use crossterm::cursor::Show;
use crossterm::event::{self, Event as TermEvent, KeyEventKind, MouseEventKind};
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use hermes_tui::app::{App, AppConfig};
use hermes_tui::cli::{self, Parsed};
use hermes_tui::engine::{profile_default_model, resolve_binary};
use hermes_tui::theme::{by_name, unknown_theme_message};
use hermes_tui::{VERSION, ui};

fn main() -> ExitCode {
    let parsed = match cli::parse_args(std::env::args().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("hermes-tui: {e}");
            return ExitCode::from(2);
        }
    };
    let args = match parsed {
        Parsed::Help => {
            println!("{}", cli::help_text());
            return ExitCode::SUCCESS;
        }
        Parsed::Version => {
            println!("hermes-tui {VERSION}");
            return ExitCode::SUCCESS;
        }
        Parsed::Run(a) => a,
    };

    let theme = match by_name(&args.theme) {
        Some(t) => t,
        None => {
            eprintln!("hermes-tui: {}", unknown_theme_message(&args.theme));
            return ExitCode::from(2);
        }
    };

    if !args.cwd.is_dir() {
        eprintln!("hermes-tui: --cwd is not a directory: {}", args.cwd.display());
        return ExitCode::from(2);
    }

    // Resolve the hermes binary with a clear message when it is missing.
    let hermes_bin = match resolve_binary(&args.hermes) {
        Some(p) => p,
        None => {
            eprintln!(
                "hermes-tui: hermes binary not found: {}\n  Install Hermes, put `hermes` on PATH, or pass --hermes <path>.\n  (The stack panel alone does not need hermes; a fake engine can be used with --hermes.)",
                args.hermes.display()
            );
            return ExitCode::from(1);
        }
    };

    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| args.cwd.clone());
    let model_label = args
        .model
        .clone()
        .or_else(|| profile_default_model(&args.profile, &home))
        .unwrap_or_else(|| "profile default".to_string());

    let config = AppConfig {
        profile: args.profile,
        model: args.model,
        model_label,
        mode: args.mode,
        style: args.style,
        cwd: args.cwd,
        hermes: hermes_bin,
        resume: args.resume,
        stack_enabled: !args.no_stack,
    };
    let mut app = App::new(config, theme, home);

    // Restore the terminal even if a panic unwinds through the draw loop.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous_hook(info);
    }));

    if let Err(e) = run(&mut app) {
        restore_terminal();
        eprintln!("hermes-tui: {e}");
        return ExitCode::from(1);
    }
    restore_terminal();
    if app.running {
        app.stop_turn();
    }
    ExitCode::SUCCESS
}

fn run(app: &mut App) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = event_loop(&mut terminal, app);
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), DisableMouseCapture, DisableBracketedPaste, LeaveAlternateScreen, Show);
    let _ = terminal.show_cursor();
    result
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, DisableMouseCapture, DisableBracketedPaste, LeaveAlternateScreen, Show);
    let _ = stdout.flush();
}

fn event_loop(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    loop {
        app.poll();
        terminal.draw(|frame| ui::draw(frame, app))?;
        if app.should_quit {
            break;
        }
        if event::poll(Duration::from_millis(40))? {
            match event::read()? {
                TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                    app.handle_key(key.code, key.modifiers);
                }
                TermEvent::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::ScrollUp => app.scroll_up(3),
                    MouseEventKind::ScrollDown => app.scroll_down(3),
                    _ => {}
                },
                TermEvent::Paste(text) => app.paste(&text),
                TermEvent::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}
