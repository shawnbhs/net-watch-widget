//! Single-line text field, same approach as the accounts screen (keys come
//! from `on_key_down`), plus Ctrl+V.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Div, ElementId, FocusHandle, KeyDownEvent, ParentElement, Stateful, Styled, Window, div,
    prelude::*,
};
use nw_ui_kit::theme::{radius, white};
use nw_ui_kit::{Theme, sx};

use crate::logic::{self, Key};

/// What a button or Enter does.
pub type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// Focus plus the typed text, kept across frames.
#[derive(Clone)]
pub struct Input {
    pub focus: FocusHandle,
    buf: Rc<RefCell<String>>,
}

impl Input {
    pub fn new(app: &mut App) -> Self {
        Self {
            focus: app.focus_handle(),
            buf: Rc::default(),
        }
    }
    pub fn value(&self) -> String {
        self.buf.borrow().clone()
    }
    pub fn set(&self, v: &str) {
        *self.buf.borrow_mut() = v.to_string();
    }
}

pub fn text_field(
    id: impl Into<ElementId>,
    input: &Input,
    placeholder: &'static str,
    t: &Theme,
    window: &Window,
    on_enter: Run,
) -> Stateful<Div> {
    let focused = input.focus.is_focused(window);
    let value = input.value();
    let empty = value.is_empty();
    let text = div()
        .min_w_0()
        .truncate()
        .text_color(if empty { t.faint } else { t.ink })
        .child(if empty {
            placeholder.to_string()
        } else {
            value
        });
    let caret = div().flex_shrink_0().w(sx(1.)).h(sx(11.)).bg(t.accent);
    let (focus, typing) = (input.focus.clone(), input.clone());
    let field = div()
        .id(id)
        .track_focus(&input.focus)
        .on_click(move |_, w, app| focus.focus(w, app))
        .on_key_down(move |e: &KeyDownEvent, w, app| {
            let k = &e.keystroke;
            let command = (k.modifiers.control && !k.modifiers.alt) || k.modifiers.platform;
            let paste = || app.read_from_clipboard().and_then(|i| i.text());
            let edit = logic::edit(
                &typing.value(),
                &k.key,
                k.key_char.as_deref(),
                command,
                paste,
            );
            match edit {
                Key::Set(s) => typing.set(&s),
                Key::Enter => on_enter(w, app),
                Key::Pass => return,
            }
            app.stop_propagation();
            w.refresh();
        })
        .flex()
        .flex_1()
        .items_center()
        .min_w_0()
        .h(sx(22.))
        .px(sx(6.))
        .rounded(sx(radius::CHIP))
        .bg(white(0.08))
        .border_1()
        .border_color(if focused { t.accent } else { t.edge_soft })
        .overflow_hidden()
        .cursor_text();
    match (focused, empty) {
        (true, true) => field.child(caret).child(text),
        (true, false) => field.child(text).child(caret),
        _ => field.child(text),
    }
}
