//! Screen contract (wave 4). CONTROLLER-OWNED.
//!
//! Every screen crate exposes plain functions
//! `pub fn <part>(s: &UiState, cx: &ScreenCx, window: &mut Window, app: &mut App) -> AnyElement`.
//! Screens are stateless renders of `nw_ui_state::UiState`; every click builds
//! an `nw_ui_state::Action` and calls `cx.act(...)`. Screens never touch the
//! window, the engine bus or the disk.
//!
//! `Dispatch` is generic over the action type so nw-ui-kit stays free of
//! nw-ui-state (no dependency cycle).

use std::rc::Rc;

use gpui::{App, Window};

/// The shell's action sink: `(action, window, app)`.
pub type Dispatch<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;

/// What a screen gets besides the state.
pub struct ScreenCx<A: 'static> {
    pub dispatch: Dispatch<A>,
    /// Wall clock in ms (one value per frame, so a frame is consistent).
    pub now_ms: f64,
}

impl<A: Clone + 'static> Clone for ScreenCx<A> {
    fn clone(&self) -> Self {
        Self {
            dispatch: self.dispatch.clone(),
            now_ms: self.now_ms,
        }
    }
}

impl<A: Clone + 'static> ScreenCx<A> {
    /// A click handler that sends `a`: `.on_click(cx.on(a))`.
    pub fn on<E>(&self, a: A) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let d = self.dispatch.clone();
        move |_, w, app| d(a.clone(), w, app)
    }
    /// Send an action now (inside an existing handler).
    pub fn act(&self, a: A, window: &mut Window, app: &mut App) {
        (self.dispatch)(a, window, app)
    }
    /// A no-op context for previews/tests: actions are recorded, not run.
    pub fn recording(now_ms: f64) -> (Self, Rc<std::cell::RefCell<Vec<A>>>) {
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        let l = log.clone();
        (
            Self {
                dispatch: Rc::new(move |a, _, _| l.borrow_mut().push(a)),
                now_ms,
            },
            log,
        )
    }
}
