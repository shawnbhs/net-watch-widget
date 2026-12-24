//! nw-ui-kit: the Net Watch glass design system on GPUI 0.3.
//!
//! Reproduces the React UI kit (`app/src/components/{Glass,Bar,Ring,Footer,
//! Icons,ProviderIcons,Country}.jsx` + `app/src/index.css`) as stateless
//! `RenderOnce` components plus a `Theme` of every token (F5-ui.md §1, §11).
//! Install a custom theme with `cx.set_global(Theme { .. })`; components read
//! `Theme::of(cx)` and fall back to [`Theme::NET_WATCH`].
//!
//! Animated components (Card fill/alert/rise, Bar, Ring, FadeScroll) keep
//! their own per-id state via `Window::use_keyed_state`, so give each a stable
//! id that is unique within its view.

pub mod glyphs;
pub mod live;
pub mod meters;
pub mod motion;
pub mod preview;
pub mod screen;
pub mod scroll;
// Window capture: Windows (PrintWindow) and Linux (X11 GetImage). macOS: not available.
#[cfg(windows)]
pub mod shot;
#[cfg(target_os = "linux")]
#[path = "shot_linux.rs"]
pub mod shot;
pub mod theme;
pub mod widgets;

pub use glyphs::{FooterGlyph, MarkKind, Provider, SectionGlyph};
pub use meters::{Bar, Meter, Ring, meter_text, ring_title};
pub use screen::{Dispatch, ScreenCx};
pub use scroll::FadeScroll;
pub use theme::{Hue, Surface, Theme, set_zoom, sx, zoom};
pub use widgets::{
    Card, CardHead, Cell, CountryChip, Figure, IconButton, NetDot, Pill, PrimaryButton,
    ProviderIcon, Row, SectionIcon, Tip, TipHost, TipReq, glass_text, pair, tip_bubble, tooltip,
};
