//! nw-screen-ai: AI usage card (App.jsx:1049-1232) + AI picker sheet (App.jsx:1400-1715).
//! Owner: W4-AICARD (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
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

/// The AI usage card. When `s.sc.ai.accounts` is an array React renders
/// `<AiAccounts/>` as the body: the app passes that element in `accounts_body`
/// (built by nw-screen-accounts); otherwise the legacy rows + AiNote render.
pub fn ai_card(
    s: &UiState,
    accounts_body: Option<AnyElement>,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (s, cx, window, app);
    accounts_body.unwrap_or_else(|| placeholder("ai_card"))
}

/// The `+` picker (tab and compact). Rendered by the app while
/// `s.sheet == Sheet::Picker`; edits go through `Action::SetPicksDraft`,
/// Save = `Action::SavePicks`, Cancel/Escape = `Action::CloseSheet`.
pub fn picker_sheet(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("picker_sheet")
}
