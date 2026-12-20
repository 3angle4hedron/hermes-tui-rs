//! `lobotomy-tui` binary entry: CLI, terminal setup, event loop, teardown.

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

use lobotomy_tui::app::{App, AppConfig};
use lobotomy_tui::cli::{self, Parsed};
use lobotomy_tui::engine::{profile_default_model, resolve_binary};
use lobotomy_tui::theme::{by_name, unknown_theme_message};
use lobotomy_tui::{VERSION, ui};

fn main() -> ExitCode {
    let parsed = match cli::parse_args(std::env::args().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lobotomy-tui: {e}");
            return ExitCode::from(2);
        }
    };
    let args = match parsed {
        Parsed::Help => {
            println!("{}", cli::help_text());
            return ExitCode::SUCCESS;
        }
        Parsed::Version => {
            println!("lobotomy-tui {VERSION}");
            return ExitCode::SUCCESS;
        }
        Parsed::Run(a) => a,
    };

    let theme = match by_name(&args.theme) {
        Some(t) => t,
        None => {
            eprintln!("lobotomy-tui: {}", unknown_theme_message(&args.theme));
            return ExitCode::from(2);
        }
    };

    if !args.cwd.is_dir() {
        eprintln!("lobotomy-tui: --cwd is not a directory: {}", args.cwd.display());
        return ExitCode::from(2);
    }

    // Resolve the lobotomy binary with a clear message when it is missing.
    let lobotomy_bin = match resolve_binary(&args.lobotomy) {
        Some(p) => p,
        None => {
            eprintln!(
                "lobotomy-tui: lobotomy binary not found: {}\n  Install Lobotomy Labs, put `lobotomy` on PATH, or pass --lobotomy <path>.\n  (The stack panel alone does not need lobotomy; a fake engine can be used with --lobotomy.)",
                args.lobotomy.display()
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
        lobotomy: lobotomy_bin,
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
        eprintln!("lobotomy-tui: {e}");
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
