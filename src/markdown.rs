//! Clean-room Markdown renderer for the chat viewport.
//!
//! Covers what a chat transcript needs: headings, bold, italic, inline code,
//! fenced code blocks with a small language-aware highlighter, bullets,
//! numbered items, blockquotes, links and word wrapping to the viewport width.
//! Everything here is rendered to ratatui [`Line`]s with explicit styles, so
//! frames can be snapshot-tested with `TestBackend`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

/// One styled token: a word (no whitespace) and its style.
type Token = (String, Style);

/// Render Markdown into styled lines that fit `width` columns.
pub fn render_markdown(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let width = width.max(8);
    let base = Style::default().fg(theme.fg);
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut open_fence: Option<String> = None;

    for raw in text.split('\n') {
        let line = raw.trim_end();
        let trimmed = line.trim_start();

        if trimmed.starts_with("```") {
            match open_fence.take() {
                Some(_) => out.push(Line::default()),
                None => {
                    let lang = trimmed.trim_start_matches('`').trim().to_ascii_lowercase();
                    open_fence = Some(lang);
                }
            }
            continue;
        }

        if let Some(lang) = &open_fence {
            let code_style = Style::default().bg(theme.code_bg).fg(theme.fg);
            if line.trim().is_empty() {
                out.push(Line::from(Span::styled("  ".to_string(), code_style)));
                continue;
            }
            let tokens = highlight_code_line(line, lang, theme);
            out.extend(wrap_code_line(tokens, width, code_style, theme.code_bg));
            continue;
        }

        if trimmed.is_empty() {
            out.push(Line::default());
            continue;
        }

        // Heading: 1–6 leading '#' followed by a space.
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) {
            let rest = &trimmed[hashes..];
            if let Some(content) = rest.strip_prefix(' ') {
                let style = Style::default().fg(theme.heading).add_modifier(Modifier::BOLD);
                let spans = inline_spans(content.trim(), style, theme);
                let prefix = format!("{} ", "#".repeat(hashes));
                out.extend(wrap_styled(&spans, width, &prefix, &prefix, style));
                continue;
            }
        }

        // Blockquote.
        if let Some(content) = trimmed.strip_prefix('>') {
            let content = content.strip_prefix(' ').unwrap_or(content);
            let style = Style::default().fg(theme.muted).add_modifier(Modifier::ITALIC);
            let tokens = words_of(content, style);
            out.extend(wrap_tokens(&tokens, width, "│ ", "│ ", Style::default().fg(theme.muted)));
            continue;
        }

        // Bullet.
        for marker in ["- ", "* ", "+ "] {
            if let Some(content) = trimmed.strip_prefix(marker) {
                let tokens = simplify_inline(content, base, theme);
                out.extend(wrap_tokens(&tokens, width, "• ", "  ", base));
                break;
            }
        }
        if is_bullet(trimmed) {
            continue;
        }

        // Numbered item: digits followed by ". ".
        if let Some((marker, content)) = numbered_marker(trimmed) {
            let pad = " ".repeat(UnicodeWidthStr::width(marker.as_str()));
            let tokens = simplify_inline(content, base, theme);
            out.extend(wrap_tokens(&tokens, width, &marker, &pad, base));
            continue;
        }

        let spans = inline_spans(trimmed, base, theme);
        out.extend(wrap_styled(&spans, width, "", "", base));
    }

    out
}

fn is_bullet(trimmed: &str) -> bool {
    ["- ", "* ", "+ "].iter().any(|m| trimmed.starts_with(m))
}

fn numbered_marker(trimmed: &str) -> Option<(String, &str)> {
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let rest = &trimmed[digits..];
    let content = rest.strip_prefix(". ")?;
    Some((format!("{}. ", &trimmed[..digits]), content))
}

/// Wrap plain text (no Markdown parsing) with prefixes on the first and
/// continuation lines. Embedded newlines start a new prefixed line group.
pub fn wrap_text(text: &str, width: usize, first_prefix: &str, cont_prefix: &str, style: Style) -> Vec<Line<'static>> {
    let width = width.max(8);
    let mut out = Vec::new();
    for (i, part) in text.split('\n').enumerate() {
        let first = if i == 0 { first_prefix } else { cont_prefix };
        if part.trim().is_empty() {
            out.push(if first.is_empty() {
                Line::default()
            } else {
                Line::from(Span::styled(first.to_string(), style))
            });
            continue;
        }
        let tokens = words_of(part, style);
        out.extend(wrap_tokens(&tokens, width, first, cont_prefix, style));
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

fn words_of(text: &str, style: Style) -> Vec<Token> {
    text.split_whitespace().map(|w| (w.to_string(), style)).collect::<Vec<_>>()
}

fn simplify_inline(text: &str, base: Style, theme: &Theme) -> Vec<Token> {
    tokens_from_spans(&inline_spans(text, base, theme))
}

/// Convert styled spans into whitespace-separated words without introducing
/// spaces where the source had none (e.g. `code:` stays one token).
fn tokens_from_spans(spans: &[(String, Style)]) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut word = String::new();
    let mut word_style: Option<Style> = None;
    for (text, style) in spans {
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), word_style.unwrap_or(*style)));
                    word_style = None;
                }
            } else {
                if word_style.is_none() {
                    word_style = Some(*style);
                }
                word.push(ch);
            }
        }
    }
    if !word.is_empty() {
        out.push((word, word_style.unwrap_or_else(|| spans.first().map(|s| s.1).unwrap_or_default())));
    }
    out
}

fn wrap_styled(
    spans: &[(String, Style)],
    width: usize,
    first_prefix: &str,
    cont_prefix: &str,
    base: Style,
) -> Vec<Line<'static>> {
    let tokens = tokens_from_spans(spans);
    wrap_tokens(&tokens, width, first_prefix, cont_prefix, base)
}

/// Lay out one highlighted code line, wrapping at `width` and painting the
/// code background across the full line.
fn wrap_code_line(tokens: Vec<Token>, width: usize, base: Style, code_bg: Color) -> Vec<Line<'static>> {
    let avail = width.saturating_sub(2).max(8);
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let mut started = false;

    fn finish(spans: &mut Vec<Span<'static>>, used: usize, width: usize, base: Style, out: &mut Vec<Line<'static>>) {
        if used < width {
            spans.push(Span::styled(" ".repeat(width - used), base));
        }
        out.push(Line::from(std::mem::take(spans)));
    }

    for (text, style) in tokens {
        let style = style.bg(code_bg);
        let mut chunk = String::new();
        for ch in text.chars() {
            let cw = UnicodeWidthStr::width(ch.to_string().as_str());
            if used + cw > avail && used > 2 {
                if !chunk.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                finish(&mut spans, used, width, base, &mut out);
                used = 0;
                started = false;
            }
            if !started {
                spans.push(Span::styled("  ".to_string(), base));
                used = 2;
                started = true;
            }
            chunk.push(ch);
            used += cw;
        }
        if !chunk.is_empty() {
            spans.push(Span::styled(chunk, style));
        }
    }
    if started || out.is_empty() {
        if !started {
            spans.push(Span::styled("  ".to_string(), base));
            used = 2;
        }
        finish(&mut spans, used, width, base, &mut out);
    }
    out
}

/// Split a token that is wider than `max` into chunks that fit.
fn split_long(tokens: &[Token], max: usize) -> Vec<Token> {
    let max = max.max(1);
    let mut out = Vec::with_capacity(tokens.len());
    for (word, style) in tokens {
        if UnicodeWidthStr::width(word.as_str()) <= max {
            out.push((word.clone(), *style));
            continue;
        }
        let mut chunk = String::new();
        let mut w = 0usize;
        for ch in word.chars() {
            let cw = UnicodeWidthStr::width(ch.to_string().as_str());
            if w + cw > max && !chunk.is_empty() {
                out.push((std::mem::take(&mut chunk), *style));
                w = 0;
            }
            chunk.push(ch);
            w += cw;
        }
        if !chunk.is_empty() {
            out.push((chunk, *style));
        }
    }
    out
}

/// Greedy word wrap of styled tokens into lines of at most `width` columns.
fn wrap_tokens(
    tokens: &[Token],
    width: usize,
    first_prefix: &str,
    cont_prefix: &str,
    base: Style,
) -> Vec<Line<'static>> {
    let width = width.max(8);
    let max_prefix = UnicodeWidthStr::width(first_prefix).max(UnicodeWidthStr::width(cont_prefix));
    if max_prefix + 4 >= width {
        // Not enough room for a prefix plus a word: fall back to a plain line.
        let mut spans = Vec::new();
        for (i, (w, s)) in tokens.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" ".to_string(), base));
            }
            spans.push(Span::styled(w.clone(), *s));
        }
        return vec![Line::from(spans)];
    }
    let tokens = split_long(tokens, width - max_prefix);
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let mut on_line = false;
    let mut prefix = first_prefix;
    let mut prefix_w = UnicodeWidthStr::width(prefix);

    for (word, style) in &tokens {
        let ww = UnicodeWidthStr::width(word.as_str());
        if on_line && used + 1 + ww > width {
            out.push(Line::from(std::mem::take(&mut spans)));
            prefix = cont_prefix;
            prefix_w = UnicodeWidthStr::width(prefix);
            used = 0;
            on_line = false;
        }
        if !on_line {
            if !prefix.is_empty() {
                spans.push(Span::styled(prefix.to_string(), base));
                used += prefix_w;
            }
            spans.push(Span::styled(word.clone(), *style));
            used += ww;
            on_line = true;
        } else {
            spans.push(Span::styled(" ".to_string(), base));
            spans.push(Span::styled(word.clone(), *style));
            used += 1 + ww;
        }
    }
    if on_line || out.is_empty() {
        if !on_line && !prefix.is_empty() {
            spans.push(Span::styled(prefix.to_string(), base));
        }
        out.push(Line::from(spans));
    }
    out
}

/// Parse inline Markdown: `**bold**`, `*italic*`, `` `code` `` and `[text](url)`.
fn inline_spans(text: &str, base: Style, theme: &Theme) -> Vec<(String, Style)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(String, Style)> = Vec::new();
    let mut buf = String::new();
    let bold = base.add_modifier(Modifier::BOLD);
    let italic = base.add_modifier(Modifier::ITALIC);
    let code = Style::default().fg(theme.code_keyword).bg(theme.code_bg);
    let link = Style::default().fg(theme.accent).add_modifier(Modifier::UNDERLINED);
    let mut i = 0usize;

    while i < chars.len() {
        // **bold**
        if chars[i] == '*'
            && i + 1 < chars.len()
            && chars[i + 1] == '*'
            && let Some(end) = find_pair(&chars, i + 2, '*')
        {
            flush(&mut out, &mut buf, base);
            let inner: String = chars[i + 2..end].iter().collect();
            if !inner.is_empty() {
                out.push((inner, bold));
            }
            i = end + 2;
            continue;
        }
        // *italic*
        if chars[i] == '*'
            && i + 1 < chars.len()
            && chars[i + 1] != '*'
            && chars[i + 1] != ' '
            && let Some(end) = find_char(&chars, i + 1, '*')
            && end > i + 1
        {
            flush(&mut out, &mut buf, base);
            let inner: String = chars[i + 1..end].iter().collect();
            out.push((inner, italic));
            i = end + 1;
            continue;
        }
        // `code`
        if chars[i] == '`'
            && let Some(end) = find_char(&chars, i + 1, '`')
        {
            flush(&mut out, &mut buf, base);
            let inner: String = chars[i + 1..end].iter().collect();
            if !inner.is_empty() {
                out.push((inner, code));
            }
            i = end + 1;
            continue;
        }
        // [label](url)
        if chars[i] == '['
            && let Some(close) = find_char(&chars, i + 1, ']')
            && close + 1 < chars.len()
            && chars[close + 1] == '('
            && let Some(paren) = find_char(&chars, close + 2, ')')
        {
            let label: String = chars[i + 1..close].iter().collect();
            let url: String = chars[close + 2..paren].iter().collect();
            flush(&mut out, &mut buf, base);
            out.push((label, link));
            out.push((" ".to_string(), base));
            out.push((format!("({url})"), Style::default().fg(theme.muted)));
            i = paren + 1;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush(&mut out, &mut buf, base);
    out
}

fn flush(out: &mut Vec<(String, Style)>, buf: &mut String, style: Style) {
    if !buf.is_empty() {
        out.push((std::mem::take(buf), style));
    }
}

fn find_char(chars: &[char], from: usize, needle: char) -> Option<usize> {
    (from..chars.len()).find(|&i| chars[i] == needle)
}

/// Find the next `**` pair at or after `from`; returns the index of its first `*`.
fn find_pair(chars: &[char], from: usize, needle: char) -> Option<usize> {
    let mut i = from;
    while i + 1 < chars.len() {
        if chars[i] == needle && chars[i + 1] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn keyword_list(lang: &str) -> (&'static [&'static str], &'static [&'static str]) {
    const RUST: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
        "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    ];
    const PYTHON: &[&str] = &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
        "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
    ];
    const JS: &[&str] = &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "let",
        "new",
        "null",
        "of",
        "return",
        "static",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "undefined",
        "var",
        "while",
        "yield",
    ];
    const SHELL: &[&str] = &[
        "case", "cd", "do", "done", "echo", "else", "esac", "exit", "export", "fi", "for", "function", "if", "in",
        "local", "read", "return", "set", "then", "unset", "while",
    ];
    const CONFIG: &[&str] = &["false", "null", "true", "yes", "no"];
    const EMPTY: &[&str] = &[];
    match lang {
        "rs" | "rust" => (RUST, &["//"]),
        "py" | "python" => (PYTHON, &["#"]),
        "js" | "javascript" | "ts" | "typescript" | "jsx" | "tsx" | "json" => (JS, &["//"]),
        "sh" | "bash" | "shell" | "zsh" | "console" => (SHELL, &["#"]),
        "toml" | "yaml" | "yml" | "ini" | "conf" => (CONFIG, &["#"]),
        _ => (EMPTY, &[]),
    }
}

/// Highlight one line of a fenced code block.
///
/// Small hand-written tokenizer: comments, strings, numbers, keywords,
/// call-like identifiers and types. Unknown languages get plain code styling.
pub fn highlight_code_line(line: &str, lang: &str, theme: &Theme) -> Vec<Token> {
    let (keywords, comment_starts) = keyword_list(lang);
    let fg = Style::default().fg(theme.fg);
    let kw = Style::default().fg(theme.code_keyword);
    let st = Style::default().fg(theme.code_string);
    let num = Style::default().fg(theme.code_number);
    let cm = Style::default().fg(theme.code_comment).add_modifier(Modifier::ITALIC);
    let fnn = Style::default().fg(theme.code_fn);
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        // Comments run to end of line.
        let mut comment = false;
        for start in comment_starts {
            let sc: Vec<char> = start.chars().collect();
            if i + sc.len() <= chars.len() && chars[i..i + sc.len()] == sc[..] {
                comment = true;
                break;
            }
        }
        if comment {
            out.push((chars[i..].iter().collect(), cm));
            break;
        }
        // Strings.
        if ch == '"' || ch == '\'' || ch == '`' {
            let quote = ch;
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push((chars[start..i].iter().collect(), st));
            continue;
        }
        // Numbers.
        if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_') {
                i += 1;
            }
            out.push((chars[start..i].iter().collect(), num));
            continue;
        }
        // Identifiers.
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let is_call = chars.get(i).is_some_and(|c| *c == '(');
            let style = if keywords.contains(&word.as_str()) {
                kw
            } else if is_call || word.chars().next().is_some_and(|c| c.is_uppercase()) {
                fnn
            } else {
                fg
            };
            out.push((word, style));
            continue;
        }
        // Whitespace and punctuation.
        if ch.is_whitespace() {
            let start = i;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            out.push((chars[start..i].iter().collect(), fg));
            continue;
        }
        out.push((ch.to_string(), fg));
        i += 1;
    }
    out
}

/// Style helper for tests and diagnostics.
pub fn style_fg(style: Style) -> Option<Color> {
    style.fg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::midnight()
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn line_width(line: &Line<'_>) -> usize {
        UnicodeWidthStr::width(line_text(line).as_str())
    }

    #[test]
    fn heading_uses_heading_colour_and_bold() {
        let t = theme();
        let lines = render_markdown("## Plan for today", 40, &t);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line_text(line).trim_end(), "## Plan for today");
        let span = line.spans.iter().find(|s| s.content.contains("Plan")).expect("heading span");
        assert_eq!(span.style.fg, Some(t.heading));
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn bold_and_inline_code_in_paragraph() {
        let t = theme();
        let lines = render_markdown("use **this** and `that` now", 80, &t);
        let joined: Vec<Span<'_>> = lines.iter().flat_map(|l| l.spans.clone()).collect();
        let bold = joined.iter().find(|s| s.content == "this").expect("bold span");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let code = joined.iter().find(|s| s.content == "that").expect("code span");
        assert_eq!(code.style.fg, Some(t.code_keyword));
        assert_eq!(code.style.bg, Some(t.code_bg));
    }

    #[test]
    fn code_fence_highlights_keywords_strings_numbers() {
        let t = theme();
        let md = "before\n```rust\nlet n = 42; // answer\nprintln!(\"hi\");\n```\nafter";
        let lines = render_markdown(md, 60, &t);
        let flat: Vec<Span<'_>> = lines.iter().flat_map(|l| l.spans.clone()).collect();
        let kw = flat.iter().find(|s| s.content == "let").expect("let keyword");
        assert_eq!(kw.style.fg, Some(t.code_keyword));
        let num = flat.iter().find(|s| s.content == "42").expect("number");
        assert_eq!(num.style.fg, Some(t.code_number));
        let string = flat.iter().find(|s| s.content == "\"hi\"").expect("string");
        assert_eq!(string.style.fg, Some(t.code_string));
        let comment = flat.iter().find(|s| s.content.contains("// answer")).expect("comment");
        assert_eq!(comment.style.fg, Some(t.code_comment));
        // Code rows carry the code background on their spans.
        let code_line = lines.iter().find(|l| line_text(l).contains("let n")).unwrap();
        assert!(code_line.spans.iter().any(|s| s.style.bg == Some(t.code_bg)));
        // Closing fence becomes a blank separator and `after` renders.
        assert!(lines.iter().any(|l| line_text(l).contains("after")));
    }

    #[test]
    fn bullets_numbered_and_quotes() {
        let t = theme();
        let lines = render_markdown("- one\n1. two\n> quoted", 40, &t);
        let joined: Vec<String> = lines.iter().map(line_text).collect();
        assert!(joined.iter().any(|l| l.starts_with("• one")), "{joined:?}");
        assert!(joined.iter().any(|l| l.starts_with("1. two")), "{joined:?}");
        assert!(joined.iter().any(|l| l.starts_with("│ quoted")), "{joined:?}");
    }

    #[test]
    fn links_render_label_and_url() {
        let t = theme();
        let lines = render_markdown("[docs](https://example.com/x)", 60, &t);
        let text = line_text(&lines[0]);
        assert!(text.contains("docs"));
        assert!(text.contains("(https://example.com/x)"));
    }

    #[test]
    fn long_paragraph_wraps_within_width() {
        let t = theme();
        let words = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
        let lines = render_markdown(words, 24, &t);
        assert!(lines.len() >= 2);
        for line in &lines {
            assert!(line_width(line) <= 24, "line too wide: {:?}", line_text(line));
        }
        let rejoined: String = lines.iter().map(|l| line_text(l).trim().to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(rejoined, words);
    }

    #[test]
    fn very_long_word_is_split() {
        let t = theme();
        let long = "x".repeat(100);
        let lines = render_markdown(&long, 30, &t);
        assert!(lines.len() >= 4);
        for line in &lines {
            assert!(line_width(line) <= 30);
        }
        let total: usize = lines.iter().map(|l| line_text(l).chars().filter(|c| *c == 'x').count()).sum();
        assert_eq!(total, 100);
    }

    #[test]
    fn empty_input_is_empty_output() {
        let t = theme();
        let lines = render_markdown("", 40, &t);
        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0]), "");
    }

    #[test]
    fn wrap_text_handles_newlines_and_empty_lines() {
        let style = Style::default();
        let lines = wrap_text("one two\n\nthree", 30, "you › ", "      ", style);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "you › one two");
        assert_eq!(texts[2], "      three");
    }

    #[test]
    fn plain_language_code_is_not_coloured_as_keywords() {
        let t = theme();
        let tokens = highlight_code_line("let x = 1", "unknown", &t);
        let word = tokens.iter().find(|(s, _)| s == "let").unwrap();
        assert_eq!(word.1.fg, Some(t.fg));
    }
}
