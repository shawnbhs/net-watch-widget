//! nw-screen-chrome: the expanded shell frame (App.jsx:650-716), FooterCard
//! (App.jsx:2318-2388), the resize grip + resize band with the shared
//! diagonal scale drag (`useScaleDrag`, App.jsx:2199-2316) and the update
//! prompt (U12, new in the Rust build).
//! Owner: W4-CHROME (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Screens are stateless renders of [`UiState`]; every click is an
//! [`Action`] through [`Cx`]. The only per-element state is the scale drag
//! (`ScaleDrag`, kept in GPUI keyed state, like React's `drag` ref).

use std::time::Duration;

use gpui::{
    AnyElement, App, DispatchPhase, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, Window, canvas, div, prelude::FluentBuilder, relative, svg,
};
use nw_ui_kit::theme::{size, space, tabular, white};
use nw_ui_kit::{
    Bar, Card, CardHead, FooterGlyph, IconButton, NetDot, Pill, PrimaryButton, SectionGlyph,
    SectionIcon, Surface, Theme, glass_text, motion, sx, tooltip,
};
use nw_ui_state::{Action, Cx, Mode, UiState, k};
use nw_updater::UpdaterState;
use serde_json::Value;

// ================================================================= pure logic

/// `SCALE_BASE` (App.jsx:2199): the shell's unscaled width the drag adjusts.
pub const SCALE_BASE: f64 = 372.0;

/// `maxScale = scaleCeiling(fitMax)` (App.jsx:166-169, 539).
pub fn max_scale(s: &UiState) -> f64 {
    nw_uilogic::format::scale_ceiling(s.fit_max)
}

/// `useScaleDrag` move (App.jsx:2219-2226): the diagonal projection of the
/// pointer travel, converted through the unscaled width so the corner stays
/// under the finger at every scale, clamped like `clampScale(v, max)`.
pub fn scale_from_travel(from: f64, dx: f64, dy: f64, max: f64) -> f64 {
    let travel = (dx + dy) / 2.0;
    nw_ui_state::clamp_scale((SCALE_BASE * from + travel) / SCALE_BASE, Some(max))
}

/// `Math.round(v * 100)` as shown in the grip/band texts.
fn pct(v: f64) -> i64 {
    nw_ui_kit::theme::js_round(v * 100.0)
}

/// Grip tooltip (App.jsx:2257-2258).
pub fn grip_title(scale: f64, max: f64) -> String {
    format!(
        "Drag to resize \u{b7} double-click to reset ({}% of {}% max)",
        pct(scale),
        pct(max)
    )
}

/// Band tooltip (App.jsx:2305).
pub const BAND_TITLE: &str =
    "Drag anywhere along this bar to resize the widget \u{b7} double-click to reset";

/// Band main text (App.jsx:2309).
pub fn band_text(scale: f64) -> String {
    format!("Drag to resize \u{b7} {}%", pct(scale))
}

/// Band second line (App.jsx:2280-2298): ceiling where it binds, floor where
/// it binds, the frost cut in between, else the ceiling.
pub fn band_note(scale: f64, max: f64) -> String {
    if scale >= max - 0.001 {
        "largest this screen fits".into()
    } else if scale <= k::SCALE_MIN + 0.001 {
        format!("smallest \u{b7} {}%", pct(k::SCALE_MIN))
    } else if scale < k::FROST_MIN_SCALE {
        format!("no frost below {}%", pct(k::FROST_MIN_SCALE))
    } else {
        format!("max {}%", pct(max))
    }
}

/// The pointer side of `useScaleDrag` (App.jsx:2209-2249), window-free so it
/// is unit-tested. Positions are screen coordinates (React used `screenX/Y`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleDrag {
    start: Option<(f64, f64, f64)>,
    latest: f64,
}

impl ScaleDrag {
    pub fn active(&self) -> bool {
        self.start.is_some()
    }
    /// Pointer down (button 0): remember the point and the starting scale.
    pub fn down(&mut self, x: f64, y: f64, from: f64) {
        self.start = Some((x, y, from));
        self.latest = from;
    }
    /// Pointer move: the live scale, or None when no drag is running.
    pub fn moved(&mut self, x: f64, y: f64, max: f64) -> Option<f64> {
        let (x0, y0, from) = self.start?;
        self.latest = scale_from_travel(from, x - x0, y - y0, max);
        Some(self.latest)
    }
    /// Pointer up/cancel: the scale to persist, or None when no drag ran.
    pub fn up(&mut self) -> Option<f64> {
        self.start.take().map(|_| self.latest)
    }
}

/// `s.netstate ?? {up: true, busy: false}` then `{up, busy}` destructured
/// (App.jsx:2324): a present object with a missing key reads falsy.
pub fn net_state(s: &UiState) -> (bool, bool) {
    fn truthy(v: Option<&Value>) -> bool {
        match v {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
            Some(Value::String(t)) => !t.is_empty(),
            Some(_) => true,
        }
    }
    match &s.sc.netstate {
        Value::Null => (true, false),
        v => (truthy(v.get("up")), truthy(v.get("busy"))),
    }
}

/// Footer status text beside the dot (App.jsx:2348-2350).
pub fn net_status_text(up: bool, busy: bool) -> &'static str {
    if busy {
        "working\u{2026}"
    } else if up {
        "network up"
    } else {
        "network cut"
    }
}

/// Icon tone of the power button (App.jsx:2381).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Warn,
    Good,
    Bad,
}

/// One footer IconButton, fully decided (App.jsx:2354-2384).
#[derive(Clone, Debug, PartialEq)]
pub struct FooterButton {
    pub key: &'static str,
    pub glyph: FooterGlyph,
    pub label: String,
    pub action: Action,
    pub active: bool,
    pub spinning: bool,
    pub tone: Option<Tone>,
    /// Corner dot (update ready).
    pub dot: bool,
}

fn button(
    key: &'static str,
    glyph: FooterGlyph,
    label: &'static str,
    action: Action,
) -> FooterButton {
    FooterButton {
        key,
        glyph,
        label: label.to_string(),
        action,
        active: false,
        spinning: false,
        tone: None,
        dot: false,
    }
}

/// Update button (C-UPDATE-BTN): tooltip per updater state, busy while
/// checking/downloading, dot when an update is ready.
fn update_button(s: &UiState) -> FooterButton {
    let b = button(
        "update",
        FooterGlyph::Update,
        "Check for updates",
        Action::UpdateCheckNow,
    );
    match s.update.as_ref().map(|v| &v.state) {
        Some(UpdaterState::Checking) => FooterButton {
            label: "Checking for updates\u{2026}".into(),
            spinning: true,
            ..b
        },
        Some(UpdaterState::Downloading { .. }) => FooterButton {
            label: "Downloading update\u{2026}".into(),
            spinning: true,
            ..b
        },
        Some(UpdaterState::Available { version, .. }) => FooterButton {
            label: format!("Update to {version}"),
            dot: true,
            ..b
        },
        Some(UpdaterState::ReadyToApply) => FooterButton {
            label: "Restart to update".into(),
            dot: true,
            ..b
        },
        _ => b,
    }
}

/// The seven footer buttons in order, with labels, states and actions.
pub fn footer_buttons(s: &UiState, now_ms: f64) -> Vec<FooterButton> {
    let (up, busy) = net_state(s);
    let view = if s.compact {
        button(
            "view",
            FooterGlyph::Full,
            "Full view",
            Action::SetMode(Mode::Full),
        )
    } else {
        button(
            "view",
            FooterGlyph::Compact,
            "Compact view",
            Action::SetMode(Mode::Compact),
        )
    };
    let lock = if s.locked {
        button(
            "lock",
            FooterGlyph::Lock,
            "Unlock position",
            Action::SetLocked(false),
        )
    } else {
        button(
            "lock",
            FooterGlyph::Unlock,
            "Lock position",
            Action::SetLocked(true),
        )
    };
    let power_label = if busy {
        "Working\u{2026}"
    } else if up {
        "Cut network"
    } else {
        "Restore network"
    };
    let power_tone = if busy {
        Tone::Warn
    } else if up {
        Tone::Good
    } else {
        Tone::Bad
    };
    vec![
        FooterButton {
            active: s.resize_mode,
            ..button(
                "resize",
                FooterGlyph::Resize,
                "Resize",
                Action::SetResizeMode(!s.resize_mode),
            )
        },
        update_button(s),
        button(
            "mini",
            FooterGlyph::Mini,
            "Mini bar",
            Action::SetMode(Mode::Mini),
        ),
        view,
        FooterButton {
            active: s.locked,
            ..lock
        },
        FooterButton {
            spinning: busy,
            tone: Some(power_tone),
            ..button(
                "power",
                FooterGlyph::Power,
                power_label,
                Action::cmd("net_toggle", Value::Null),
            )
        },
        FooterButton {
            spinning: s.spinning(now_ms),
            ..button(
                "refresh",
                FooterGlyph::Refresh,
                "Refresh now",
                Action::Refresh,
            )
        },
        button("close", FooterGlyph::Close, "Quit Net Watch", Action::Quit),
    ]
}

/// Card fill for this frame: flat while moving/animating/resizing
/// (`data-flat`, App.jsx:656), solid below the frost floor (`.nw-solo`,
/// App.jsx:471), else the resting glass (index.css:134-226).
pub fn card_surface(s: &UiState) -> Surface {
    if s.flat() {
        Surface::Flat
    } else if !s.frost() {
        Surface::Solo
    } else {
        Surface::Rest
    }
}

/// The running version (every crate shares `[workspace.package] version`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the update prompt shows (U12, Shawn's decision).
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateCard {
    Available {
        current: String,
        title: String,
        notes: Option<String>,
    },
    Downloading {
        pct: u8,
    },
    Restarting,
    Error {
        msg: String,
    },
    /// Not a Setup install (portable/dev copy): updates are off, manual download only.
    NotInstalled {
        msg: String,
    },
}

/// URL of the "Download from GitHub" action, shown only on an updater
/// failure or a non-Velopack copy (`NOT_INSTALLED_NOTE`). None otherwise.
/// Opened only by a click (`Action::OpenUrl`).
pub fn download_link(s: &UiState) -> Option<&'static str> {
    let v = s.update.as_ref()?;
    let failed = matches!(v.state, UpdaterState::Error { .. });
    let portable = v
        .note
        .as_deref()
        .is_some_and(|n| n.starts_with(nw_updater::NOT_INSTALLED_NOTE));
    (failed || portable).then(|| v.download_page_url())
}

/// The prompt for the current updater view, or None (Idle / Checking /
/// UpToDate / no updater): nothing to ask the user.
pub fn update_card(s: &UiState) -> Option<UpdateCard> {
    let v = s.update.as_ref()?;
    if download_link(s).is_some() && !matches!(v.state, UpdaterState::Error { .. }) {
        return Some(UpdateCard::NotInstalled {
            msg: v.note.clone().unwrap_or_default(),
        });
    }
    match &v.state {
        UpdaterState::Available { version, notes } => Some(UpdateCard::Available {
            current: format!("Current version {VERSION}"),
            title: format!("New version {version}"),
            notes: short_notes(notes),
        }),
        UpdaterState::Downloading { pct } => Some(UpdateCard::Downloading {
            pct: (*pct).min(100),
        }),
        UpdaterState::ReadyToApply => Some(UpdateCard::Restarting),
        UpdaterState::Error { msg } => Some(UpdateCard::Error {
            msg: if msg.trim().is_empty() {
                "Update failed.".into()
            } else {
                format!("Update failed: {}", msg.trim())
            },
        }),
        UpdaterState::Idle | UpdaterState::Checking | UpdaterState::UpToDate => None,
    }
}

/// Max release-note lines / chars per line shown in the prompt.
const NOTE_LINES: usize = 3;
const NOTE_CHARS: usize = 80;

/// Short release notes: markdown markers stripped, empty lines dropped, at
/// most 3 lines of 80 chars, `…` when cut.
pub fn short_notes(notes: &str) -> Option<String> {
    let lines: Vec<&str> = notes
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['#', '-', '*', '+', '>'])
                .trim()
        })
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut out: Vec<String> = lines
        .iter()
        .take(NOTE_LINES)
        .map(|l| {
            if l.chars().count() > NOTE_CHARS {
                let cut: String = l.chars().take(NOTE_CHARS - 1).collect();
                format!("{}\u{2026}", cut.trim_end())
            } else {
                (*l).to_string()
            }
        })
        .collect();
    if lines.len() > NOTE_LINES
        && let Some(last) = out.last_mut()
        && !last.ends_with('\u{2026}')
    {
        last.push_str(" \u{2026}");
    }
    Some(out.join("\n"))
}

// ================================================================= shell

/// The expanded shell: `w-[372px] px-1 py-2`, column gap 8, intro rise,
/// right-click anywhere = `Action::SwapMode`. `children` = TitleCard, mode
/// body, Footer in order (the app builds them).
///
/// In Mini the shell is `w-fit` with no gutter (App.jsx:653): the tab card
/// must reach the window edge. Zoom (`style.zoom = scale`) is the app's
/// `set_zoom(s.scale)` before the frame; every length here goes through
/// `sx()`. The intro rise is per card (`Card::rise`, see [`footer`]).
pub fn shell(
    s: &UiState,
    children: Vec<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (window, app);
    let d = cx.dispatch.clone();
    let base = div()
        .id("nw-shell")
        .on_mouse_down(MouseButton::Right, move |_, w, app| {
            d(Action::SwapMode, w, app)
        });
    if s.mode == Mode::Mini {
        return base.children(children).into_any_element();
    }
    base.w(sx(k::SHELL_W as f32))
        .px(sx(4.))
        .py(sx(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(sx(space::GAP))
                .children(children),
        )
        .into_any_element()
}

// ================================================================= footer

fn tone_colour(t: &Theme, tone: Tone) -> gpui::Rgba {
    match tone {
        Tone::Warn => t.warn,
        Tone::Good => t.good,
        Tone::Bad => t.bad,
    }
}

/// FooterCard (+ the resize band when `s.resize_mode`), App.jsx:2318-2388.
pub fn footer(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = window;
    let t = Theme::of(app);
    let now = cx.now_ms;
    let (up, busy) = net_state(s);
    let max = max_scale(s);

    let mut row = div()
        .flex()
        .items_center()
        .gap(sx(6.))
        .py(sx(8.))
        .pl(sx(12.))
        .pr(sx(18.))
        .child(NetDot::new(up, busy))
        .child(
            // Version under the status: beside it, the buttons lost their margin.
            div()
                .flex()
                .flex_col()
                .line_height(relative(1.15))
                .child(
                    div()
                        .text_size(sx(size::PILL))
                        .text_color(t.muted)
                        .child(glass_text(net_status_text(up, busy), &t)),
                )
                .child(
                    div()
                        .text_size(sx(size::HEAD))
                        .text_color(t.faint)
                        .child(glass_text(format!("v{VERSION}"), &t)),
                ),
        )
        .child(div().flex_1());
    for b in footer_buttons(s, now) {
        let mut btn = IconButton::new(b.key, b.glyph, b.label)
            .active(b.active)
            .dot(b.dot)
            .spinning(b.spinning)
            .on_click(cx.on(b.action));
        if let Some(tone) = b.tone {
            btn = btn.tone(tone_colour(&t, tone));
        }
        row = row.child(btn);
    }

    Card::new("foot")
        .surface(card_surface(s))
        .when(s.intro(now), |c| {
            c.rise(Duration::from_millis(motion::stagger::FOOTER))
        })
        .when(s.resize_mode, |c| {
            c.child(ScaleHandle::new(HandleKind::Band, s.scale, max, cx))
        })
        .child(row)
        .child(ScaleHandle::new(HandleKind::Grip, s.scale, max, cx).active(s.resize_mode))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleKind {
    Grip,
    Band,
}

/// The two affordances on one drag (ResizeGrip App.jsx:2251-2268, ResizeBand
/// App.jsx:2278-2316). Left down starts, window-level move/up listeners
/// (registered while a drag runs, like pointer capture) preview and commit;
/// a double click resets to 108 % (clamped).
#[derive(IntoElement)]
struct ScaleHandle {
    kind: HandleKind,
    scale: f64,
    max: f64,
    cx: Cx,
    active: bool,
}

impl ScaleHandle {
    fn new(kind: HandleKind, scale: f64, max: f64, cx: &Cx) -> Self {
        Self {
            kind,
            scale,
            max,
            cx: cx.clone(),
            active: false,
        }
    }
    fn active(mut self, on: bool) -> Self {
        self.active = on;
        self
    }
}

/// Grip glyph (App.jsx:2262-2264): 16-box, stroke 1.4, round caps.
const GRIP_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path d="M15 9 9 15M15 13l-2 2" fill="none" stroke="#fff" stroke-width="1.4" stroke-linecap="round"/></svg>"##;

impl RenderOnce for ScaleHandle {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let t = Theme::of(app);
        let key = match self.kind {
            HandleKind::Grip => "grip",
            HandleKind::Band => "band",
        };
        let state = window.use_keyed_state(
            gpui::ElementId::Name(format!("scale-drag-{key}").into()),
            app,
            |_, _| ScaleDrag::default(),
        );
        let dragging = state.read(app).active();
        let (scale, max) = (self.scale, self.max);

        let down = {
            let state = state.clone();
            let d = self.cx.dispatch.clone();
            move |e: &MouseDownEvent, w: &mut Window, app: &mut App| {
                app.stop_propagation();
                if e.click_count >= 2 {
                    state.update(app, |s, c| {
                        s.up();
                        c.notify();
                    });
                    d(Action::ResetScale, w, app);
                    return;
                }
                let p = w.bounds().origin + e.position;
                state.update(app, |s, c| {
                    s.down(f64::from(p.x.as_f32()), f64::from(p.y.as_f32()), scale);
                    c.notify();
                });
                d(Action::PreviewScale(scale), w, app);
            }
        };

        // Window-level listeners only while dragging: pointer capture.
        let capture = {
            let state = state.clone();
            let d = self.cx.dispatch.clone();
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    if !dragging {
                        return;
                    }
                    let (sm, dm) = (state.clone(), d.clone());
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, app| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let p = w.bounds().origin + e.position;
                        let (x, y) = (f64::from(p.x.as_f32()), f64::from(p.y.as_f32()));
                        if let Some(v) = sm.update(app, |s, _| s.moved(x, y, max)) {
                            dm(Action::PreviewScale(v), w, app);
                        }
                    });
                    let (su, du) = (state.clone(), d.clone());
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, w, app| {
                        if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                            return;
                        }
                        let done = su.update(app, |s, c| {
                            c.notify();
                            s.up()
                        });
                        if let Some(v) = done {
                            du(Action::CommitScale(v), w, app);
                        }
                    });
                },
            )
            .absolute()
            .size(sx(0.))
        };

        match self.kind {
            HandleKind::Grip => {
                let (accent, faint, ink2) = (t.accent, t.faint, t.ink_2);
                div()
                    .id("resize-grip")
                    .absolute()
                    .bottom(sx(2.))
                    .right(sx(2.))
                    .size(sx(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_nwse_resize()
                    .group("resize-grip")
                    .tooltip(tooltip(grip_title(scale, max)))
                    .on_mouse_down(MouseButton::Left, down)
                    .child(
                        // GPUI svg tints with its OWN text colour (no inheritance).
                        svg()
                            .data(GRIP_SVG.as_bytes())
                            .size(sx(11.))
                            .text_color(if self.active { accent } else { faint })
                            .group_hover("resize-grip", move |s| s.text_color(ink2)),
                    )
                    .child(capture)
                    .into_any_element()
            }
            HandleKind::Band => div()
                .id("resize-band")
                .mx(sx(12.))
                .mt(sx(8.))
                .flex()
                .items_center()
                .justify_center()
                .gap(sx(space::GAP))
                .rounded(sx(7.))
                .border_1()
                .border_color(white(0.35))
                .bg(white(0.14))
                .hover(|s| s.bg(white(0.20)))
                .py(sx(5.))
                .cursor_nwse_resize()
                .tooltip(tooltip(BAND_TITLE))
                .on_mouse_down(MouseButton::Left, down)
                .child(SectionIcon::new(SectionGlyph::Resize))
                .child(
                    div()
                        .text_size(sx(size::PILL))
                        .font_weight(FontWeight::MEDIUM)
                        .font_features(tabular())
                        .text_color(t.ink_2)
                        .child(glass_text(band_text(scale), &t)),
                )
                .child(
                    div()
                        .text_size(sx(size::HEAD))
                        .font_features(tabular())
                        .text_color(t.faint)
                        .child(glass_text(band_note(scale, max), &t)),
                )
                .child(capture)
                .into_any_element(),
        }
    }
}

// ================================================================= update

fn text_line(
    text: String,
    t: &Theme,
    colour: gpui::Rgba,
    sz: f32,
    weight: FontWeight,
) -> gpui::Div {
    div()
        .px(sx(space::CARD_X))
        .text_size(sx(sz))
        .font_weight(weight)
        .line_height(relative(1.375))
        .whitespace_normal()
        .text_color(colour)
        .child(glass_text(text, t))
}

fn button_row() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(sx(space::GAP))
        .px(sx(space::CARD_X))
        .pt(sx(6.))
}

/// Update prompt (version + notes, Accept / Later, progress, error line).
/// Rendered by the app while `s.update` is Some and not dismissed; an
/// updater state with nothing to ask (Idle / Checking / UpToDate) renders
/// an empty element. `View::note` (retry / not-installed) is shown under.
pub fn update_prompt(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = window;
    let Some(card) = update_card(s) else {
        return div().into_any_element();
    };
    let t = Theme::of(app);
    let note = s.update.as_ref().and_then(|v| v.note.clone());
    let download = || {
        s.update.as_ref().map(|v| {
            Pill::new("update-download", "Download from GitHub")
                .title(v.download_page_url())
                .on_click(cx.on(Action::OpenUrl(v.download_page_url().to_string())))
        })
    };
    let later = || {
        Pill::new("update-later", "Later")
            .title("Remind me later")
            .on_click(cx.on(Action::UpdateLater))
    };

    let refresh = || {
        Pill::new("update-refresh", "Refresh")
            .title("Check for a newer version now")
            .on_click(cx.on(Action::UpdateCheckNow))
    };

    let mut body = div().flex().flex_col().gap(sx(4.)).pb(sx(10.));
    match card {
        UpdateCard::Available {
            current,
            title,
            notes,
        } => {
            body = body
                .child(text_line(
                    current,
                    &t,
                    t.muted,
                    size::ROW_LABEL,
                    FontWeight::NORMAL,
                ))
                .child(text_line(
                    title,
                    &t,
                    t.ink,
                    size::BASE,
                    FontWeight::SEMIBOLD,
                ))
                .when_some(notes, |b, n| {
                    b.child(text_line(
                        n,
                        &t,
                        t.muted,
                        size::ROW_LABEL,
                        FontWeight::NORMAL,
                    ))
                })
                .when_some(note, |b, n| {
                    let calm = [nw_updater::CHECKING_NOTE, nw_updater::NEWEST_NOTE];
                    let colour = if calm.contains(&n.as_str()) {
                        t.muted
                    } else {
                        t.warn
                    };
                    b.child(text_line(
                        n,
                        &t,
                        colour,
                        size::ROW_LABEL,
                        FontWeight::NORMAL,
                    ))
                })
                .child(
                    button_row().child(refresh()).child(later()).child(
                        PrimaryButton::new("update-accept", "Update")
                            .title("Download the update and restart Net Watch")
                            .on_click(cx.on(Action::UpdateAccept)),
                    ),
                );
        }
        UpdateCard::Downloading { pct } => {
            body = body
                .child(text_line(
                    format!("Downloading update\u{2026} {pct}%"),
                    &t,
                    t.ink_2,
                    size::ROW_VALUE,
                    FontWeight::MEDIUM,
                ))
                .child(
                    div()
                        .px(sx(space::CARD_X))
                        .pt(sx(2.))
                        .child(Bar::new("update-bar", Some(f64::from(pct)))),
                );
        }
        UpdateCard::Restarting => {
            body = body.child(text_line(
                "Restarting\u{2026}".into(),
                &t,
                t.ink_2,
                size::ROW_VALUE,
                FontWeight::MEDIUM,
            ));
        }
        UpdateCard::Error { msg } => {
            body = body
                .child(text_line(
                    msg,
                    &t,
                    t.bad,
                    size::ROW_LABEL,
                    FontWeight::MEDIUM,
                ))
                .when_some(note, |b, n| {
                    b.child(text_line(
                        n,
                        &t,
                        t.muted,
                        size::ROW_LABEL,
                        FontWeight::NORMAL,
                    ))
                })
                .child(
                    button_row()
                        .child(refresh())
                        .child(later())
                        .children(download()),
                );
        }
        UpdateCard::NotInstalled { msg } => {
            body = body
                .child(text_line(
                    msg,
                    &t,
                    t.warn,
                    size::ROW_LABEL,
                    FontWeight::NORMAL,
                ))
                .child(button_row().child(later()).children(download()));
        }
    }

    Card::new("update")
        .surface(card_surface(s))
        .child(CardHead::new("Update").icon(SectionGlyph::Spark))
        .child(body)
        .into_any_element()
}

// ================================================================= tests

#[cfg(test)]
mod tests {
    use super::*;
    use nw_ui_state::fixtures;
    use serde_json::json;

    const NOW: f64 = 1_000_000.0;

    fn fx(name: &str) -> UiState {
        fixtures::by_name(name, NOW).expect(name)
    }

    #[test]
    fn scale_travel_math() {
        assert_eq!(scale_from_travel(1.0, 0.0, 0.0, 2.0), 1.0);
        // diagonal 37.2 + 37.2 -> travel 37.2 -> +0.10
        assert_eq!(scale_from_travel(1.0, 37.2, 37.2, 2.0), 1.1);
        // one axis only counts half
        assert_eq!(scale_from_travel(1.0, 74.4, 0.0, 2.0), 1.1);
        // opposite axes cancel
        assert_eq!(scale_from_travel(1.5, 50.0, -50.0, 2.0), 1.5);
        // ceiling and floor
        assert_eq!(scale_from_travel(1.9, 400.0, 400.0, 2.0), 2.0);
        assert_eq!(scale_from_travel(0.5, -400.0, -400.0, 2.0), k::SCALE_MIN);
        // rounded to 0.01
        assert_eq!(scale_from_travel(1.0, 1.0, 1.0, 2.0), 1.0);
        assert_eq!(scale_from_travel(1.08, 3.72, 3.72, 12.0), 1.09);
    }

    #[test]
    fn drag_lifecycle() {
        let mut d = ScaleDrag::default();
        assert_eq!(d.moved(10.0, 10.0, 2.0), None, "no drag, no move");
        assert_eq!(d.up(), None);
        d.down(100.0, 100.0, 1.0);
        assert!(d.active());
        assert_eq!(d.moved(137.2, 137.2, 2.0), Some(1.1));
        assert_eq!(d.up(), Some(1.1));
        assert!(!d.active());
        // down + up with no move commits the start scale
        d.down(0.0, 0.0, 1.25);
        assert_eq!(d.up(), Some(1.25));
    }

    #[test]
    fn grip_and_band_texts() {
        assert_eq!(
            grip_title(1.08, 2.0),
            "Drag to resize \u{b7} double-click to reset (108% of 200% max)"
        );
        assert_eq!(band_text(1.6), "Drag to resize \u{b7} 160%");
        assert_eq!(band_note(2.0, 2.0), "largest this screen fits");
        assert_eq!(band_note(1.999, 2.0), "largest this screen fits");
        assert_eq!(band_note(0.35, 2.0), "smallest \u{b7} 35%");
        assert_eq!(band_note(0.6, 2.0), "no frost below 92%");
        assert_eq!(band_note(0.92, 2.0), "max 200%");
        assert_eq!(band_note(1.6, 3.4), "max 340%");
        assert!(BAND_TITLE.starts_with("Drag anywhere along this bar"));
    }

    #[test]
    fn max_scale_follows_ceiling() {
        let mut s = UiState::default();
        assert_eq!(max_scale(&s), 2.0, "unmeasured = SCALE_MAX_UNFITTED");
        s.fit_max = Some(3.4);
        assert_eq!(max_scale(&s), 3.4);
        s.fit_max = Some(40.0);
        assert_eq!(max_scale(&s), 12.0);
        s.fit_max = Some(0.2);
        assert_eq!(max_scale(&s), 2.0, "below the floor the ceiling is dropped");
    }

    #[test]
    fn netstate_reading() {
        let mut s = UiState::default();
        s.sc.netstate = Value::Null;
        assert_eq!(net_state(&s), (true, false));
        s.sc.netstate = json!({"up": true, "busy": false});
        assert_eq!(net_state(&s), (true, false));
        s.sc.netstate = json!({});
        assert_eq!(net_state(&s), (false, false), "missing key is falsy");
        s.sc.netstate = json!({"up": false, "busy": true});
        assert_eq!(net_state(&s), (false, true));
        assert_eq!(net_status_text(true, true), "working\u{2026}");
        assert_eq!(net_status_text(true, false), "network up");
        assert_eq!(net_status_text(false, false), "network cut");
        assert_eq!(
            net_state(&fx("ai_wait_checks_loading_net_busy")),
            (false, true)
        );
    }

    fn labels(v: &[FooterButton]) -> Vec<&str> {
        v.iter().map(|b| b.label.as_str()).collect()
    }

    #[test]
    fn footer_buttons_full_mode() {
        let s = fx("full");
        let b = footer_buttons(&s, NOW);
        assert_eq!(
            labels(&b),
            [
                "Resize",
                "Check for updates",
                "Mini bar",
                "Compact view",
                "Lock position",
                "Cut network",
                "Refresh now",
                "Quit Net Watch"
            ]
        );
        assert_eq!(b[0].action, Action::SetResizeMode(true));
        assert!(!b[0].active);
        assert_eq!(b[2].action, Action::SetMode(Mode::Mini));
        assert_eq!(b[3].glyph, FooterGlyph::Compact);
        assert_eq!(b[3].action, Action::SetMode(Mode::Compact));
        assert_eq!(b[4].glyph, FooterGlyph::Unlock);
        assert_eq!(b[4].action, Action::SetLocked(true));
        assert_eq!(b[5].action, Action::Send(json!({"cmd": "net_toggle"})));
        assert_eq!(b[5].tone, Some(Tone::Good));
        assert!(!b[5].spinning);
        assert_eq!(b[6].action, Action::Refresh);
        assert!(!b[6].spinning);
        assert_eq!(b[7].action, Action::Quit);
        assert!(
            b.iter()
                .filter(|x| x.key != "power")
                .all(|x| x.tone.is_none())
        );
    }

    #[test]
    fn footer_buttons_states() {
        let mut s = fx("locked");
        s.compact = true;
        s.resize_mode = true;
        s.spin_until_ms = NOW + 500.0;
        let b = footer_buttons(&s, NOW);
        assert!(b[0].active);
        assert_eq!(b[0].action, Action::SetResizeMode(false));
        assert_eq!(b[3].label, "Full view");
        assert_eq!(b[3].glyph, FooterGlyph::Full);
        assert_eq!(b[3].action, Action::SetMode(Mode::Full));
        assert_eq!(b[4].label, "Unlock position");
        assert_eq!(b[4].glyph, FooterGlyph::Lock);
        assert!(b[4].active);
        assert_eq!(b[4].action, Action::SetLocked(false));
        assert!(b[6].spinning);

        let busy = footer_buttons(&fx("ai_wait_checks_loading_net_busy"), NOW);
        assert_eq!(busy[5].label, "Working\u{2026}");
        assert_eq!(busy[5].tone, Some(Tone::Warn));
        assert!(busy[5].spinning);

        let mut cut = fx("full");
        cut.sc.netstate = json!({"up": false, "busy": false});
        let c = footer_buttons(&cut, NOW);
        assert_eq!(c[5].label, "Restore network");
        assert_eq!(c[5].tone, Some(Tone::Bad));
    }

    #[test]
    fn footer_actions_reduce_as_react() {
        let mut s = fx("full");
        for b in footer_buttons(&s.clone(), NOW) {
            let out = s.clone().reduce_action(&b.action, NOW);
            match b.key {
                "power" => assert_eq!(out, Some(json!({"cmd": "net_toggle"}))),
                "update" => assert_eq!(out, None),
                "refresh" => assert_eq!(out, Some(json!({"cmd": "refresh"}))),
                "close" => assert_eq!(out, Some(json!({"cmd": "quit"}))),
                _ => assert_eq!(out, None, "{}", b.key),
            }
        }
        let view = footer_buttons(&s, NOW)[3].action.clone();
        s.reduce_action(&view, NOW);
        assert_eq!(s.mode, Mode::Compact);
        let view = footer_buttons(&s, NOW)[3].action.clone();
        s.reduce_action(&view, NOW);
        assert_eq!(s.mode, Mode::Full);
        let lock = footer_buttons(&s, NOW)[4].action.clone();
        s.reduce_action(&lock, NOW);
        assert!(s.locked);
        let resize = footer_buttons(&s, NOW)[0].action.clone();
        s.reduce_action(&resize, NOW);
        assert!(s.resize_mode);
    }

    #[test]
    fn surfaces() {
        let mut s = fx("full");
        assert_eq!(card_surface(&s), Surface::Rest);
        assert_eq!(card_surface(&fx("scale_60_solo")), Surface::Solo);
        s.resizing = true;
        assert_eq!(card_surface(&s), Surface::Flat);
        s.scale = 0.5;
        assert_eq!(card_surface(&s), Surface::Flat, "flat wins over solo");
    }

    #[test]
    fn download_link_shown_only_on_failure_or_portable() {
        let url = "https://github.com/shawnbhs/net-watch-widget/releases/latest";
        let mut s = fx("full");
        assert_eq!(download_link(&s), None);
        let v = |state, note: Option<&str>| nw_updater::View {
            state,
            note: note.map(Into::into),
        };
        for st in [
            UpdaterState::Idle,
            UpdaterState::Checking,
            UpdaterState::UpToDate,
            UpdaterState::Downloading { pct: 5 },
            UpdaterState::ReadyToApply,
            UpdaterState::Available {
                version: "1".into(),
                notes: String::new(),
            },
        ] {
            s.update = Some(v(st, None));
            assert_eq!(download_link(&s), None);
        }
        s.update = Some(v(UpdaterState::Error { msg: "x".into() }, None));
        assert_eq!(download_link(&s), Some(url));
        s.update = Some(v(UpdaterState::Idle, Some(nw_updater::NOT_INSTALLED_NOTE)));
        assert_eq!(download_link(&s), Some(url));
        assert!(matches!(
            update_card(&s),
            Some(UpdateCard::NotInstalled { .. })
        ));
        // a retry note alone is not a portable copy
        s.update = Some(v(UpdaterState::Idle, Some("retrying")));
        assert_eq!(download_link(&s), None);
        assert_eq!(update_card(&s), None);
    }

    #[test]
    fn update_button_states() {
        let upd = |s: &UiState| footer_buttons(s, NOW)[1].clone();
        let mut s = fx("full");
        let b = upd(&s);
        assert_eq!((b.key, b.glyph), ("update", FooterGlyph::Update));
        assert_eq!(b.label, "Check for updates");
        assert_eq!(b.action, Action::UpdateCheckNow);
        assert!(!b.spinning && !b.dot);
        let mut set = |st| {
            s.update = Some(nw_updater::View {
                state: st,
                note: None,
            });
            upd(&s)
        };
        assert!(set(UpdaterState::Checking).spinning);
        assert!(set(UpdaterState::Downloading { pct: 3 }).spinning);
        let a = set(UpdaterState::Available {
            version: "0.2.0".into(),
            notes: String::new(),
        });
        assert_eq!((a.label.as_str(), a.dot), ("Update to 0.2.0", true));
        assert!(set(UpdaterState::ReadyToApply).dot);
    }

    #[test]
    fn update_cards() {
        assert_eq!(update_card(&fx("full")), None);
        assert_eq!(
            update_card(&fx("update_available")),
            Some(UpdateCard::Available {
                current: format!("Current version {VERSION}"),
                title: "New version 0.2.0".into(),
                notes: Some("Faster start.\nFixes tab drag.".into()),
            })
        );
        assert_eq!(
            update_card(&fx("update_downloading")),
            Some(UpdateCard::Downloading { pct: 42 })
        );
        let mut s = fx("full");
        let v = |state| nw_updater::View { state, note: None };
        s.update = Some(v(UpdaterState::ReadyToApply));
        assert_eq!(update_card(&s), Some(UpdateCard::Restarting));
        s.update = Some(v(UpdaterState::Error {
            msg: " bad checksum ".into(),
        }));
        assert_eq!(
            update_card(&s),
            Some(UpdateCard::Error {
                msg: "Update failed: bad checksum".into()
            })
        );
        s.update = Some(v(UpdaterState::Error { msg: "".into() }));
        assert_eq!(
            update_card(&s),
            Some(UpdateCard::Error {
                msg: "Update failed.".into()
            })
        );
        for st in [
            UpdaterState::Idle,
            UpdaterState::Checking,
            UpdaterState::UpToDate,
        ] {
            s.update = Some(v(st));
            assert_eq!(update_card(&s), None);
        }
        s.update = Some(v(UpdaterState::Downloading { pct: 250 }));
        assert_eq!(update_card(&s), Some(UpdateCard::Downloading { pct: 100 }));
    }

    #[test]
    fn notes_shortening() {
        assert_eq!(short_notes(""), None);
        assert_eq!(short_notes("\n  \n# \n"), None);
        assert_eq!(
            short_notes("## What's new\n- Faster start\n* Fixes"),
            Some("What's new\nFaster start\nFixes".into())
        );
        assert_eq!(short_notes("a\nb\nc\nd"), Some("a\nb\nc \u{2026}".into()));
        let long = "x".repeat(200);
        let s = short_notes(&long).unwrap_or_default();
        assert_eq!(s.chars().count(), NOTE_CHARS);
        assert!(s.ends_with('\u{2026}'));
    }

    #[test]
    fn update_actions_are_shell_side() {
        let mut s = fx("update_available");
        assert_eq!(s.reduce_action(&Action::UpdateAccept, NOW), None);
        assert_eq!(s.reduce_action(&Action::UpdateLater, NOW), None);
    }
}
