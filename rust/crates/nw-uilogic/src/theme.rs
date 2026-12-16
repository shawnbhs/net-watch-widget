//! Colour tokens and colour picks. Values from F5-ui.md §1.1 (`src/index.css`
//! `@theme`), `components/Bar.jsx` and `components/ProviderIcons.jsx`.
//!
//! Colours are `0xRRGGBBAA` (`u32`); CSS alpha fractions are rounded to /255.

/// `0xRRGGBBAA` from CSS `rgba(r,g,b,a)`.
pub const fn rgba(r: u8, g: u8, b: u8, a: f64) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | ((a * 255.0 + 0.5) as u32)
}

/// Opaque `#rrggbb`.
pub const fn hex(rgb: u32) -> u32 {
    (rgb << 8) | 0xff
}

pub const INK: u32 = rgba(255, 255, 255, 0.92);
pub const INK_2: u32 = rgba(255, 255, 255, 0.82);
pub const MUTED: u32 = rgba(255, 255, 255, 0.52);
pub const FAINT: u32 = rgba(255, 255, 255, 0.34);
pub const EDGE: u32 = rgba(255, 255, 255, 0.26);
pub const EDGE_SOFT: u32 = rgba(255, 255, 255, 0.16);
pub const SHEEN: u32 = rgba(255, 255, 255, 0.35);
pub const ACCENT: u32 = hex(0x8fc0ff);
pub const ACCENT_2: u32 = hex(0xd6e9ff);
pub const ACCENT_AI: u32 = hex(0xc3a6ff);
pub const BADGE: u32 = rgba(120, 170, 255, 0.35);
pub const GOOD: u32 = hex(0x5fd6a4);
pub const WARN: u32 = hex(0xffc46b);
pub const BAD: u32 = hex(0xff7b7b);
pub const ALERT_GLASS: u32 = rgba(74, 56, 26, 0.78);
pub const ALERT_WASH: u32 = rgba(255, 196, 107, 0.16);
pub const SOLO_CARD: u32 = rgba(23, 29, 39, 0.97);
pub const SOLO_ALERT: u32 = rgba(74, 56, 26, 0.97);
pub const CARD_REST: u32 = rgba(23, 29, 39, 0.75);
pub const CARD_FLAT: u32 = rgba(255, 255, 255, 0.07);
pub const TEXT_SHADOW: u32 = rgba(0, 0, 0, 0.45);
pub const PRIMARY_FROM: u32 = hex(0x3d95ff);
pub const PRIMARY_TO: u32 = hex(0x1f77f0);
pub const CHECKBOX_ON: u32 = hex(0x2a86f5);
pub const RING_TRACK: u32 = rgba(255, 255, 255, 0.14);
pub const BAR_TRACK: u32 = rgba(255, 255, 255, 0.12);
/// Countdown tiers in the AI detail (`TIER_COLOR`, AiAccounts.jsx:1075).
pub const TIER_AMBER: u32 = hex(0xf59e0b);
pub const TIER_RED: u32 = hex(0xef4444);

/// A text tone class (`text-ink`, `text-warn`, …).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Ink,
    Ink2,
    Muted,
    Faint,
    Good,
    Warn,
    Bad,
}

impl Tone {
    pub const fn color(self) -> u32 {
        match self {
            Tone::Ink => INK,
            Tone::Ink2 => INK_2,
            Tone::Muted => MUTED,
            Tone::Faint => FAINT,
            Tone::Good => GOOD,
            Tone::Warn => WARN,
            Tone::Bad => BAD,
        }
    }
}

/// Amber from this percent (`pctTone`, Bar.jsx).
pub const PCT_AMBER: f64 = 70.0;
/// Red from this percent.
pub const PCT_RED: f64 = 90.0;

/// `pctTone(pct)` (Bar.jsx): faint when unknown, red ≥90, amber ≥70, else ink.
pub fn pct_tone(pct: Option<f64>) -> Tone {
    match pct {
        None => Tone::Faint,
        Some(p) if p >= PCT_RED => Tone::Bad,
        Some(p) if p >= PCT_AMBER => Tone::Warn,
        Some(_) => Tone::Ink,
    }
}

/// A fill: flat colour or left-to-right two-stop gradient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Solid(u32),
    Gradient(u32, u32),
}

/// `pctFill(pct)` (Bar.jsx:68-73).
pub fn pct_fill(pct: Option<f64>) -> Fill {
    match pct {
        None => Fill::Solid(rgba(255, 255, 255, 0.2)),
        Some(p) if p >= PCT_RED => Fill::Gradient(BAD, hex(0xffb0b0)),
        Some(p) if p >= PCT_AMBER => Fill::Gradient(WARN, hex(0xffe0ad)),
        Some(_) => Fill::Gradient(ACCENT, ACCENT_2),
    }
}

/// `TIER_COLOR[tier]`; neutral keeps the surrounding text colour.
pub fn tier_color(t: crate::countdown::Tier) -> Option<u32> {
    match t {
        crate::countdown::Tier::Amber => Some(TIER_AMBER),
        crate::countdown::Tier::Red => Some(TIER_RED),
        crate::countdown::Tier::Neutral => None,
    }
}

/// `(label, accent)` from ProviderIcons.jsx `providers`.
const PROVIDERS: [(&str, &str, u32); 12] = [
    ("claude", "Claude Code", 0xD97757),
    ("codex", "OpenAI Codex", 0x3B82F6),
    ("cursor", "Cursor", 0x8E8EA0),
    ("copilot", "GitHub Copilot", 0x58A6FF),
    ("windsurf", "Windsurf", 0x19C6B0),
    ("devin", "Devin", 0x6366F1),
    ("replit", "Replit", 0xF26207),
    ("kimi", "Kimi Code", 0xEC4899),
    ("glm", "GLM Coding Plan", 0x0EA5E9),
    ("cline", "Cline", 0x84CC16),
    ("antigravity", "Google Antigravity", 0xFBBC05),
    ("railway", "Railway", 0xB24BF3),
];
pub const UNKNOWN_PROVIDER: &str = "Unknown provider";
pub const UNKNOWN_ACCENT: u32 = hex(0x94A3B8);

fn provider_entry(id: Option<&str>) -> Option<&'static (&'static str, &'static str, u32)> {
    PROVIDERS.iter().find(|p| Some(p.0) == id)
}

/// `providerLabel(id)`.
pub fn provider_label(id: Option<&str>) -> &'static str {
    provider_entry(id).map_or(UNKNOWN_PROVIDER, |p| p.1)
}

/// `providerAccent(id)`, opaque.
pub fn provider_accent(id: Option<&str>) -> u32 {
    provider_entry(id).map_or(UNKNOWN_ACCENT, |p| hex(p.2))
}

/// Compact/tab weekly meter tone: brand colour with `aa` alpha (App.jsx:2117).
pub fn brand_meter(id: Option<&str>) -> u32 {
    (provider_accent(id) & 0xffff_ff00) | 0xaa
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_thresholds() {
        assert_eq!(INK, 0xffffffeb);
        assert_eq!(FAINT, 0xffffff57);
        assert_eq!(GOOD, 0x5fd6a4ff);
        assert_eq!(SOLO_CARD, 0x171d27f7);
        assert_eq!(pct_tone(None), Tone::Faint);
        assert_eq!(pct_tone(Some(69.9)), Tone::Ink);
        assert_eq!(pct_tone(Some(70.0)), Tone::Warn);
        assert_eq!(pct_tone(Some(89.9)), Tone::Warn);
        assert_eq!(pct_tone(Some(90.0)), Tone::Bad);
        assert_eq!(pct_fill(Some(95.0)), Fill::Gradient(BAD, 0xffb0b0ff));
        assert_eq!(provider_label(Some("codex")), "OpenAI Codex");
        assert_eq!(provider_label(None), UNKNOWN_PROVIDER);
        assert_eq!(provider_accent(Some("claude")), 0xd97757ff);
        assert_eq!(brand_meter(Some("claude")), 0xd97757aa);
        assert_eq!(tier_color(crate::countdown::Tier::Red), Some(TIER_RED));
    }
}
