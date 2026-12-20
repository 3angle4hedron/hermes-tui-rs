//! Render one real `lobotomy-tui` frame from a recorded stream-json fixture and
//! write it as a self-contained HTML page (used for `docs/img/hero.png`).
//!
//! The frame comes from the crate's own `App` + `ui::draw` on ratatui's
//! `TestBackend`, fed through the real event parser; the stack panel values are
//! collected live from this machine's hubs and CLIs. Nothing is hand-drawn.

use std::fmt::Write as FmtWrite;
use std::path::PathBuf;

use lobotomy_tui::app::{App, AppConfig, Block};
use lobotomy_tui::engine::profile_default_model;
use lobotomy_tui::event::parse_event_line;
use lobotomy_tui::stack::{StackState, collect_entries};
use lobotomy_tui::theme::{Theme, by_name};
use lobotomy_tui::ui;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;

const WIDTH: u16 = 120;
const HEIGHT: u16 = 39;
const FIXTURE: &str = include_str!("fixtures/session.jsonl");

fn css(color: Option<Color>, fallback: &str) -> String {
    match color {
        Some(Color::Rgb(r, g, b)) => format!("#{r:02x}{g:02x}{b:02x}"),
        Some(Color::Reset) | None => fallback.to_string(),
        Some(Color::Black) => "#000000".to_string(),
        Some(Color::Red) => "#ff0000".to_string(),
        Some(Color::Green) => "#00ff00".to_string(),
        Some(Color::Yellow) => "#ffff00".to_string(),
        Some(Color::Blue) => "#0000ff".to_string(),
        Some(Color::Magenta) => "#ff00ff".to_string(),
        Some(Color::Cyan) => "#00ffff".to_string(),
        Some(Color::Gray) => "#808080".to_string(),
        Some(Color::DarkGray) => "#404040".to_string(),
        Some(Color::White) => "#ffffff".to_string(),
        Some(_) => fallback.to_string(),
    }
}

fn escape(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn html(buf: &Buffer, theme: &Theme, caption: &str) -> String {
    let area = buf.area();
    let bg = css(Some(theme.bg), "#000000");
    let fg = css(Some(theme.fg), "#ffffff");
    let mut rows_html = String::new();
    for y in area.top()..area.bottom() {
        // Merge neighbouring cells that share fg/bg/bold into one span.
        let mut spans: Vec<(String, String, String, bool)> = Vec::new();
        for x in area.left()..area.right() {
            let cell = &buf[(x, y)];
            let style = cell.style();
            let c_fg = css(style.fg, &fg);
            let c_bg = css(style.bg, &bg);
            let bold = style.add_modifier.contains(ratatui::style::Modifier::BOLD);
            let symbol = cell.symbol();
            match spans.last_mut() {
                Some(last) if last.1 == c_fg && last.2 == c_bg && last.3 == bold => last.0.push_str(symbol),
                _ => spans.push((symbol.to_string(), c_fg, c_bg, bold)),
            }
        }
        for (text, c_fg, c_bg, bold) in spans {
            let weight = if bold { "font-weight:700;" } else { "" };
            let _ = write!(rows_html, "<span style=\"color:{c_fg};background:{c_bg};{weight}\">");
            escape(&text, &mut rows_html);
            rows_html.push_str("</span>");
        }
        rows_html.push('\n');
    }

    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>lobotomy-tui — {caption}</title>
<style>
  html,body{{margin:0;height:100%;background:#070b14;}}
  body{{display:flex;align-items:center;justify-content:center;font-family:'DejaVu Sans','Liberation Sans',sans-serif;}}
  .wrap{{width:1120px;}}
  .bar{{display:flex;align-items:center;gap:8px;margin:0 8px 10px;color:#8a94b8;font-size:12px;letter-spacing:.04em;}}
  .dot{{width:11px;height:11px;border-radius:50%;display:inline-block;}}
  .caption{{margin-left:auto;}}
  .term{{background:{bg};border-radius:14px;padding:20px 22px;box-shadow:0 24px 70px rgba(0,0,0,.65),0 0 0 1px rgba(255,255,255,.07);overflow:hidden;}}
  pre{{margin:0;font-family:'DejaVu Sans Mono','Liberation Mono',monospace;font-size:13.2px;line-height:1.36;color:{fg};white-space:pre;letter-spacing:0;}}
</style></head><body><div class="wrap">
  <div class="bar"><span class="dot" style="background:#f7768e"></span><span class="dot" style="background:#e0af68"></span><span class="dot" style="background:#9ece6a"></span><span>lobotomy-tui {version} · theme {theme_name}</span><span class="caption">{caption}</span></div>
  <div class="term"><pre>{rows}</pre></div>
</div></body></html>
"#,
        caption = caption,
        bg = bg,
        fg = fg,
        version = lobotomy_tui::VERSION,
        theme_name = theme.name,
        rows = rows_html
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.first().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("docs/img/hero.html"));
    let theme_name = args.get(1).cloned().unwrap_or_else(|| "midnight".to_string());
    let theme = by_name(&theme_name).unwrap_or_else(Theme::midnight);
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let model = profile_default_model("dev", &home).unwrap_or_else(|| "profile default".to_string());

    let config = AppConfig {
        profile: "dev".to_string(),
        model: None,
        model_label: model,
        mode: lobotomy_tui::mode::AgentMode::Build,
        style: lobotomy_tui::style::WritingStyle::Balanced,
        cwd: root,
        lobotomy: PathBuf::from("lobotomy"),
        resume: None,
        stack_enabled: false,
    };
    let mut app = App::new(config, theme.clone(), home.clone());
    app.blocks.clear();
    app.blocks.push(Block::User("explain @README.md and show a tool card".to_string()));
    for line in FIXTURE.lines() {
        if let Some(ev) = parse_event_line(line) {
            app.apply_event(ev);
        }
    }
    // The stack panel shows real measurements taken here, not fixture data.
    let entries = collect_entries(&home);
    let mut stack = StackState::new(true, home.clone());
    stack.entries = entries;
    stack.loading = false;
    app.stack = stack;

    let backend = TestBackend::new(WIDTH, HEIGHT);
    let mut terminal = Terminal::new(backend).expect("test backend");
    terminal.draw(|frame| ui::draw(frame, &mut app)).expect("draw frame");
    println!("viewport={} scroll={} total={} follow={}", app.viewport, app.scroll, app.total_lines, app.follow);
    let page = html(terminal.backend().buffer(), &theme, "fixture session · real renderer output");
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out, page).expect("write html");
    println!("wrote {} ({}x{} cells)", out.display(), WIDTH, HEIGHT);
}
