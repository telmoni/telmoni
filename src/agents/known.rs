/// A coding agent this CLI knows: one entry in `KNOWN` is all another needs.
pub(super) struct Known {
    /// The id the protocol's registry gives it.
    pub(super) id: &'static str,
    /// Its name there.
    pub(super) name: &'static str,
    /// The program that is this agent when it is on `PATH`.
    pub(super) command: &'static str,
    /// The arguments that start that program speaking the protocol.
    pub(super) args: &'static [&'static str],
    /// The command a person signs in to it with, in its own program, where
    /// it was tried. ⚠ Shown, never run: a sign-in is the person's.
    sign_in: Option<&'static str>,
}

/// The coding agents this CLI knows by name.
pub(super) const KNOWN: &[Known] = &[
    Known {
        id: "antigravity-acp",
        name: "Google Antigravity",
        command: "agy",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "claude-acp",
        name: "Claude Agent",
        command: "claude-agent-acp",
        args: &[],
        sign_in: Some("claude auth login"),
    },
    Known {
        id: "cline",
        name: "Cline",
        command: "cline",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "codex-acp",
        name: "Codex",
        command: "codex-acp",
        args: &[],
        sign_in: Some("codex login"),
    },
    Known {
        id: "cursor",
        name: "Cursor",
        command: "cursor-agent",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "factory-droid",
        name: "Factory Droid",
        command: "droid",
        args: &["exec", "--output-format", "acp"],
        sign_in: None,
    },
    Known {
        id: "gemini",
        name: "Gemini CLI",
        command: "gemini",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "github-copilot-cli",
        name: "GitHub Copilot",
        command: "copilot",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "goose",
        name: "goose",
        command: "goose",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "grok-build",
        name: "Grok Build",
        command: "grok",
        args: &["agent", "stdio"],
        sign_in: None,
    },
    Known {
        id: "kimi-code",
        name: "Kimi Code",
        command: "kimi",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "kiro",
        name: "Kiro CLI",
        command: "kiro-cli",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "mistral-vibe",
        name: "Mistral Vibe",
        command: "vibe-acp",
        args: &[],
        sign_in: None,
    },
    Known {
        id: "opencode",
        name: "OpenCode",
        command: "opencode",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "qwen-code",
        name: "Qwen Code",
        command: "qwen",
        args: &["--acp"],
        sign_in: None,
    },
];

/// The command a person signs in to the agent `id` with, where this CLI
/// knows it.
pub fn sign_in_with(id: &str) -> Option<&'static str> {
    KNOWN.iter().find(|known| known.id == id)?.sign_in
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sign-in is named for the agents it was tried with, and no other.
    #[test]
    fn sign_in_is_named_only_where_known() {
        assert_eq!(sign_in_with("claude-acp"), Some("claude auth login"));
        assert_eq!(sign_in_with("codex-acp"), Some("codex login"));
        assert_eq!(sign_in_with("gemini"), None);
        assert_eq!(sign_in_with("mine"), None);
    }
}
