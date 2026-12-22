//! Ratatui rendering: header, chat viewport, stack panel, input box, status bar.
//!
//! [`draw`] is the single entry point; it mutates only the scroll and viewport
//! bookkeeping on [`App`], so a `TestBackend` frame is a faithful snapshot of
//! what a real terminal shows.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, ApprovalCard, Block as ChatBlock, ClarifyCard, ToolResultView, fmt_cost, fmt_int, short_path, truncate_chars,
};
use crate::markdown;
use crate::stack::Health;
use crate::theme::Theme;

const STACK_SIDE_WIDTH: u16 = 40;

/// Draw one full frame.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let theme = app.theme.clone();
    frame.render_widget(Block::default().style(Style::default().bg(theme.bg).fg(theme.fg)), area);

    let input_lines = app.input.lines().len().clamp(1, 5) as u16;
    let input_h = input_lines + 2;
    let stack_side = app.stack.enabled && area.width >= 96;
    let stack_bottom = app.stack.enabled && !stack_side;
    let stack_bottom_h = if stack_bottom { (app.stack.entries.len() as u16 + 3).min(10) } else { 0 };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(stack_bottom_h),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, rows[0], app, &theme);

    let (chat_area, stack_area) = if stack_side {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(20), Constraint::Length(STACK_SIDE_WIDTH)])
            .split(rows[1]);
        (cols[0], Some(cols[1]))
    } else {
        (rows[1], None)
    };

    draw_chat(frame, chat_area, app, &theme);
    if let Some(stack) = stack_area {
        draw_stack(frame, stack, app, &theme);
    }
    if stack_bottom {
        draw_stack(frame, rows[2], app, &theme);
    }
    draw_input(frame, rows[3], app, &theme);
    draw_status(frame, rows[4], app, &theme);
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let muted = Style::default().fg(theme.muted).bg(theme.header_bg);
    let badge = Style::default().fg(theme.bg).bg(theme.accent).add_modifier(Modifier::BOLD);
    let mut header_spans = vec![
        Span::styled(" lobotomy-tui ", badge),
        Span::styled(" profile ", muted),
        Span::styled(
            app.profile.clone(),
            Style::default().fg(theme.accent).bg(theme.header_bg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · model ", muted),
        Span::styled(app.model_label.clone(), Style::default().fg(theme.fg).bg(theme.header_bg)),
        Span::styled(" · mode ", muted),
        Span::styled(
            app.mode.as_str(),
            Style::default().fg(theme.accent).bg(theme.header_bg).add_modifier(Modifier::BOLD),
        ),
    ];
    if app.style != crate::style::WritingStyle::Balanced {
        header_spans.push(Span::styled(" · style ", muted));
        header_spans.push(Span::styled(
            app.style.as_str(),
            Style::default().fg(theme.accent).bg(theme.header_bg).add_modifier(Modifier::BOLD),
        ));
    }
    header_spans.push(Span::styled(" · cwd ", muted));
    header_spans
        .push(Span::styled(short_path(app.cwd(), &app.home), Style::default().fg(theme.fg).bg(theme.header_bg)));
    let left = Line::from(header_spans);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(14)])
        .split(area);

    frame.render_widget(Paragraph::new(left).style(Style::default().bg(theme.header_bg)), cols[0]);

    let (word, color) = match app.connection() {
        "streaming" => ("streaming", theme.accent),
        "error" => ("error", theme.error),
        _ => ("ready", theme.ok),
    };
    let right = Line::from(Span::styled(
        format!("● {word} "),
        Style::default().fg(color).bg(theme.header_bg).add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(
        Paragraph::new(right).alignment(Alignment::Right).style(Style::default().bg(theme.header_bg)),
        cols[1],
    );
}

fn draw_chat(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let content_w = (area.width as usize).saturating_sub(1).max(12);
    let lines = chat_lines(app, content_w, theme);
    app.viewport = area.height as usize;
    app.total_lines = lines.len();
    let max_scroll = lines.len().saturating_sub(app.viewport);
    if app.follow {
        app.scroll = max_scroll;
    } else {
        app.scroll = app.scroll.min(max_scroll);
    }
    let visible: Vec<Line<'static>> = lines.into_iter().skip(app.scroll).take(app.viewport.max(1)).collect();
    let paragraph = if visible.is_empty() {
        Paragraph::new(Line::from(Span::styled(
            " ask Lobotomy Labs anything — Enter sends, @path attaches a file, /help lists commands",
            Style::default().fg(theme.muted),
        )))
    } else {
        Paragraph::new(visible)
    };
    frame.render_widget(paragraph, area);
}

fn draw_input(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let border_color = if app.running { theme.muted } else { theme.accent };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(Span::styled(" message ", Style::default().fg(theme.muted)))
        .style(Style::default().bg(theme.input_bg).fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let height = inner.height as usize;
    let cursor_line = app.input.cursor_line();
    let cursor_col = app.input.cursor_col();
    let lines = app.input.lines();
    let start = cursor_line.saturating_sub(height.saturating_sub(1));

    let mut text_lines: Vec<Line<'static>> = Vec::new();
    if app.input.is_empty() {
        text_lines.push(Line::from(Span::styled(
            "Ask Lobotomy Labs…  (@path attaches a file · /help lists commands)",
            Style::default().fg(theme.muted),
        )));
    } else {
        for line in lines.iter().skip(start).take(height) {
            text_lines.push(Line::from(Span::styled((*line).to_string(), Style::default().fg(theme.fg))));
        }
    }
    frame.render_widget(Paragraph::new(text_lines).style(Style::default().bg(theme.input_bg)), inner);

    let row = cursor_line.saturating_sub(start) as u16;
    let x = inner.x + (cursor_col as u16).min(inner.width.saturating_sub(1));
    let y = inner.y + row.min(inner.height.saturating_sub(1));
    frame.set_cursor_position(Position::new(x.min(inner.right().saturating_sub(1)), y));
}

fn draw_status(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let muted = Style::default().fg(theme.muted).bg(theme.status_bg);
    let fg = Style::default().fg(theme.fg).bg(theme.status_bg);
    let (word, conn_color) = match app.connection() {
        "streaming" => ("streaming", theme.accent),
        "error" => ("error", theme.error),
        _ => ("ready", theme.ok),
    };
    let cost_color = if app.cost_usd.is_some() { theme.fg } else { theme.muted };
    let left = Line::from(vec![
        Span::styled(
            format!(" ● {word}"),
            Style::default().fg(conn_color).bg(theme.status_bg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {:>5.1}s", app.elapsed.as_secs_f64()), fg),
        Span::styled("  in ", muted),
        Span::styled(fmt_int(app.tokens.input), fg),
        Span::styled(" out ", muted),
        Span::styled(fmt_int(app.tokens.output), fg),
        Span::styled(" cache ", muted),
        Span::styled(fmt_int(app.tokens.cache_read), fg),
        Span::styled(" cost ", muted),
        Span::styled(
            app.cost_usd.map(fmt_cost).unwrap_or_else(|| "—".to_string()),
            Style::default().fg(cost_color).bg(theme.status_bg),
        ),
        Span::styled(
            if app.style == crate::style::WritingStyle::Balanced {
                format!("  {} · {} · mode {}", app.profile, app.model_label, app.mode.as_str())
            } else {
                format!(
                    "  {} · {} · mode {} · style {}",
                    app.profile,
                    app.model_label,
                    app.mode.as_str(),
                    app.style.as_str()
                )
            },
            muted,
        ),
    ]);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(18)])
        .split(area);
    frame.render_widget(Paragraph::new(left).style(Style::default().bg(theme.status_bg)), cols[0]);
    let right = Line::from(Span::styled(format!("{} ", app.short_session()), muted));
    frame.render_widget(
        Paragraph::new(right).alignment(Alignment::Right).style(Style::default().bg(theme.status_bg)),
        cols[1],
    );
}

fn draw_stack(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    if area.height < 3 {
        return;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.muted))
        .title(Span::styled(" stack ", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)))
        .style(Style::default().bg(theme.bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for entry in &app.stack.entries {
        let (dot, summary_color) = match entry.health {
            Health::Ok => (theme.ok, theme.muted),
            Health::Warn => (theme.warn, theme.warn),
            Health::Down => (theme.error, theme.error),
            Health::Unknown => (theme.muted, theme.muted),
        };
        lines.push(Line::from(vec![
            Span::styled("● ", Style::default().fg(dot)),
            Span::styled(entry.name.clone(), Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)),
            Span::styled("  ", Style::default()),
            Span::styled(entry.summary.clone(), Style::default().fg(summary_color)),
        ]));
    }
    let footer = if app.stack.loading { "checking…" } else { "/stack refreshes · /stack hides" };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(footer, Style::default().fg(theme.muted))));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

/// Build the chat viewport lines for the current transcript.
pub fn chat_lines(app: &App, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let width = width.max(12);
    let mut out: Vec<Line<'static>> = Vec::new();
    let count = app.blocks.len();
    for (idx, block) in app.blocks.iter().enumerate() {
        let is_last = idx + 1 == count;
        match block {
            ChatBlock::User(text) => {
                let style = Style::default().fg(theme.user).add_modifier(Modifier::BOLD);
                out.extend(markdown::wrap_text(text, width, "you › ", "      ", style));
                out.push(Line::default());
            }
            ChatBlock::Assistant(text) => {
                out.push(Line::from(Span::styled(
                    "lobotomy",
                    Style::default().fg(theme.accent).add_modifier(Modifier::BOLD),
                )));
                let mut body = markdown::render_markdown(text, width.saturating_sub(2), theme);
                for line in body.iter_mut() {
                    let mut spans = vec![Span::raw("  ")];
                    spans.append(&mut line.spans);
                    *line = Line::from(spans);
                }
                if is_last && app.running {
                    let cursor = Span::styled("▌", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD));
                    match body.last_mut() {
                        Some(last) => last.spans.push(cursor),
                        None => body.push(Line::from(cursor)),
                    }
                }
                out.extend(body);
                out.push(Line::default());
            }
            ChatBlock::Reasoning(text) => {
                if !app.show_reasoning {
                    continue;
                }
                let style = Style::default().fg(theme.muted).add_modifier(Modifier::ITALIC);
                let mut wrapped =
                    markdown::wrap_text(text, width.saturating_sub(2), "thinking › ", "           ", style);
                if let Some(first) = wrapped.first_mut() {
                    let mut spans = vec![Span::raw(" ")];
                    spans.append(&mut first.spans);
                    *first = Line::from(spans);
                }
                for line in wrapped.iter_mut().skip(1) {
                    let mut spans = vec![Span::raw(" ")];
                    spans.append(&mut line.spans);
                    *line = Line::from(spans);
                }
                out.extend(wrapped);
                out.push(Line::default());
            }
            ChatBlock::Approval(card_data) => {
                out.extend(approval_card(card_data, width, theme));
                out.push(Line::default());
            }
            ChatBlock::Clarify(card_data) => {
                out.extend(clarify_card(card_data, width, theme));
                out.push(Line::default());
            }
            ChatBlock::Tool { name, args, result, .. } => {
                out.extend(tool_card(name, args, result.as_ref(), width, theme));
                out.push(Line::default());
            }
            ChatBlock::Error(msg) => {
                out.extend(error_card(msg, width, theme));
                out.push(Line::default());
            }
            ChatBlock::Info(msg) => {
                let style = Style::default().fg(theme.muted);
                out.extend(markdown::wrap_text(msg, width, "• ", "  ", style));
                out.push(Line::default());
            }
        }
    }
    while out.last().is_some_and(|l| l.spans.is_empty()) {
        out.pop();
    }
    // One column of left margin so nothing touches the terminal edge.
    out.into_iter()
        .map(|mut line| {
            let mut spans = vec![Span::raw(" ")];
            spans.append(&mut line.spans);
            Line::from(spans)
        })
        .collect()
}

fn duration_suffix(ms: Option<u64>) -> String {
    match ms {
        None => String::new(),
        Some(ms) if ms < 1000 => format!(" · {ms}ms"),
        Some(ms) => format!(" · {:.2}s", ms as f64 / 1000.0),
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip_row(row: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in row {
        let sw = UnicodeWidthStr::width(span.content.as_ref());
        if used + sw <= max_w {
            used += sw;
            out.push(span);
            continue;
        }
        let mut piece = String::new();
        let mut pw = 0usize;
        for ch in span.content.chars() {
            let cw = UnicodeWidthStr::width(ch.to_string().as_str());
            if used + pw + cw > max_w {
                break;
            }
            piece.push(ch);
            pw += cw;
        }
        if !piece.is_empty() {
            out.push(Span::styled(piece, span.style));
        }
        break;
    }
    out
}

fn card(label: &str, rows: Vec<Vec<Span<'static>>>, color: Color, card_w: usize) -> Vec<Line<'static>> {
    let card_w = card_w.max(24);
    let inner = card_w.saturating_sub(4);
    let title_text = format!(" {} ", truncate_chars(label, card_w.saturating_sub(8)));
    let tw = UnicodeWidthStr::width(title_text.as_str());
    let fill = card_w.saturating_sub(3 + tw);
    let border = Style::default().fg(color);
    let mut out: Vec<Line<'static>> = Vec::new();
    out.push(Line::from(Span::styled(format!("╭─{}{}╮", title_text, "─".repeat(fill)), border)));
    for row in rows {
        let clipped = clip_row(row, inner);
        let used: usize = clipped.iter().map(|s| UnicodeWidthStr::width(s.content.as_ref())).sum();
        let mut spans = vec![Span::styled("│ ", border)];
        spans.extend(clipped);
        if used < inner {
            spans.push(Span::raw(" ".repeat(inner - used)));
        }
        spans.push(Span::styled(" │", border));
        out.push(Line::from(spans));
    }
    out.push(Line::from(Span::styled(format!("╰{}╯", "─".repeat(card_w.saturating_sub(2))), border)));
    out
}

fn tool_card(
    name: &str,
    args: &str,
    result: Option<&ToolResultView>,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let color = match result {
        Some(r) if r.is_error => theme.error,
        _ => theme.tool,
    };
    let card_w = width.min(110);
    let inner = card_w.saturating_sub(4);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();

    let (status_text, status_color) = match result {
        None => ("running…".to_string(), theme.accent),
        Some(r) if r.is_error => (format!("error{}", duration_suffix(r.duration_ms)), theme.error),
        Some(r) => (format!("ok{}", duration_suffix(r.duration_ms)), theme.ok),
    };
    rows.push(vec![
        Span::styled("status ", Style::default().fg(theme.muted)),
        Span::styled(status_text, Style::default().fg(status_color).add_modifier(Modifier::BOLD)),
    ]);

    let args_disp = if args.is_empty() {
        "(no arguments)".to_string()
    } else {
        truncate_chars(&collapse_ws(args), inner.saturating_sub(8))
    };
    rows.push(vec![
        Span::styled("args   ", Style::default().fg(theme.muted)),
        Span::styled(args_disp, Style::default().fg(theme.fg)),
    ]);

    if let Some(r) = result {
        let flat = collapse_ws(&r.output);
        let text =
            if flat.is_empty() { "(no output)".to_string() } else { truncate_chars(&flat, inner.saturating_sub(10)) };
        rows.push(vec![
            Span::styled("result ", Style::default().fg(theme.muted)),
            Span::styled(text, Style::default().fg(theme.fg)),
        ]);
    }
    card(&format!("tool: {name}"), rows, color, card_w)
}

fn approval_card(card_data: &ApprovalCard, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let card_w = width.min(110);
    let inner = card_w.saturating_sub(4);
    let pending = card_data.decision.is_none();
    let color = if pending { theme.warn } else { theme.ok };
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let status = card_data.decision.clone().unwrap_or_else(|| "pending".to_string());
    rows.push(vec![
        Span::styled("status ", Style::default().fg(theme.muted)),
        Span::styled(status, Style::default().fg(color).add_modifier(Modifier::BOLD)),
    ]);
    let command = if card_data.command.is_empty() {
        "(no command)".to_string()
    } else {
        truncate_chars(&collapse_ws(&card_data.command), inner.saturating_sub(9))
    };
    rows.push(vec![
        Span::styled("command ", Style::default().fg(theme.muted)),
        Span::styled(command, Style::default().fg(theme.fg)),
    ]);
    if !card_data.description.is_empty() {
        let desc = truncate_chars(&collapse_ws(&card_data.description), inner.saturating_sub(13));
        rows.push(vec![
            Span::styled("description ", Style::default().fg(theme.muted)),
            Span::styled(desc, Style::default().fg(theme.fg)),
        ]);
    }
    if pending {
        let mut opts = vec!["once", "deny"];
        if card_data.allow_session {
            opts.push("session");
        }
        if card_data.allow_permanent {
            opts.push("always");
        }
        rows.push(vec![Span::styled(format!("/approve <{}>", opts.join("|")), Style::default().fg(theme.accent))]);
    }
    let label = match &card_data.id {
        Some(id) => format!("approval: {}", truncate_chars(id, 24)),
        None => "approval".to_string(),
    };
    card(&label, rows, color, card_w)
}

fn clarify_card(card_data: &ClarifyCard, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let card_w = width.min(110);
    let inner = card_w.saturating_sub(4);
    let pending = card_data.answer.is_none();
    let color = if pending { theme.accent } else { theme.ok };
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let status = match &card_data.answer {
        None => "pending".to_string(),
        Some(a) => format!("answered: {a}"),
    };
    rows.push(vec![
        Span::styled("status ", Style::default().fg(theme.muted)),
        Span::styled(status, Style::default().fg(color).add_modifier(Modifier::BOLD)),
    ]);
    let question = truncate_chars(&collapse_ws(&card_data.question), inner.saturating_sub(2));
    rows.push(vec![Span::styled(question, Style::default().fg(theme.fg))]);
    if !card_data.choices.is_empty() {
        let joined =
            card_data.choices.iter().enumerate().map(|(i, c)| format!("{}. {c}", i + 1)).collect::<Vec<_>>().join("  ");
        rows.push(vec![
            Span::styled("choices ", Style::default().fg(theme.muted)),
            Span::styled(truncate_chars(&joined, inner.saturating_sub(9)), Style::default().fg(theme.fg)),
        ]);
    }
    if pending {
        rows.push(vec![Span::styled("/approve <answer>", Style::default().fg(theme.accent))]);
    }
    let label = match &card_data.id {
        Some(id) => format!("clarify: {}", truncate_chars(id, 24)),
        None => "clarify".to_string(),
    };
    card(&label, rows, color, card_w)
}

fn error_card(msg: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let card_w = width.min(110);
    let inner = card_w.saturating_sub(4);
    let wrapped = markdown::wrap_text(msg, inner.max(8), "", "", Style::default().fg(theme.error));
    let rows: Vec<Vec<Span<'static>>> = wrapped.into_iter().map(|l| l.spans).collect();
    card("error", rows, theme.error, card_w)
}

/// Render the buffer of a finished `TestBackend` frame as plain text lines.
pub fn buffer_lines(buf: &ratatui::buffer::Buffer) -> Vec<String> {
    let area = buf.area();
    let mut lines = Vec::new();
    for y in area.top()..area.bottom() {
        let mut s = String::new();
        for x in area.left()..area.right() {
            s.push_str(buf[(x, y)].symbol());
        }
        lines.push(s.trim_end().to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppConfig;
    use crate::event::Tokens;
    use crate::mode::AgentMode;
    use crate::stack::{StackEntry, StackState};
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;
    use std::time::Duration;

    fn fixture_app(stack: bool, width_ok: bool) -> App {
        let cfg = AppConfig {
            profile: "dev".to_string(),
            model: None,
            model_label: "deepseek/flash".to_string(),
            mode: AgentMode::Build,
            style: crate::style::WritingStyle::Balanced,
            cwd: PathBuf::from("/home/demo/work"),
            lobotomy: PathBuf::from("lobotomy"),
            resume: None,
            stack_enabled: false,
        };
        let mut app = App::new(cfg, Theme::midnight(), PathBuf::from("/home/demo"));
        app.blocks.clear();
        app.blocks.push(ChatBlock::User("explain the @README.md and say ok".to_string()));
        app.blocks.push(ChatBlock::Assistant(
            "## Plan\n\nUse **bold** and `code`:\n\n```rust\nlet total = 42; // answer\n```\n\n- first item\n- second item"
                .to_string(),
        ));
        app.blocks.push(ChatBlock::Tool {
            name: "read_file".to_string(),
            id: Some("call-1".to_string()),
            args: "path=README.md, limit=80".to_string(),
            result: Some(ToolResultView {
                output: "line one\nline two\n".to_string(),
                is_error: false,
                duration_ms: Some(12),
            }),
        });
        app.blocks.push(ChatBlock::Assistant("Done — the README says hello mention.".to_string()));
        app.session_id = Some("local-055a6eb5ff8c182b0e0d24034b5b5abfbc9af562".to_string());
        app.tokens = Tokens { input: 47800, output: 5, total: 47805, cache_read: 8448, cache_write: 0 };
        app.cost_usd = None;
        app.elapsed = Duration::from_millis(7739);
        app.turns = 1;
        app.running = false;
        app.follow = true;
        if stack {
            let mut st = StackState::new(true, PathBuf::from("/home/demo"));
            st.loading = false;
            st.entries = vec![
                StackEntry { name: "powerkit-hub".to_string(), health: Health::Ok, summary: "ok".to_string() },
                StackEntry {
                    name: "lobby-hub".to_string(),
                    health: Health::Ok,
                    summary: "ok (lobby-hub 0.1.0)".to_string(),
                },
                StackEntry {
                    name: "littlebit".to_string(),
                    health: Health::Warn,
                    summary: "linux stopped · 0 packs".to_string(),
                },
                StackEntry {
                    name: "free-council".to_string(),
                    health: Health::Ok,
                    summary: "3 ready / 13 providers".to_string(),
                },
            ];
            st.checked_at = None;
            app.stack = st;
        }
        let _ = width_ok;
        app
    }

    fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        buffer_lines(terminal.backend().buffer())
    }

    #[test]
    fn frame_shows_header_chat_cards_status() {
        let mut app = fixture_app(false, true);
        let lines = render(&mut app, 100, 30);
        let all = lines.join("\n");
        assert!(all.contains("lobotomy-tui"), "{all}");
        assert!(all.contains("profile dev"), "{all}");
        assert!(all.contains("deepseek/flash"), "{all}");
        assert!(all.contains("~/work"), "{all}");
        assert!(all.contains("● ready"), "{all}");
        assert!(all.contains("you › explain the @README.md"), "{all}");
        assert!(all.contains("## Plan"), "{all}");
        assert!(all.contains("tool: read_file"), "{all}");
        assert!(all.contains("args   path=README.md, limit=80"), "{all}");
        assert!(all.contains("ok · 12ms"), "{all}");
        assert!(all.contains("in 47,800"), "{all}");
        assert!(all.contains("out 5"), "{all}");
        assert!(all.contains("cache 8,448"), "{all}");
        assert!(all.contains("cost —"), "{all}");
        assert!(all.contains("7.7s"), "{all}");
        assert!(all.contains("local-055a6eb5…"), "{all}");
        // Input placeholder is inside the message box.
        assert!(all.contains("Ask Lobotomy Labs…"), "{all}");
    }

    #[test]
    fn reasoning_approval_and_clarify_cards_render() {
        let mut app = fixture_app(false, true);
        app.blocks.clear();
        app.blocks.push(ChatBlock::Reasoning("weighing the options".to_string()));
        app.blocks.push(ChatBlock::Approval(ApprovalCard {
            id: Some("req-1".to_string()),
            command: "rm -rf tmp".to_string(),
            description: "clean temp".to_string(),
            allow_session: true,
            allow_permanent: false,
            decision: None,
        }));
        app.blocks.push(ChatBlock::Clarify(ClarifyCard {
            id: Some("q-1".to_string()),
            question: "Which branch?".to_string(),
            choices: vec!["main".to_string(), "dev".to_string()],
            multi_select: false,
            answer: None,
        }));
        let lines = render(&mut app, 100, 30);
        let all = lines.join("\n");
        assert!(all.contains("thinking › weighing the options"), "{all}");
        assert!(all.contains("approval: req-1"), "{all}");
        assert!(all.contains("command rm -rf tmp"), "{all}");
        assert!(all.contains("clean temp"), "{all}");
        assert!(all.contains("/approve <once|deny|session>"), "{all}");
        assert!(all.contains("clarify: q-1"), "{all}");
        assert!(all.contains("Which branch?"), "{all}");
        assert!(all.contains("1. main  2. dev"), "{all}");
        assert!(all.contains("/approve <answer>"), "{all}");

        // `/reasoning off` hides the thinking block but keeps the cards.
        app.show_reasoning = false;
        let lines = render(&mut app, 100, 30);
        let all = lines.join("\n");
        assert!(!all.contains("thinking ›"), "{all}");
        assert!(all.contains("approval: req-1"), "{all}");
        assert!(all.contains("clarify: q-1"), "{all}");
    }

    #[test]
    fn stack_side_panel_on_wide_terminal() {
        let mut app = fixture_app(true, true);
        let lines = render(&mut app, 120, 30);
        let all = lines.join("\n");
        assert!(all.contains("stack"), "{all}");
        assert!(all.contains("powerkit-hub"), "{all}");
        // The panel is 34 columns wide, so long summaries wrap; compare flattened.
        let flat = all.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("ok (lobby-hub 0.1.0)"), "{all}");
        assert!(flat.contains("3 ready / 13 providers"), "{all}");
        assert!(flat.contains("linux stopped · 0 packs"), "{all}");
    }

    #[test]
    fn stack_moves_to_bottom_on_narrow_terminal() {
        let mut app = fixture_app(true, false);
        let lines = render(&mut app, 70, 34);
        let all = lines.join("\n");
        assert!(all.contains("powerkit-hub"), "{all}");
        assert!(all.contains("free-council"), "{all}");
    }

    #[test]
    fn markdown_heading_is_coloured_and_bold() {
        let mut app = fixture_app(false, true);
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut found = false;
        for y in 0..30 {
            let row: String = (0..100).map(|x| buf[(x, y)].symbol()).collect();
            if row.contains("## Plan") {
                let x = row.find("## Plan").unwrap() as u16 + 3;
                let cell = &buf[(x, y)];
                assert_eq!(cell.fg, Color::Rgb(125, 207, 255), "heading colour");
                found = true;
            }
        }
        assert!(found, "heading row not found");
    }

    #[test]
    fn streaming_cursor_on_last_assistant_block() {
        let mut app = fixture_app(false, true);
        app.blocks.push(ChatBlock::Assistant("still typing".to_string()));
        app.running = true;
        let lines = render(&mut app, 90, 26);
        let all = lines.join("\n");
        assert!(all.contains("still typing▌"), "{all}");
        assert!(all.contains("streaming"), "{all}");
    }

    #[test]
    fn error_card_and_input_text_render() {
        let mut app = fixture_app(false, true);
        app.blocks.push(ChatBlock::Error("provider down".to_string()));
        app.input.set_text("next line\nsecond line".to_string());
        let lines = render(&mut app, 90, 30);
        let all = lines.join("\n");
        assert!(all.contains(" error "), "{all}");
        assert!(all.contains("provider down"), "{all}");
        assert!(all.contains("next line"), "{all}");
        assert!(all.contains("second line"), "{all}");
    }

    #[test]
    fn scrolled_view_hides_later_blocks() {
        let mut app = fixture_app(false, true);
        let lines_full = render(&mut app, 80, 40);
        assert!(lines_full.join("\n").contains("Done — the README"));
        app.scroll_up(60);
        let lines_scrolled = render(&mut app, 80, 10);
        let all = lines_scrolled.join("\n");
        assert!(!all.contains("Done — the README"), "{all}");
        assert!(all.contains("lobotomy-tui"), "header stays: {all}");
    }

    #[test]
    fn snapshot_midnight_frame() {
        let mut app = fixture_app(false, true);
        app.blocks.truncate(4);
        let actual = render(&mut app, 96, 26).join("\n") + "\n";
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/frame_midnight_96x26.txt");
        if std::env::var_os("LOBOTOMY_TUI_BLESS").is_some() {
            std::fs::write(path, &actual).unwrap();
        }
        let expected = std::fs::read_to_string(path).unwrap_or_default().replace("\r\n", "\n");
        assert_eq!(actual, expected, "frame changed; bless with LOBOTOMY_TUI_BLESS=1 cargo test");
    }
}
