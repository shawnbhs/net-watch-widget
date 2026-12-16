//! nw-screen-chrome: Shell frame (App.jsx:650-716), FooterCard (App.jsx:2318-2388), resize band/grips (App.jsx:2199-2249), update prompt (U12).
//! Owner: W4-CHROME (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
//! `pub fn` name/params/return type; replace the placeholder bodies.
//! Read wave4/BRIEF.md "Screen rules".

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div};
use nw_ui_state::{Cx, UiState};

fn placeholder(name: &str) -> AnyElement {
    div()
        .p(nw_ui_kit::sx(8.))
        .child(format!("[{name}]"))
        .into_any_element()
}

/// The expanded shell: `w-[372px] px-1 py-2`, column gap 8, intro rise,
/// right-click anywhere = `Action::SwapMode`. `children` = TitleCard, mode
/// body, Footer in order (the app builds them).
pub fn shell(
    s: &UiState,
    children: Vec<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (s, cx, window, app);
    div()
        .flex()
        .flex_col()
        .children(children)
        .into_any_element()
}

/// FooterCard (+ the resize band when `s.resize_mode`).
pub fn footer(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("footer")
}

/// Update prompt (version + notes, Accept / Later, progress, error line).
/// Rendered by the app while `s.update` is Some and not dismissed.
pub fn update_prompt(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("update_prompt")
}
