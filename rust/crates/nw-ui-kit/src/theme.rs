//! Design tokens. Port of `app/src/index.css` `@theme` (index.css:10-62), the
//! hard-coded colours listed in F5 §1.1, typography (F5 §1.2), radii/spacing
//! (F5 §1.3) and the card background state machine (index.css:134-226).

use gpui::{
    App, Background, Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Global, Rgba,
};
use gpui::{linear_color_stop, linear_gradient};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

// ------------------------------------------------------------------ zoom

/// Widget zoom (App.jsx `style.zoom = scale`, F5 §10.1: "zoom, not reflow").
/// Every kit length goes through [`sx`], so one store re-scales the whole UI.
/// Stored as f32 bits; default 1.0. The app sets it before each frame.
static ZOOM_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// Current zoom (1.0 = 100 %).
pub fn zoom() -> f32 {
    f32::from_bits(ZOOM_BITS.load(Ordering::Relaxed))
}

/// Set the zoom; non-finite or <= 0 is ignored.
pub fn set_zoom(z: f32) {
    if z.is_finite() && z > 0.0 {
        ZOOM_BITS.store(z.to_bits(), Ordering::Relaxed);
    }
}

/// A design-px length at the current zoom: `px(v * zoom())`.
pub fn sx(v: f32) -> gpui::Pixels {
    gpui::px(v * zoom())
}

/// `rgba()` as a const: channels 0-255, alpha 0-1.
pub const fn c(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

/// `#rrggbb` as a const, opaque.
pub const fn hex(v: u32) -> Rgba {
    c((v >> 16) as u8, (v >> 8) as u8, v as u8, 1.0)
}

/// Pure white at an alpha — Tailwind `white/NN`.
pub const fn white(a: f32) -> Rgba {
    c(255, 255, 255, a)
}

/// Font sizes in px (F5 §1.2; Glass.jsx, Ring.jsx, App.jsx cites there).
pub mod size {
    /// body base, index.css:78
    pub const BASE: f32 = 12.0;
    /// Cell label, small country chip (Glass.jsx:146, Country.jsx:18)
    pub const CELL_LABEL: f32 = 8.5;
    /// CardHead label, Meter label (Glass.jsx:43, App.jsx:2170)
    pub const HEAD: f32 = 9.5;
    /// Pill, PrimaryButton, chip (Glass.jsx:108,125)
    pub const PILL: f32 = 10.0;
    /// Row label, Cell value, Meter value (Glass.jsx:85,149, App.jsx:2171)
    pub const ROW_LABEL: f32 = 10.5;
    /// Row value, Ring number (Glass.jsx:88, Ring.jsx:86)
    pub const ROW_VALUE: f32 = 11.0;
    /// tab ping / IP (App.jsx:1879)
    pub const TAB: f32 = 11.5;
    /// Figure (Glass.jsx:56)
    pub const FIGURE: f32 = 15.0;
}

/// Radii in px (F5 §1.3).
pub mod radius {
    /// `--radius-card` index.css:60 (DWM acrylic corner limit)
    pub const CARD: f32 = 8.0;
    /// `--radius-shell` index.css:61
    pub const SHELL: f32 = 10.0;
    /// pill / primary / band / picker Save, Glass.jsx:107,124
    pub const PILL: f32 = 7.0;
    /// country chip, tab grip, Country.jsx:17
    pub const CHIP: f32 = 5.0;
    /// Tailwind `rounded-md` (Figure/Row copy hover, Glass.jsx:57,80)
    pub const MD: f32 = 6.0;
}

/// Spacing in px (F5 §1.3).
pub mod space {
    /// `px-3` card horizontal padding, Glass.jsx:41,56,79,145
    pub const CARD_X: f32 = 12.0;
    /// gaps: Pair `gap-2`, CardHead/Row `gap-2`
    pub const GAP: f32 = 8.0;
    /// default Row label width `w-[72px]`, Glass.jsx:75
    pub const ROW_LABEL_W: f32 = 72.0;
    /// scrollbar thickness, index.css:348-349
    pub const SCROLLBAR: f32 = 7.0;
    /// fade feather, index.css:491-496
    pub const FADE: f32 = 14.0;
}

/// Which of the three card fills applies (index.css:134-226, F5 §1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Surface {
    /// frost on, resting: `rgba(23,29,39,0.75)`
    #[default]
    Rest,
    /// `[data-flat="true"]` ancestor (moving / switching): white 0.07
    Flat,
    /// `.nw-solo` ancestor (frost off, scale < 0.92): 0.97 fills
    Solo,
}

/// Every colour token the widget uses. `Copy` so components can grab it cheaply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub ink: Rgba,
    pub ink_2: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    pub edge: Rgba,
    pub edge_soft: Rgba,
    pub sheen: Rgba,
    pub accent: Rgba,
    pub accent_2: Rgba,
    pub accent_ai: Rgba,
    pub badge: Rgba,
    pub good: Rgba,
    pub warn: Rgba,
    pub bad: Rgba,
    pub alert_glass: Rgba,
    pub alert_wash: Rgba,
    pub solo_card: Rgba,
    pub solo_alert: Rgba,
    pub card_rest: Rgba,
    pub card_flat: Rgba,
    /// `.glass-text` shadow colour (index.css:88-90). GPUI has no text-shadow,
    /// so it is drawn as a hard 1px-down copy; `None` turns it off.
    pub text_shadow: Option<Rgba>,
    pub primary_top: Rgba,
    pub primary_bottom: Rgba,
    pub bar_track: Rgba,
    pub ring_track: Rgba,
    pub tooltip_bg: Rgba,
    /// Font family + fallbacks (index.css:77)
    pub font_family: &'static str,
    pub font_fallbacks: &'static [&'static str],
}

/// Primary UI font per OS. Windows is the original index.css:77 stack, unchanged.
#[cfg(windows)]
pub const FONT_FAMILY: &str = "Segoe UI Variable Display";
#[cfg(target_os = "macos")]
pub const FONT_FAMILY: &str = ".SystemUIFont";
#[cfg(not(any(windows, target_os = "macos")))]
pub const FONT_FAMILY: &str = "Inter";

/// Fallbacks after FONT_FAMILY: the OS text faces, its colour emoji face, then the
/// Persian stack (Vazirmatn, Noto Sans Arabic) on every OS. Persian glyphs are only
/// reached when the earlier faces lack them, so Latin rendering is unchanged.
#[cfg(windows)]
pub const FONT_FALLBACKS: &[&str] = &[
    "Segoe UI",
    "Segoe UI Emoji",
    "Segoe UI Symbol",
    "Tahoma",
    "Vazirmatn",
    "Noto Sans Arabic",
];
#[cfg(target_os = "macos")]
pub const FONT_FALLBACKS: &[&str] = &[
    "SF Pro Text",
    "Helvetica Neue",
    "Apple Color Emoji",
    "Vazirmatn",
    "Noto Sans Arabic",
];
#[cfg(not(any(windows, target_os = "macos")))]
pub const FONT_FALLBACKS: &[&str] = &[
    "Noto Sans",
    "DejaVu Sans",
    "Noto Color Emoji",
    "Vazirmatn",
    "Noto Sans Arabic",
];

impl Default for Theme {
    fn default() -> Self {
        Self::NET_WATCH
    }
}

impl Global for Theme {}

impl Theme {
    /// The one shipped theme, values from index.css:11-51 and F5 §1.1.
    pub const NET_WATCH: Theme = Theme {
        ink: white(0.92),
        ink_2: white(0.82),
        muted: white(0.52),
        faint: white(0.34),
        edge: white(0.26),
        edge_soft: white(0.16),
        sheen: white(0.35),
        accent: hex(0x8fc0ff),
        accent_2: hex(0xd6e9ff),
        accent_ai: hex(0xc3a6ff),
        badge: c(120, 170, 255, 0.35),
        good: hex(0x5fd6a4),
        warn: hex(0xffc46b),
        bad: hex(0xff7b7b),
        alert_glass: c(74, 56, 26, 0.78),
        alert_wash: c(255, 196, 107, 0.16),
        solo_card: c(23, 29, 39, 0.97),
        solo_alert: c(74, 56, 26, 0.97),
        card_rest: c(23, 29, 39, 0.75),
        card_flat: white(0.07),
        // 0.45 blurred by 2px in CSS; a hard copy reads heavier, so it is lighter here.
        text_shadow: Some(c(0, 0, 0, 0.32)),
        primary_top: hex(0x3d95ff),
        primary_bottom: hex(0x1f77f0),
        bar_track: white(0.12),
        ring_track: white(0.14),
        tooltip_bg: c(23, 29, 39, 0.97),
        font_family: FONT_FAMILY,
        font_fallbacks: FONT_FALLBACKS,
    };

    /// Theme installed as a GPUI global, or the default one.
    pub fn of(cx: &App) -> Theme {
        cx.try_global::<Theme>().copied().unwrap_or_default()
    }

    /// Card fill for a surface and alert flag (index.css:134-226; F5 §1.5 table).
    pub fn card_bg(&self, surface: Surface, alert: bool) -> Rgba {
        match (surface, alert) {
            (Surface::Rest, false) => self.card_rest,
            (Surface::Rest, true) => self.alert_glass,
            (Surface::Flat, false) => self.card_flat,
            (Surface::Flat, true) => self.alert_wash,
            (Surface::Solo, false) => self.solo_card,
            (Surface::Solo, true) => self.solo_alert,
        }
    }

    /// `pctTone` (Bar.jsx:61-66): null faint, >=90 bad, >=70 warn, else ink.
    pub fn pct_tone(&self, pct: Option<f64>) -> Rgba {
        match pct {
            None => self.faint,
            Some(p) if p >= 90.0 => self.bad,
            Some(p) if p >= 70.0 => self.warn,
            Some(_) => self.ink,
        }
    }

    /// `ringColour` (Ring.jsx:20-27). A brand colour wins at any level.
    pub fn ring_colour(&self, pct: f64, hue: Hue, color: Option<Rgba>) -> Rgba {
        if let Some(c) = color {
            return c;
        }
        if pct >= 90.0 {
            self.bad
        } else if pct >= 70.0 {
            self.warn
        } else if hue == Hue::Ai {
            self.accent_ai
        } else {
            self.accent
        }
    }

    /// Default bar fill `linear-gradient(90deg,#8fc0ff,#d6e9ff)` (Bar.jsx:44).
    pub fn bar_fill_default(&self) -> Background {
        gradient_90(hex(0x8fc0ff), hex(0xd6e9ff))
    }

    /// `pctFill` (Bar.jsx:68-73) — defined but unused by `Bar` in React; ported
    /// so the shell can opt in.
    pub fn bar_fill_for(&self, pct: Option<f64>) -> Background {
        match pct {
            None => white(0.2).into(),
            Some(p) if p >= 90.0 => gradient_90(hex(0xff7b7b), hex(0xffb0b0)),
            Some(p) if p >= 70.0 => gradient_90(hex(0xffc46b), hex(0xffe0ad)),
            Some(_) => self.bar_fill_default(),
        }
    }

    /// `PrimaryButton` gradient `bg-gradient-to-b from-[#3d95ff] to-[#1f77f0]` (Glass.jsx:124).
    pub fn primary_fill(&self, brightness: f32) -> Background {
        linear_gradient(
            180.0,
            linear_color_stop(brighten(self.primary_top, brightness), 0.0),
            linear_color_stop(brighten(self.primary_bottom, brightness), 1.0),
        )
    }

    /// Base font: family + fallbacks, regular weight.
    pub fn font(&self) -> Font {
        Font {
            family: self.font_family.into(),
            features: FontFeatures::default(),
            fallbacks: Some(FontFallbacks::from_fonts(
                self.font_fallbacks
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            )),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }
}

/// Ring hue family (Ring.jsx:26): machine load vs AI allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hue {
    #[default]
    Sys,
    Ai,
}

/// `tabular-nums` (F5 §1.2: every numeric).
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// Left-to-right two-stop gradient (CSS `90deg`).
pub fn gradient_90(from: Rgba, to: Rgba) -> Background {
    linear_gradient(
        90.0,
        linear_color_stop(from, 0.0),
        linear_color_stop(to, 1.0),
    )
}

/// CSS `filter: brightness(k)` on a colour (clamped).
pub fn brighten(c: Rgba, k: f32) -> Rgba {
    Rgba {
        r: (c.r * k).min(1.0),
        g: (c.g * k).min(1.0),
        b: (c.b * k).min(1.0),
        a: c.a,
    }
}

/// CSS `filter: saturate(k)` approximation: Rec.709 luma mix (the filter's
/// own matrix, Filter Effects §saturate).
pub fn saturate(c: Rgba, k: f32) -> Rgba {
    let (r, g, b) = (c.r, c.g, c.b);
    let m = |a: f32, bb: f32, cc: f32| (a * r + bb * g + cc * b).clamp(0.0, 1.0);
    Rgba {
        r: m(0.213 + 0.787 * k, 0.715 - 0.715 * k, 0.072 - 0.072 * k),
        g: m(0.213 - 0.213 * k, 0.715 + 0.285 * k, 0.072 - 0.072 * k),
        b: m(0.213 - 0.213 * k, 0.715 - 0.715 * k, 0.072 + 0.928 * k),
        a: c.a,
    }
}

/// `Math.round` (rounds .5 toward +inf; Rust `round` rounds away from zero).
pub fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// `resetPhrase` (resetText.js:42-45).
pub fn reset_phrase(reset: Option<&str>) -> String {
    match reset {
        None | Some("") => String::new(),
        Some("now") => "resetting now".into(),
        Some(r) => format!("resets in {r}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_match_index_css() {
        let t = Theme::default();
        assert_eq!(t.ink, c(255, 255, 255, 0.92));
        assert_eq!(t.accent, c(0x8f, 0xc0, 0xff, 1.0));
        assert_eq!(t.badge, c(120, 170, 255, 0.35));
        assert_eq!(t.warn, hex(0xffc46b));
        assert_eq!(t.bad, hex(0xff7b7b));
        assert_eq!(t.good, hex(0x5fd6a4));
    }

    #[test]
    fn card_state_table() {
        let t = Theme::default();
        assert_eq!(t.card_bg(Surface::Rest, false), c(23, 29, 39, 0.75));
        assert_eq!(t.card_bg(Surface::Rest, true), c(74, 56, 26, 0.78));
        assert_eq!(t.card_bg(Surface::Flat, false), white(0.07));
        assert_eq!(t.card_bg(Surface::Flat, true), c(255, 196, 107, 0.16));
        assert_eq!(t.card_bg(Surface::Solo, false), c(23, 29, 39, 0.97));
        assert_eq!(t.card_bg(Surface::Solo, true), c(74, 56, 26, 0.97));
    }

    #[test]
    fn pct_tone_thresholds() {
        let t = Theme::default();
        assert_eq!(t.pct_tone(None), t.faint);
        assert_eq!(t.pct_tone(Some(69.99)), t.ink);
        assert_eq!(t.pct_tone(Some(70.0)), t.warn);
        assert_eq!(t.pct_tone(Some(89.9)), t.warn);
        assert_eq!(t.pct_tone(Some(90.0)), t.bad);
    }

    #[test]
    fn ring_colour_rules() {
        let t = Theme::default();
        assert_eq!(t.ring_colour(10.0, Hue::Sys, None), t.accent);
        assert_eq!(t.ring_colour(10.0, Hue::Ai, None), t.accent_ai);
        assert_eq!(t.ring_colour(75.0, Hue::Ai, None), t.warn);
        assert_eq!(t.ring_colour(95.0, Hue::Sys, None), t.bad);
        let brand = hex(0xD97757);
        assert_eq!(t.ring_colour(95.0, Hue::Ai, Some(brand)), brand);
    }

    #[test]
    fn js_round_matches_math_round() {
        assert_eq!(js_round(2.5), 3);
        assert_eq!(js_round(-0.5), 0);
        assert_eq!(js_round(-2.5), -2);
        assert_eq!(js_round(99.49), 99);
    }

    #[test]
    fn reset_phrase_port() {
        assert_eq!(reset_phrase(None), "");
        assert_eq!(reset_phrase(Some("")), "");
        assert_eq!(reset_phrase(Some("now")), "resetting now");
        assert_eq!(reset_phrase(Some("2h 5m")), "resets in 2h 5m");
    }

    #[test]
    fn colour_filters() {
        let g = saturate(hex(0x808080), 0.6);
        assert!((g.r - g.g).abs() < 1e-3 && (g.g - g.b).abs() < 1e-3);
        assert_eq!(saturate(hex(0xD97757), 1.0).r, hex(0xD97757).r);
        assert_eq!(brighten(hex(0xffffff), 1.1).r, 1.0);
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn persian_fallbacks_last_on_every_os() {
        let n = FONT_FALLBACKS.len();
        assert_eq!(&FONT_FALLBACKS[n - 2..], ["Vazirmatn", "Noto Sans Arabic"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_stack_unchanged() {
        assert_eq!(FONT_FAMILY, "Segoe UI Variable Display");
        assert_eq!(
            &FONT_FALLBACKS[..4],
            ["Segoe UI", "Segoe UI Emoji", "Segoe UI Symbol", "Tahoma"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stack() {
        assert_eq!(FONT_FAMILY, "Inter");
        assert_eq!(
            &FONT_FALLBACKS[..3],
            ["Noto Sans", "DejaVu Sans", "Noto Color Emoji"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_stack() {
        assert_eq!(FONT_FAMILY, ".SystemUIFont");
        assert_eq!(
            &FONT_FALLBACKS[..3],
            ["SF Pro Text", "Helvetica Neue", "Apple Color Emoji"]
        );
    }
}
