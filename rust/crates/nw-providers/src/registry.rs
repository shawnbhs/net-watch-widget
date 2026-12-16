//! Provider registry (aiproviders.py:135-217).

/// One registry row. `planned_reason` is the source comment that explains why
/// a planned vendor is not polled (aiproviders.py:157-201), kept beside the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// `"live"` or `"planned"`.
    pub status: &'static str,
    pub auth: &'static str,
    pub hint: &'static str,
    pub planned_reason: Option<&'static str>,
}

/// aiproviders.py:135
pub const NOT_SUPPORTED: &str = "not supported yet";
/// aiproviders.py:1972 / 1992
pub const UNKNOWN_PROVIDER: &str = "unknown provider";

const fn live(
    id: &'static str,
    name: &'static str,
    auth: &'static str,
    hint: &'static str,
) -> Provider {
    Provider {
        id,
        name,
        status: "live",
        auth,
        hint,
        planned_reason: None,
    }
}

const fn planned(
    id: &'static str,
    name: &'static str,
    hint: &'static str,
    why: &'static str,
) -> Provider {
    Provider {
        id,
        name,
        status: "planned",
        auth: "unknown",
        hint,
        planned_reason: Some(why),
    }
}

/// aiproviders.py:138-202, same order.
pub const PROVIDERS: [Provider; 12] = [
    live(
        "claude",
        "Claude Code",
        "oauth-cli",
        "Run 'claude' and complete the browser login, then import.",
    ),
    live(
        "codex",
        "OpenAI Codex / ChatGPT",
        "oauth-cli",
        "Run 'codex login' and complete the browser login, then import.",
    ),
    live(
        "cursor",
        "Cursor",
        "oauth-app",
        "Log in inside the Cursor app, then import its session token.",
    ),
    live(
        "copilot",
        "GitHub Copilot",
        "oauth-token",
        "Log in with 'gh auth login', then import the OAuth token.",
    ),
    live(
        "windsurf",
        "Windsurf",
        "api-key",
        "Copy the API key from Windsurf settings, then import it.",
    ),
    live(
        "devin",
        "Devin",
        "api-key",
        "Create an API key in Devin settings, then import it.",
    ),
    planned(
        "replit",
        "Replit",
        "Usage API is Enterprise/admin-only; nothing to poll on a personal plan.",
        "The usage API is an Enterprise-plan, org-admin surface, so an ordinary personal plan has no endpoint \
         to call at all; and Replit is browser-first, so there is no local credential file to import either.",
    ),
    live(
        "kimi",
        "Kimi Code",
        "oauth-cli",
        "Log in with the Kimi CLI, then import its credential.",
    ),
    planned(
        "glm",
        "GLM Coding Plan",
        "Console endpoint known, response fields unverified; not polled.",
        "A candidate endpoint exists but the response FIELD NAMES were never read from a primary source; an \
         adapter written against guessed field names renders confident wrong percentages.",
    ),
    live(
        "cline",
        "Cline",
        "api-key",
        "Sign in inside the Cline extension, then import its token.",
    ),
    planned(
        "antigravity",
        "Google Antigravity",
        "Response shape unknown and no Windows credential path known.",
        "The response shape behind the endpoints that were found is unknown, and no source describes where the \
         credential lives on Windows.",
    ),
    planned(
        "railway",
        "Railway",
        "Consumption billing, no quota window; usage query unverified.",
        "The specific usage query was never read, and Railway bills infrastructure by consumption: there is no \
         quota window and no reset clock to draw.",
    ),
];

/// aiproviders.py:207 `provider(pid)`.
pub fn provider(pid: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == pid)
}

/// aiproviders.py:211 `provider_ids()`.
pub fn provider_ids() -> Vec<&'static str> {
    PROVIDERS.iter().map(|p| p.id).collect()
}

/// aiproviders.py:215 `is_live(pid)`.
pub fn is_live(pid: &str) -> bool {
    provider(pid).is_some_and(|p| p.status == "live")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    // ai_provider_adapters t01/t02, ai_accounts t10/t10b
    #[test]
    fn registry_twelve_slugs_live_and_planned() {
        let ids = provider_ids();
        assert_eq!(ids.len(), 12);
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 12);
        let live: BTreeSet<_> = PROVIDERS
            .iter()
            .filter(|p| p.status == "live")
            .map(|p| p.id)
            .collect();
        let planned: BTreeSet<_> = PROVIDERS
            .iter()
            .filter(|p| p.status != "live")
            .map(|p| p.id)
            .collect();
        assert_eq!(
            live,
            [
                "claude", "codex", "cursor", "copilot", "windsurf", "devin", "kimi", "cline"
            ]
            .into()
        );
        assert_eq!(planned, ["glm", "replit", "antigravity", "railway"].into());
        assert!(live.iter().all(|p| is_live(p)));
        assert!(!planned.iter().any(|p| is_live(p)));
        assert!(
            PROVIDERS
                .iter()
                .all(|p| (p.status == "planned") == p.planned_reason.is_some())
        );
        assert!(
            PROVIDERS
                .iter()
                .filter(|p| p.status == "planned")
                .all(|p| p.auth == "unknown")
        );
    }

    #[test]
    fn lookup() {
        assert!(provider_ids().iter().all(|i| provider(i).is_some()));
        assert!(provider("definitely-not-a-provider").is_none());
        assert_eq!(provider("copilot").map(|p| p.auth), Some("oauth-token"));
        assert_eq!(PROVIDERS[6].id, "replit");
        assert!(!is_live("nope"));
    }
}
