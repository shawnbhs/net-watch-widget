//! Glyph tables: section icons (Icons.jsx:6-23), footer icons (Footer.jsx:6-20)
//! and the 13 provider marks (ProviderIcons.jsx:18-116). Every path is the
//! React `d` string verbatim, wrapped in a 24x24 SVG document and rendered by
//! GPUI's `svg().data(..)` (usvg), which paints it as an alpha mask tinted with
//! the element's text colour — the same as `stroke="currentColor"`.

use gpui::Rgba;
use std::sync::OnceLock;

use crate::theme::hex;

/// A stroked 24x24 glyph document (stroke 2, round caps/joins), as in
/// Icons.jsx:30-36 and Footer.jsx:44-49.
pub fn stroke_svg(d: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{d}" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##
    )
}

/// A filled 24x24 glyph document (ProviderIcons.jsx:200-201).
pub fn fill_svg(d: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{d}" fill="#fff"/></svg>"##
    )
}

macro_rules! glyph_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $key:literal : $d:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($var),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$var),+];
            /// React key.
            pub fn key(self) -> &'static str { match self { $($name::$var => $key),+ } }
            /// Path data, verbatim from the JSX.
            pub fn d(self) -> &'static str { match self { $($name::$var => $d),+ } }
            /// Look up by React key.
            pub fn from_key(k: &str) -> Option<Self> { match k { $($key => Some($name::$var),)+ _ => None } }
            /// Cached SVG bytes.
            pub fn svg(self) -> &'static [u8] {
                static CACHE: OnceLock<Vec<String>> = OnceLock::new();
                let all = CACHE.get_or_init(|| Self::ALL.iter().map(|g| stroke_svg(g.d())).collect());
                let ix = Self::ALL.iter().position(|g| *g == self).unwrap_or(0);
                all.get(ix).map(|s| s.as_bytes()).unwrap_or_default()
            }
        }
    };
}

glyph_enum!(
    /// Section icons, Icons.jsx:6-23. Unknown names fall back to `Globe` (:38).
    SectionGlyph {
        Globe => "globe": "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18M3 12h18M12 3c2.5 2.6 2.5 15.4 0 18M12 3c-2.5 2.6-2.5 15.4 0 18",
        Signal => "signal": "M8.5 8.5a5 5 0 0 0 0 7M15.5 8.5a5 5 0 0 1 0 7M5.5 5.5a9 9 0 0 0 0 13M18.5 5.5a9 9 0 0 1 0 13M12 11a1 1 0 1 0 .01 0",
        Route => "route": "M6 20V9a3 3 0 0 1 3-3h6a3 3 0 0 0 3-3M6 20h.01M18 3h.01M6 20a2 2 0 1 1 0-.01M18 3a2 2 0 1 1 0-.01",
        Chip => "chip": "M8 8h8v8H8zM4 10V8a4 4 0 0 1 4-4h2M20 10V8a4 4 0 0 0-4-4h-2M4 14v2a4 4 0 0 0 4 4h2M20 14v2a4 4 0 0 1-4 4h-2",
        Clock => "clock": "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18M12 7v5l3.5 2",
        Spark => "spark": "M12 3v18M3 12h18M6.5 6.5l11 11M17.5 6.5l-11 11",
        Shield => "shield": "M12 3l7 3v5.5c0 4.2-2.9 7.8-7 9.5-4.1-1.7-7-5.3-7-9.5V6z",
        Resize => "resize": "M20 4L4 20M14 4h6v6M10 20H4v-6",
        Paw => "paw": "M8.6 7a1.5 2 0 1 0 0 .01M15.4 7a1.5 2 0 1 0 0 .01M4.8 11.6a1.4 1.7 0 1 0 0 .01M19.2 11.6a1.4 1.7 0 1 0 0 .01M12 12.2c-2.6 0-4.8 2.3-4.8 4.7 0 1.6 1.2 2.6 2.7 2.6.9 0 1.4-.3 2.1-.3s1.2.3 2.1.3c1.5 0 2.7-1 2.7-2.6 0-2.4-2.2-4.7-4.8-4.7Z",
    }
);

impl SectionGlyph {
    /// `paths[name] ?? paths.globe` (Icons.jsx:38).
    pub fn or_globe(name: &str) -> Self {
        Self::from_key(name).unwrap_or(SectionGlyph::Globe)
    }
}

glyph_enum!(
    /// Footer / IconButton glyphs, Footer.jsx:6-20.
    FooterGlyph {
        Mini => "mini": "M4 5h16M12 20V10M8 14l4-4 4 4",
        Compact => "compact": "M4 7h16M4 12h16M4 17h10",
        Full => "full": "M4 6h16v5H4zM4 13h16v5H4z",
        Lock => "lock": "M7 11V8a5 5 0 0 1 10 0v3M5 11h14v9H5z",
        Unlock => "unlock": "M7 11V8a5 5 0 0 1 9.5-2M5 11h14v9H5z",
        Power => "power": "M12 3v9M7.5 6.5a7 7 0 1 0 9 0",
        Refresh => "refresh": "M20 12a8 8 0 1 1-2.3-5.6M20 4v4h-4",
        Close => "close": "M6 6l12 12M18 6L6 18",
        Resize => "resize": "M20 4L4 20M14 4h6v6M10 20H4v-6",
        Update => "update": "M12 13v8M8 17l4 4 4-4M4.393 15.269A7 7 0 1 1 15.71 8h1.79a4.5 4.5 0 0 1 2.436 8.284",
    }
);

/// How a provider mark is drawn (ProviderIcons.jsx:15-17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Stroke(&'static str),
    Fill(&'static str),
    Letter(&'static str),
}

/// The 12 providers + the `unknown` fallback (ProviderIcons.jsx:18-116).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Claude,
    Codex,
    Cursor,
    Copilot,
    Windsurf,
    Devin,
    Replit,
    Kimi,
    Glm,
    Cline,
    Antigravity,
    Railway,
    Unknown,
}

impl Provider {
    pub const ALL: [Provider; 13] = [
        Provider::Claude,
        Provider::Codex,
        Provider::Cursor,
        Provider::Copilot,
        Provider::Windsurf,
        Provider::Devin,
        Provider::Replit,
        Provider::Kimi,
        Provider::Glm,
        Provider::Cline,
        Provider::Antigravity,
        Provider::Railway,
        Provider::Unknown,
    ];

    /// `entry(id)` (ProviderIcons.jsx:118-120): unknown ids get the fallback.
    pub fn from_id(id: &str) -> Provider {
        match id {
            "claude" => Provider::Claude,
            "codex" => Provider::Codex,
            "cursor" => Provider::Cursor,
            "copilot" => Provider::Copilot,
            "windsurf" => Provider::Windsurf,
            "devin" => Provider::Devin,
            "replit" => Provider::Replit,
            "kimi" => Provider::Kimi,
            "glm" => Provider::Glm,
            "cline" => Provider::Cline,
            "antigravity" => Provider::Antigravity,
            "railway" => Provider::Railway,
            _ => Provider::Unknown,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Cursor => "cursor",
            Provider::Copilot => "copilot",
            Provider::Windsurf => "windsurf",
            Provider::Devin => "devin",
            Provider::Replit => "replit",
            Provider::Kimi => "kimi",
            Provider::Glm => "glm",
            Provider::Cline => "cline",
            Provider::Antigravity => "antigravity",
            Provider::Railway => "railway",
            Provider::Unknown => "unknown",
        }
    }

    /// `providerLabel` (ProviderIcons.jsx:134-136).
    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "OpenAI Codex",
            Provider::Cursor => "Cursor",
            Provider::Copilot => "GitHub Copilot",
            Provider::Windsurf => "Windsurf",
            Provider::Devin => "Devin",
            Provider::Replit => "Replit",
            Provider::Kimi => "Kimi Code",
            Provider::Glm => "GLM Coding Plan",
            Provider::Cline => "Cline",
            Provider::Antigravity => "Google Antigravity",
            Provider::Railway => "Railway",
            Provider::Unknown => "Unknown provider",
        }
    }

    /// `providerAccent` (ProviderIcons.jsx:129-131).
    pub fn accent(self) -> Rgba {
        hex(match self {
            Provider::Claude => 0xD97757,
            Provider::Codex => 0x3B82F6,
            Provider::Cursor => 0x8E8EA0,
            Provider::Copilot => 0x58A6FF,
            Provider::Windsurf => 0x19C6B0,
            Provider::Devin => 0x6366F1,
            Provider::Replit => 0xF26207,
            Provider::Kimi => 0xEC4899,
            Provider::Glm => 0x0EA5E9,
            Provider::Cline => 0x84CC16,
            Provider::Antigravity => 0xFBBC05,
            Provider::Railway => 0xB24BF3,
            Provider::Unknown => 0x94A3B8,
        })
    }

    pub fn kind(self) -> MarkKind {
        use MarkKind::*;
        match self {
            Provider::Claude => Stroke(
                "M12 3.2v5.2M12 15.6v5.2M3.2 12h5.2M15.6 12h5.2M5.8 5.8l3.7 3.7M14.5 14.5l3.7 3.7M18.2 5.8l-3.7 3.7M9.5 14.5l-3.7 3.7",
            ),
            Provider::Codex => Stroke("M6.5 8l4 4-4 4M13 16.5h4.5"),
            Provider::Cursor => Fill("M7 3.6l11.2 8.4-5 .7 2.7 5.2-2.6 1.3-2.7-5.2-3.6 3.1z"),
            Provider::Copilot => Stroke(
                "M8.5 16.5a3 3 0 1 0 0-6 3 3 0 0 0 0 6M15.5 16.5a3 3 0 1 0 0-6 3 3 0 0 0 0 6M11.2 13.5h1.6M4.5 10.2C6 6.8 18 6.8 19.5 10.2",
            ),
            Provider::Windsurf => Stroke(
                "M12 3.5v13M12 6c3.1 1.6 4.9 4.3 5.5 7.8H12M4 19.6c1.6-1.2 3.2-1.2 4.8 0s3.2 1.2 4.8 0 3.2-1.2 4.8 0",
            ),
            Provider::Devin => Letter("D"),
            Provider::Replit => Stroke("M5.5 4.5h6v5h-6zM12.5 9.5h6v5h-6zM5.5 14.5h6v5h-6z"),
            Provider::Kimi => Fill("M15.4 3.4a9 9 0 1 0 5 12.5 7.3 7.3 0 0 1-5-12.5Z"),
            Provider::Glm => Letter("GL"),
            Provider::Cline => Letter("CL"),
            Provider::Antigravity => {
                Stroke("M4 18.8a9 9 0 0 1 16 0M12 15.5V4.4M12 4.4L8.8 7.9M12 4.4l3.2 3.5")
            }
            Provider::Railway => Stroke("M8.5 3.8v16.4M15.5 3.8v16.4M4.2 8.6h15.6M4.2 15.4h15.6"),
            Provider::Unknown => {
                Stroke("M12 3.4l7.4 4.3v8.6L12 20.6 4.6 16.3V7.7zM12 11.1a.9.9 0 1 0 .01 0")
            }
        }
    }

    /// Cached SVG bytes for stroke/fill marks; `None` for letter tiles (drawn
    /// as GPUI elements so the lettermark uses the widget's own font).
    pub fn svg(self) -> Option<&'static [u8]> {
        static CACHE: OnceLock<Vec<Option<String>>> = OnceLock::new();
        let all = CACHE.get_or_init(|| {
            Provider::ALL
                .iter()
                .map(|p| match p.kind() {
                    MarkKind::Stroke(d) => Some(stroke_svg(d)),
                    MarkKind::Fill(d) => Some(fill_svg(d)),
                    MarkKind::Letter(_) => None,
                })
                .collect()
        });
        let ix = Provider::ALL.iter().position(|p| *p == self)?;
        all.get(ix)?.as_ref().map(|s| s.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thirteen_providers_with_fallback() {
        assert_eq!(Provider::ALL.len(), 13);
        assert_eq!(Provider::from_id("nope"), Provider::Unknown);
        assert_eq!(Provider::from_id("unknown"), Provider::Unknown);
        for p in Provider::ALL {
            if p != Provider::Unknown {
                assert_eq!(Provider::from_id(p.id()), p);
            }
        }
        assert_eq!(Provider::Unknown.accent(), hex(0x94A3B8));
        assert_eq!(Provider::Claude.label(), "Claude Code");
        assert_eq!(Provider::Codex.accent(), hex(0x3B82F6));
    }

    #[test]
    fn letter_marks_have_no_svg() {
        for p in [Provider::Devin, Provider::Glm, Provider::Cline] {
            assert!(matches!(p.kind(), MarkKind::Letter(_)));
            assert!(p.svg().is_none());
        }
        assert!(String::from_utf8_lossy(Provider::Cursor.svg().unwrap()).contains("fill=\"#fff\""));
        assert!(
            String::from_utf8_lossy(Provider::Claude.svg().unwrap()).contains("stroke-width=\"2\"")
        );
    }

    #[test]
    fn section_and_footer_tables() {
        assert_eq!(SectionGlyph::ALL.len(), 9);
        assert_eq!(FooterGlyph::ALL.len(), 10);
        assert_eq!(SectionGlyph::or_globe("bogus"), SectionGlyph::Globe);
        assert_eq!(SectionGlyph::or_globe("paw"), SectionGlyph::Paw);
        assert_eq!(FooterGlyph::from_key("refresh"), Some(FooterGlyph::Refresh));
        let s = String::from_utf8_lossy(SectionGlyph::Shield.svg()).into_owned();
        assert!(s.contains(SectionGlyph::Shield.d()) && s.contains("viewBox=\"0 0 24 24\""));
        // each cached doc is distinct
        assert_ne!(FooterGlyph::Lock.svg(), FooterGlyph::Unlock.svg());
    }
}
