//! Built-in colour palettes.
//!
//! Three palettes ship with the binary: `midnight` (default, dark blue),
//! `ember` (warm dark) and `paper` (light). Every colour is written here from
//! scratch; no palette is copied from another project.

use ratatui::style::Color;

/// Default theme name.
pub const DEFAULT_THEME: &str = "midnight";

/// Names of the built-in themes, in help order.
pub const THEME_NAMES: [&str; 3] = ["midnight", "ember", "paper"];

/// Colour roles used by the renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Theme name.
    pub name: &'static str,
    /// Background of the whole screen.
    pub bg: Color,
    /// Default text.
    pub fg: Color,
    /// Accent: labels, borders, cursors.
    pub accent: Color,
    /// Markdown headings.
    pub heading: Color,
    /// User message text.
    pub user: Color,
    /// Assistant message text.
    pub assistant: Color,
    /// Tool card border and label.
    pub tool: Color,
    /// Error card and error text.
    pub error: Color,
    /// Success / ready indicator.
    pub ok: Color,
    /// Warning / stopped indicator.
    pub warn: Color,
    /// Secondary text.
    pub muted: Color,
    /// Code block background.
    pub code_bg: Color,
    /// Code keyword colour.
    pub code_keyword: Color,
    /// Code string colour.
    pub code_string: Color,
    /// Code number colour.
    pub code_number: Color,
    /// Code comment colour.
    pub code_comment: Color,
    /// Code function/type colour.
    pub code_fn: Color,
    /// Input box background.
    pub input_bg: Color,
    /// Header bar background.
    pub header_bg: Color,
    /// Status bar background.
    pub status_bg: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::midnight()
    }
}

/// Look up a built-in theme by name (case-insensitive).
pub fn by_name(name: &str) -> Option<Theme> {
    match name.trim().to_ascii_lowercase().as_str() {
        "midnight" => Some(Theme::midnight()),
        "ember" => Some(Theme::ember()),
        "paper" => Some(Theme::paper()),
        _ => None,
    }
}

/// Error message for an unknown theme name.
pub fn unknown_theme_message(name: &str) -> String {
    format!("unknown theme '{name}' · available: {}", THEME_NAMES.join(", "))
}

impl Theme {
    /// Dark blue palette (default).
    pub fn midnight() -> Self {
        Self {
            name: "midnight",
            bg: Color::Rgb(11, 15, 26),
            fg: Color::Rgb(214, 222, 235),
            accent: Color::Rgb(122, 162, 247),
            heading: Color::Rgb(125, 207, 255),
            user: Color::Rgb(158, 206, 106),
            assistant: Color::Rgb(214, 222, 235),
            tool: Color::Rgb(224, 175, 104),
            error: Color::Rgb(247, 118, 142),
            ok: Color::Rgb(158, 206, 106),
            warn: Color::Rgb(224, 175, 104),
            muted: Color::Rgb(86, 95, 137),
            code_bg: Color::Rgb(22, 27, 38),
            code_keyword: Color::Rgb(187, 154, 247),
            code_string: Color::Rgb(158, 206, 106),
            code_number: Color::Rgb(255, 158, 100),
            code_comment: Color::Rgb(86, 95, 137),
            code_fn: Color::Rgb(122, 162, 247),
            input_bg: Color::Rgb(17, 24, 39),
            header_bg: Color::Rgb(19, 26, 42),
            status_bg: Color::Rgb(19, 26, 42),
        }
    }

    /// Warm dark palette.
    pub fn ember() -> Self {
        Self {
            name: "ember",
            bg: Color::Rgb(27, 21, 18),
            fg: Color::Rgb(239, 227, 208),
            accent: Color::Rgb(255, 184, 108),
            heading: Color::Rgb(255, 213, 128),
            user: Color::Rgb(142, 192, 124),
            assistant: Color::Rgb(239, 227, 208),
            tool: Color::Rgb(250, 189, 47),
            error: Color::Rgb(251, 73, 52),
            ok: Color::Rgb(184, 187, 38),
            warn: Color::Rgb(250, 189, 47),
            muted: Color::Rgb(146, 131, 116),
            code_bg: Color::Rgb(36, 28, 23),
            code_keyword: Color::Rgb(211, 134, 155),
            code_string: Color::Rgb(184, 187, 38),
            code_number: Color::Rgb(254, 128, 25),
            code_comment: Color::Rgb(146, 131, 116),
            code_fn: Color::Rgb(131, 165, 152),
            input_bg: Color::Rgb(36, 28, 23),
            header_bg: Color::Rgb(42, 33, 27),
            status_bg: Color::Rgb(42, 33, 27),
        }
    }

    /// Light palette.
    pub fn paper() -> Self {
        Self {
            name: "paper",
            bg: Color::Rgb(247, 243, 234),
            fg: Color::Rgb(43, 43, 43),
            accent: Color::Rgb(31, 95, 191),
            heading: Color::Rgb(11, 79, 156),
            user: Color::Rgb(27, 122, 58),
            assistant: Color::Rgb(43, 43, 43),
            tool: Color::Rgb(154, 103, 0),
            error: Color::Rgb(179, 38, 30),
            ok: Color::Rgb(27, 122, 58),
            warn: Color::Rgb(154, 103, 0),
            muted: Color::Rgb(122, 116, 104),
            code_bg: Color::Rgb(236, 230, 218),
            code_keyword: Color::Rgb(112, 43, 143),
            code_string: Color::Rgb(27, 122, 58),
            code_number: Color::Rgb(176, 86, 0),
            code_comment: Color::Rgb(122, 116, 104),
            code_fn: Color::Rgb(31, 95, 191),
            input_bg: Color::Rgb(255, 253, 247),
            header_bg: Color::Rgb(232, 225, 211),
            status_bg: Color::Rgb(232, 225, 211),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_resolve() {
        for name in THEME_NAMES {
            let t = by_name(name).expect("built-in theme");
            assert_eq!(t.name, name);
        }
        assert_eq!(by_name("MODNIGHT"), None);
        assert!(by_name(" Paper ").is_some());
    }

    #[test]
    fn themes_have_distinct_backgrounds() {
        let a = Theme::midnight();
        let b = Theme::ember();
        let c = Theme::paper();
        assert_ne!(a.bg, b.bg);
        assert_ne!(b.bg, c.bg);
        assert_ne!(a.bg, c.bg);
    }

    #[test]
    fn unknown_message_lists_names() {
        let msg = unknown_theme_message("neon");
        assert!(msg.contains("neon"));
        for name in THEME_NAMES {
            assert!(msg.contains(name));
        }
    }
}
