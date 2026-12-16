//! Full-screen hide/show gate — straight port of app/electron/fsgate.js.
//!
//! A foreground report is a *wish* that only counts once it has held:
//! hide after `HIDE_MS` of continuous full screen; show after
//! `SHOW_OTHER_MS` when a different window took the foreground, or after
//! `SHOW_SAME_MS` when the same window merely stopped covering the screen.
//! Transient shell surfaces (alt+tab, Task View) change nothing at all.
//! Pure: the caller owns the clock and the timer (fsgate.js:1-21).

/// fsgate.js:23-25
pub const HIDE_MS: i64 = 700;
pub const SHOW_OTHER_MS: i64 = 250;
pub const SHOW_SAME_MS: i64 = 1200;

/// One `fg` report from the foreground watcher.
/// `hwnd: None` is JS `undefined` — kept distinct from `Some(0)` because
/// fsgate.js:43 compares `msg.hwnd !== g.wishHwnd` and `undefined !== 0`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FgReport {
    pub full: bool,
    pub hwnd: Option<u64>,
    pub transient: bool,
}

impl FgReport {
    /// Parse a sidecar/hook `fg` message (`{full,hwnd,transient,...}`) with JS
    /// truthiness. A non-numeric hwnd counts as absent.
    pub fn from_json(v: &serde_json::Value) -> Self {
        use crate::validate::js_truthy;
        Self {
            full: js_truthy(v.get("full")),
            hwnd: v.get("hwnd").and_then(serde_json::Value::as_u64),
            transient: js_truthy(v.get("transient")),
        }
    }
}

/// fsgate.js:27-29 `initialGate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gate {
    pub hidden: bool,
    /// `null` = no wish pending.
    pub wish: Option<bool>,
    pub since: i64,
    pub wish_hwnd: u64,
    pub hidden_hwnd: u64,
    pub last_hwnd: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateAction {
    Hide,
    Show,
    Raise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub gate: Gate,
    pub action: Option<GateAction>,
    /// > 0: call again (with `msg = None`) after this many ms.
    pub wait_ms: i64,
}

impl Gate {
    /// main.js:1818 — a forced show (watchdog, sidecar exit) resets the gate.
    pub fn forced_show(self) -> Self {
        Self {
            hidden: false,
            wish: None,
            ..self
        }
    }
}

/// fsgate.js:37-68 `stepGate`. `msg = None` is a timer tick.
pub fn step_gate(gate: Gate, msg: Option<&FgReport>, now: i64, enabled: bool) -> Step {
    let mut g = gate;
    let mut action = None;

    if let Some(m) = msg.filter(|m| !m.transient) {
        let want = enabled && m.full;
        if want == g.hidden {
            g.wish = None; // already in the wanted state
            if !want && m.hwnd.is_some_and(|h| h != 0 && h != g.last_hwnd) {
                action = Some(GateAction::Raise);
            }
        } else if g.wish != Some(want) || (!want && m.hwnd != Some(g.wish_hwnd)) {
            g.wish = Some(want);
            g.since = now;
            g.wish_hwnd = m.hwnd.unwrap_or(0);
        }
        if let Some(h) = m.hwnd.filter(|h| *h != 0) {
            g.last_hwnd = h;
        }
    }

    let mut wait_ms = 0;
    if let Some(wish) = g.wish {
        let need = if wish {
            HIDE_MS
        } else if g.wish_hwnd != 0 && g.wish_hwnd != g.hidden_hwnd {
            SHOW_OTHER_MS
        } else {
            SHOW_SAME_MS
        };
        let held = now - g.since;
        if held >= need {
            action = Some(if wish {
                GateAction::Hide
            } else {
                GateAction::Show
            });
            g.hidden = wish;
            g.hidden_hwnd = if wish { g.wish_hwnd } else { 0 };
            g.wish = None;
        } else {
            wait_ms = need - held;
        }
    }
    Step {
        gate: g,
        action,
        wait_ms,
    }
}

#[cfg(test)]
mod tests {
    //! Port of tests/fsgate_regression.mjs (10 checks).
    use super::*;

    type Ev = (i64, Option<FgReport>);

    /// Play a timeline and return the actions with their times (fsgate_regression.mjs:12-31).
    fn play(events: &[Ev], enabled: bool) -> Vec<(i64, GateAction)> {
        let mut g = Gate::default();
        let mut out = vec![];
        let mut due: Option<i64> = None;
        let tick =
            |t: i64, g: &mut Gate, due: &mut Option<i64>, out: &mut Vec<(i64, GateAction)>| {
                while let Some(at) = due.filter(|d| *d <= t) {
                    *due = None;
                    let r = step_gate(*g, None, at, enabled);
                    *g = r.gate;
                    if let Some(a) = r.action {
                        out.push((at, a));
                    }
                    if r.wait_ms != 0 {
                        *due = Some(at + r.wait_ms);
                    }
                }
            };
        for (t, msg) in events {
            tick(*t, &mut g, &mut due, &mut out);
            let r = step_gate(g, msg.as_ref(), *t, enabled);
            g = r.gate;
            if let Some(a) = r.action {
                out.push((*t, a));
            }
            due = (r.wait_ms != 0).then(|| t + r.wait_ms);
        }
        tick(1_000_000_000, &mut g, &mut due, &mut out);
        out
    }
    fn acts(o: &[(i64, GateAction)]) -> Vec<GateAction> {
        o.iter().map(|a| a.1).collect()
    }

    const TERM: u64 = 11;
    const CHROME: u64 = 22;
    const SWITCH: u64 = 33;
    fn full(h: u64) -> Option<FgReport> {
        Some(FgReport {
            full: true,
            hwnd: Some(h),
            transient: false,
        })
    }
    fn norm(h: u64) -> Option<FgReport> {
        Some(FgReport {
            full: false,
            hwnd: Some(h),
            transient: false,
        })
    }
    fn sw() -> Option<FgReport> {
        Some(FgReport {
            full: true,
            hwnd: Some(SWITCH),
            transient: true,
        })
    }
    use GateAction::*;

    #[test]
    fn steady_full_screen_hides_after_hide_ms() {
        let r = play(&[(0, full(TERM))], true);
        assert_eq!(r, vec![(HIDE_MS, Hide)]);
    }

    #[test]
    fn same_window_wobbling_never_shows() {
        let r = play(
            &[
                (0, full(TERM)),
                (1000, norm(TERM)),
                (2000, full(TERM)),
                (3000, norm(TERM)),
                (3900, full(TERM)),
            ],
            true,
        );
        assert_eq!(acts(&r), vec![Hide]);
    }

    #[test]
    fn full_screen_blip_does_not_hide() {
        let r = play(
            &[(0, norm(TERM)), (100, full(TERM)), (400, norm(TERM))],
            true,
        );
        assert!(!r.iter().any(|a| a.1 == Hide));
    }

    #[test]
    fn alt_tab_switcher_ignored_new_window_shows_fast() {
        let r = play(
            &[
                (0, full(TERM)),
                (2000, sw()),
                (2600, sw()),
                (3000, norm(CHROME)),
            ],
            true,
        );
        assert_eq!(acts(&r), vec![Hide, Show]);
        assert_eq!(r[1].0, 3000 + SHOW_OTHER_MS);
    }

    #[test]
    fn alt_tab_over_normal_window_never_hides() {
        let r = play(
            &[
                (0, norm(CHROME)),
                (500, sw()),
                (3000, sw()),
                (4000, norm(CHROME)),
            ],
            true,
        );
        assert!(!r.iter().any(|a| a.1 == Hide));
    }

    #[test]
    fn f11_off_same_window_shows_after_show_same_ms() {
        let r = play(&[(0, full(TERM)), (5000, norm(TERM))], true);
        let show = r.iter().find(|a| a.1 == Show).copied();
        assert_eq!(show, Some((5000 + SHOW_SAME_MS, Show)));
    }

    #[test]
    fn new_normal_foreground_raises_once() {
        let r = play(
            &[(0, norm(CHROME)), (500, norm(TERM)), (900, norm(TERM))],
            true,
        );
        assert_eq!(acts(&r), vec![Raise, Raise]);
    }

    #[test]
    fn transient_surface_does_not_raise() {
        let r = play(&[(0, norm(CHROME)), (500, sw())], true);
        assert_eq!(acts(&r), vec![Raise]);
    }

    #[test]
    fn disabled_never_hides() {
        let r = play(&[(0, full(TERM)), (3000, norm(CHROME))], false);
        assert!(!r.iter().any(|a| a.1 == Hide));
    }

    #[test]
    fn delays_are_sane() {
        const { assert!(SHOW_OTHER_MS < SHOW_SAME_MS && HIDE_MS < 1000) };
    }

    // ---- own edge cases

    #[test]
    fn report_without_hwnd_restarts_show_wish_like_js() {
        // undefined !== wishHwnd → the show wish restarts on every report.
        let none = Some(FgReport {
            full: false,
            hwnd: None,
            transient: false,
        });
        let r = play(
            &[(0, full(TERM)), (5000, none), (6000, none), (7000, none)],
            true,
        );
        assert_eq!(r, vec![(HIDE_MS, Hide), (7000 + SHOW_SAME_MS, Show)]);
    }

    #[test]
    fn forced_show_resets_gate_and_from_json() {
        let g = Gate {
            hidden: true,
            wish: Some(false),
            since: 5,
            ..Gate::default()
        }
        .forced_show();
        assert!(!g.hidden && g.wish.is_none() && g.since == 5);
        let m = FgReport::from_json(&serde_json::json!({"full": 1, "hwnd": 42, "cls": "x"}));
        assert_eq!(
            m,
            FgReport {
                full: true,
                hwnd: Some(42),
                transient: false
            }
        );
        let m = FgReport::from_json(&serde_json::json!({"hwnd": "7", "transient": "yes"}));
        assert_eq!(
            m,
            FgReport {
                full: false,
                hwnd: None,
                transient: true
            }
        );
    }
}
