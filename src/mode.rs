//! Agent modes: chat (talk only), plan (read-only), build (full agent) and
//! auto (resolve each turn to chat/plan/build). Mirrors the desktop mode picker
//! and the Lobotomy Labs `agent.mode` semantics: a mode decides what a turn may do and
//! carries the matching directive into the prompt.

/// The four agent modes, in picker order.
pub const AGENT_MODES: [&str; 4] = ["chat", "plan", "build", "auto"];

/// One agent mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentMode {
    /// Pure conversation; no tools.
    Chat,
    /// Read-only research and planning.
    Plan,
    /// The full agent (default).
    #[default]
    Build,
    /// Autonomous workflow; each turn resolves to chat, plan or build.
    Auto,
}

/// Normalize a mode word to a known mode, defaulting to build like the CLI.
pub fn normalize_agent_mode(value: &str) -> AgentMode {
    AgentMode::parse(value).unwrap_or_default()
}

impl AgentMode {
    /// Every mode, in picker order.
    pub fn all() -> &'static [AgentMode] {
        &[AgentMode::Chat, AgentMode::Plan, AgentMode::Build, AgentMode::Auto]
    }

    /// Parse one exact mode word (case-insensitive, trimmed); unknown is `None`.
    pub fn parse(value: &str) -> Option<AgentMode> {
        match value.trim().to_ascii_lowercase().as_str() {
            "chat" => Some(AgentMode::Chat),
            "plan" => Some(AgentMode::Plan),
            "build" => Some(AgentMode::Build),
            "auto" => Some(AgentMode::Auto),
            _ => None,
        }
    }

    /// Lowercase mode name used on the wire, in config and in `/mode`.
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentMode::Chat => "chat",
            AgentMode::Plan => "plan",
            AgentMode::Build => "build",
            AgentMode::Auto => "auto",
        }
    }

    /// Display label for the picker.
    pub fn label(&self) -> &'static str {
        match self {
            AgentMode::Chat => "Chat",
            AgentMode::Plan => "Plan",
            AgentMode::Build => "Build",
            AgentMode::Auto => "Auto",
        }
    }

    /// One-line description of what the mode allows.
    pub fn description(&self) -> &'static str {
        match self {
            AgentMode::Chat => "Talk only; no tools run",
            AgentMode::Plan => "Read-only research and planning",
            AgentMode::Build => "Full agent with tools, terminal, edits, builds",
            AgentMode::Auto => "Autonomous plan -> build -> verify loop until done",
        }
    }

    /// Whether the mode allows every tool.
    pub fn allows_all_tools(&self) -> bool {
        matches!(self, AgentMode::Build | AgentMode::Auto)
    }

    /// Whether the mode allows read-only tools.
    pub fn allows_read_only(&self) -> bool {
        matches!(self, AgentMode::Plan | AgentMode::Build | AgentMode::Auto)
    }

    /// The prompt directive for a concrete mode; empty for build (the default
    /// the Lobotomy Labs CLI already runs with).
    pub fn directive(&self) -> &'static str {
        match self {
            AgentMode::Build => "",
            AgentMode::Chat => {
                "## Agent mode: CHAT\n\
                 This conversation is in CHAT mode — pure conversation. Do not call tools, run \
                 commands, edit files or build anything. Answer in prose; if the user asks for \
                 hands-on work, say CHAT mode is active and they can switch with /mode plan or \
                 /mode build."
            }
            AgentMode::Plan => {
                "## Agent mode: PLAN\n\
                 This conversation is in PLAN mode — research and plan only. Read-only inspection \
                 is allowed; do not run shell commands, edit or write files, build, commit or \
                 delegate. Produce a concrete ordered plan the user can carry out in BUILD."
            }
            AgentMode::Auto => {
                "## Agent mode: AUTO\n\
                 This conversation is in AUTO mode — plan, build, verify, iterate until the goal \
                 is done, then report progress at each checkpoint."
            }
        }
    }

    /// Resolve the mode for one turn: a concrete mode is unchanged; `auto`
    /// classifies the message locally (build lead > plan lead > question = chat,
    /// otherwise fail closed to plan), like the desktop picker.
    pub fn resolve_turn(&self, text: &str) -> AgentMode {
        match self {
            AgentMode::Auto => classify_turn_mode(text),
            other => *other,
        }
    }

    /// Prepend the mode directive to a prompt; build leaves the prompt untouched.
    pub fn apply_directive(&self, prompt: &str) -> String {
        let directive = self.directive();
        if directive.is_empty() { prompt.to_string() } else { format!("{directive}\n\n{prompt}") }
    }
}

/// Local per-turn classifier for AUTO mode (no network): imperative lead wins
/// over a plan lead, a question resolves to chat, anything else fails closed
/// to plan.
pub fn classify_turn_mode(text: &str) -> AgentMode {
    const BUILD_LEADS: &[&str] = &[
        "do it",
        "do that",
        "do this",
        "go ahead",
        "go for it",
        "let's do",
        "let us do",
        "please do",
        "implement",
        "build",
        "fix",
        "add",
        "create",
        "write",
        "run",
        "commit",
        "proceed",
        "apply",
        "make",
        "change",
        "update",
        "delete",
        "rename",
        "install",
        "deploy",
        "push",
        "refactor",
        "test",
        "patch",
        "upgrade",
        "set up",
        "execute",
        "ship",
        "merge",
        "revert",
        "generate",
        "scaffold",
        "wire up",
    ];
    const PLAN_LEADS: &[&str] = &[
        "how should we",
        "what should we",
        "how do we",
        "what would be",
        "what's the best",
        "how would we",
        "should we",
        "how can we",
        "how might we",
        "plan",
        "approach",
        "options",
        "compare",
        "outline",
        "design",
        "proposal",
        "steps",
        "strategy",
        "recommend",
        "what are the options",
        "which option",
    ];
    const CHAT_LEADS: &[&str] = &[
        "what is",
        "what's",
        "what are",
        "who is",
        "where is",
        "when is",
        "why is",
        "is it",
        "are we",
        "can you",
        "could you",
        "do you",
        "does it",
        "did you",
        "has it",
        "tell me",
        "explain",
        "describe",
        "summarize",
        "how does",
        "how many",
        "how much",
        "what does",
        "who are",
        "where can",
    ];
    let raw = text.trim();
    if raw.is_empty() {
        return AgentMode::Plan;
    }
    let value = raw.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    if BUILD_LEADS.iter().any(|lead| value.starts_with(lead)) {
        return AgentMode::Build;
    }
    if PLAN_LEADS.iter().any(|lead| value.starts_with(lead)) {
        return AgentMode::Plan;
    }
    if value.contains('?') {
        return AgentMode::Chat;
    }
    if CHAT_LEADS.iter().any(|lead| value.starts_with(lead)) {
        return AgentMode::Chat;
    }
    AgentMode::Plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_parse_and_normalize() {
        assert_eq!(AGENT_MODES, ["chat", "plan", "build", "auto"]);
        for word in AGENT_MODES {
            let mode = AgentMode::parse(word).unwrap();
            assert_eq!(mode.as_str(), word);
            assert_eq!(normalize_agent_mode(word), mode);
        }
        assert_eq!(AgentMode::parse(" PLAN "), Some(AgentMode::Plan));
        assert_eq!(AgentMode::parse("bogus"), None);
        assert_eq!(normalize_agent_mode("bogus"), AgentMode::Build);
        assert_eq!(AgentMode::default(), AgentMode::Build);
        assert_eq!(AgentMode::all().len(), 4);
    }

    #[test]
    fn mode_permissions_and_directives() {
        assert!(!AgentMode::Chat.allows_all_tools());
        assert!(!AgentMode::Chat.allows_read_only());
        assert!(AgentMode::Plan.allows_read_only());
        assert!(!AgentMode::Plan.allows_all_tools());
        assert!(AgentMode::Build.allows_all_tools());
        assert!(AgentMode::Auto.allows_all_tools());
        assert_eq!(AgentMode::Build.apply_directive("hi"), "hi");
        assert!(AgentMode::Chat.apply_directive("hi").starts_with("## Agent mode: CHAT"));
        assert!(AgentMode::Plan.apply_directive("hi").contains("\n\nhi"));
    }

    #[test]
    fn auto_resolves_turn_locally() {
        assert_eq!(AgentMode::Auto.resolve_turn("fix the build"), AgentMode::Build);
        assert_eq!(AgentMode::Auto.resolve_turn("plan the migration"), AgentMode::Plan);
        assert_eq!(AgentMode::Auto.resolve_turn("what is this?"), AgentMode::Chat);
        assert_eq!(AgentMode::Auto.resolve_turn("explain this"), AgentMode::Chat);
        assert_eq!(AgentMode::Auto.resolve_turn("random prose"), AgentMode::Plan);
        assert_eq!(AgentMode::Auto.resolve_turn(""), AgentMode::Plan);
        assert_eq!(AgentMode::Plan.resolve_turn("fix it"), AgentMode::Plan);
    }
}
