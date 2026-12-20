//! Writing styles: concise, balanced, creative, formal, technical, academic,
//! playful, persuasive and custom. Mirrors the desktop style picker and the
//! Lobotomy Labs `session.style` semantics: a style carries the matching directive
//! into the prompt; balanced (the default) leaves the prompt untouched.

/// The nine writing styles, in picker order.
pub const WRITING_STYLES: [&str; 9] =
    ["concise", "balanced", "creative", "formal", "technical", "academic", "playful", "persuasive", "custom"];

/// One writing style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WritingStyle {
    /// Short, direct answers.
    Concise,
    /// Natural and balanced (default).
    #[default]
    Balanced,
    /// More imaginative and expressive.
    Creative,
    /// Polished, professional prose.
    Formal,
    /// Precise engineering detail.
    Technical,
    /// Scholarly, cited, measured.
    Academic,
    /// Light, witty tone.
    Playful,
    /// Clear argument, strong close.
    Persuasive,
    /// The user's own description (`style_custom`).
    Custom,
}

/// Normalize a style word to a known style, defaulting to balanced like the
/// gateway.
pub fn normalize_writing_style(value: &str) -> WritingStyle {
    WritingStyle::parse(value).unwrap_or_default()
}

impl WritingStyle {
    /// Every style, in picker order.
    pub fn all() -> &'static [WritingStyle] {
        &[
            WritingStyle::Concise,
            WritingStyle::Balanced,
            WritingStyle::Creative,
            WritingStyle::Formal,
            WritingStyle::Technical,
            WritingStyle::Academic,
            WritingStyle::Playful,
            WritingStyle::Persuasive,
            WritingStyle::Custom,
        ]
    }

    /// Parse one exact style word (case-insensitive, trimmed); unknown is `None`.
    pub fn parse(value: &str) -> Option<WritingStyle> {
        match value.trim().to_ascii_lowercase().as_str() {
            "concise" => Some(WritingStyle::Concise),
            "balanced" => Some(WritingStyle::Balanced),
            "creative" => Some(WritingStyle::Creative),
            "formal" => Some(WritingStyle::Formal),
            "technical" => Some(WritingStyle::Technical),
            "academic" => Some(WritingStyle::Academic),
            "playful" => Some(WritingStyle::Playful),
            "persuasive" => Some(WritingStyle::Persuasive),
            "custom" => Some(WritingStyle::Custom),
            _ => None,
        }
    }

    /// Lowercase style name used in config and in `/style`.
    pub fn as_str(&self) -> &'static str {
        match self {
            WritingStyle::Concise => "concise",
            WritingStyle::Balanced => "balanced",
            WritingStyle::Creative => "creative",
            WritingStyle::Formal => "formal",
            WritingStyle::Technical => "technical",
            WritingStyle::Academic => "academic",
            WritingStyle::Playful => "playful",
            WritingStyle::Persuasive => "persuasive",
            WritingStyle::Custom => "custom",
        }
    }

    /// Display label for the picker.
    pub fn label(&self) -> &'static str {
        match self {
            WritingStyle::Concise => "Concise",
            WritingStyle::Balanced => "Balanced",
            WritingStyle::Creative => "Creative",
            WritingStyle::Formal => "Formal",
            WritingStyle::Technical => "Technical",
            WritingStyle::Academic => "Academic",
            WritingStyle::Playful => "Playful",
            WritingStyle::Persuasive => "Persuasive",
            WritingStyle::Custom => "Custom",
        }
    }

    /// One-line hint shown next to the style name.
    pub fn hint(&self) -> &'static str {
        match self {
            WritingStyle::Concise => "Short, direct answers",
            WritingStyle::Balanced => "Natural and balanced",
            WritingStyle::Creative => "More imaginative and expressive",
            WritingStyle::Formal => "Polished, professional prose",
            WritingStyle::Technical => "Precise engineering detail",
            WritingStyle::Academic => "Scholarly, cited, measured",
            WritingStyle::Playful => "Light, witty tone",
            WritingStyle::Persuasive => "Clear argument, strong close",
            WritingStyle::Custom => "Your own description",
        }
    }

    /// The prompt directive for a style; empty for balanced (the default the
    /// Lobotomy Labs CLI already runs with) and for custom with no description.
    pub fn directive(&self, custom: &str) -> String {
        match self {
            WritingStyle::Balanced => String::new(),
            WritingStyle::Concise => "## Writing style: CONCISE\n\
                 Answer in the fewest clear words that still solve the task. Short sentences; no \
                 filler, no restatement, no preamble."
                .to_string(),
            WritingStyle::Creative => "## Writing style: CREATIVE\n\
                 Be imaginative and expressive: vivid phrasing, fresh angles and concrete imagery, \
                 while staying accurate and on task."
                .to_string(),
            WritingStyle::Formal => "## Writing style: FORMAL\n\
                 Use polished, professional prose: complete sentences, neutral register, no slang, \
                 contractions or exclamation marks."
                .to_string(),
            WritingStyle::Technical => "## Writing style: TECHNICAL\n\
                 Be precise and engineering-minded: exact names, versions, units and commands; \
                 concrete detail over generalities."
                .to_string(),
            WritingStyle::Academic => "## Writing style: ACADEMIC\n\
                 Write in a scholarly, measured register: define terms, qualify claims, cite \
                 sources where available and avoid overstatement."
                .to_string(),
            WritingStyle::Playful => "## Writing style: PLAYFUL\n\
                 Keep it light and witty: a friendly tone, the odd playful turn of phrase, still \
                 clear and accurate."
                .to_string(),
            WritingStyle::Persuasive => "## Writing style: PERSUASIVE\n\
                 Make a clear case: lead with the claim, back it with the strongest reasons and \
                 evidence, answer the obvious objection and close with a firm recommendation."
                .to_string(),
            WritingStyle::Custom => {
                let text = custom.trim();
                if text.is_empty() {
                    String::new()
                } else {
                    format!("## Writing style: CUSTOM\nWrite in this style: {text}")
                }
            }
        }
    }

    /// Prepend the style directive to a prompt; balanced leaves it untouched.
    pub fn apply_directive(&self, custom: &str, prompt: &str) -> String {
        let directive = self.directive(custom);
        if directive.is_empty() { prompt.to_string() } else { format!("{directive}\n\n{prompt}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_parse_and_normalize() {
        assert_eq!(
            WRITING_STYLES,
            ["concise", "balanced", "creative", "formal", "technical", "academic", "playful", "persuasive", "custom"]
        );
        for word in WRITING_STYLES {
            let style = WritingStyle::parse(word).unwrap();
            assert_eq!(style.as_str(), word);
            assert_eq!(normalize_writing_style(word), style);
            assert!(!style.label().is_empty());
            assert!(!style.hint().is_empty());
        }
        assert_eq!(WritingStyle::parse(" CONCISE "), Some(WritingStyle::Concise));
        assert_eq!(WritingStyle::parse("bogus"), None);
        assert_eq!(normalize_writing_style("bogus"), WritingStyle::Balanced);
        assert_eq!(WritingStyle::default(), WritingStyle::Balanced);
        assert_eq!(WritingStyle::all().len(), 9);
    }

    #[test]
    fn style_directives_and_custom() {
        assert_eq!(WritingStyle::Balanced.apply_directive("", "hi"), "hi");
        assert!(WritingStyle::Concise.apply_directive("", "hi").starts_with("## Writing style: CONCISE"));
        assert!(WritingStyle::Persuasive.apply_directive("", "hi").contains("\n\nhi"));
        assert_eq!(WritingStyle::Custom.apply_directive("  ", "hi"), "hi");
        let custom = WritingStyle::Custom.apply_directive("terse, no emoji", "hi");
        assert!(custom.starts_with("## Writing style: CUSTOM"));
        assert!(custom.contains("Write in this style: terse, no emoji"));
        assert!(custom.ends_with("\n\nhi"));
    }
}
