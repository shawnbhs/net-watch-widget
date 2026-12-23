//! nw-winctl: Win32 control of the GPUI widget window + frost pane pool.
//! Owner: W4-WIN (wave 4). Public signatures are CONTROLLER-FROZEN.
//! Coordinates are PHYSICAL pixels (Win32 native) unless named `_dip`.
//!
//! Every Win32 call lives in `sys` (`#[cfg(windows)]`); a non-Windows `sys`
//! stub keeps the crate compiling elsewhere. Nothing here panics: a failed
//! call returns `false` / `None` / an empty list.

mod deferred;

use std::time::{Duration, Instant};

use nw_shelllogic::geometry::{Display, Point, Rect};

/// Raw window handle as an integer (`HWND.0 as isize`).
pub type Hwnd = isize;

/// Widget window style: borderless toolwindow (no taskbar button), topmost
/// at the screen-saver band, no activation on show. Idempotent.
///
/// Strips caption/frame/min/max boxes, adds `WS_POPUP`, swaps
/// `WS_EX_APPWINDOW` for `WS_EX_TOOLWINDOW`, square corners + no Win11 border,
/// then `HWND_TOPMOST`. `WS_EX_NOACTIVATE` is deliberately NOT set: the widget
/// takes keyboard input when clicked (Electron's widget was focusable; only
/// panes were not). A visible window is hidden and re-shown without
/// activation, because the taskbar only drops its button on re-show.
pub fn apply_widget_style(hwnd: Hwnd) -> bool {
    sys::apply_widget_style(hwnd)
}
/// Re-assert topmost (Electron re-asserted on a timer / after fullscreen).
/// Never activates. Does not un-minimise: pair [`is_minimized`] with
/// [`show_no_activate`] for the 300 ms self-heal (F4 §1.1).
pub fn reassert_topmost(hwnd: Hwnd) -> bool {
    sys::reassert_topmost(hwnd)
}
/// `setIgnoreMouseEvents(on)`: clicks fall through to what is behind.
///
/// `WS_EX_LAYERED | WS_EX_TRANSPARENT` (+ `LWA_ALPHA 255` so a layered window
/// stays visible). `WM_NCHITTEST -> HTTRANSPARENT` is NOT used: it only
/// forwards clicks to windows of the same thread, never to other apps.
pub fn set_click_through(hwnd: Hwnd, on: bool) -> bool {
    sys::set_click_through(hwnd, on)
}
pub fn show_no_activate(hwnd: Hwnd) {
    sys::show(hwnd, true);
}
pub fn hide(hwnd: Hwnd) {
    sys::show(hwnd, false);
}
pub fn is_visible(hwnd: Hwnd) -> bool {
    sys::is_visible(hwnd)
}
/// Move + size in physical px.
pub fn set_rect(hwnd: Hwnd, r: Rect) -> bool {
    sys::set_rect(hwnd, r)
}
pub fn window_rect(hwnd: Hwnd) -> Option<Rect> {
    sys::window_rect(hwnd)
}
/// Monitor DPI scale for the window (1.0 = 96 dpi).
pub fn scale_for(hwnd: Hwnd) -> f64 {
    dpi_to_scale(sys::dpi_for(hwnd))
}
pub fn cursor_pos() -> Option<Point> {
    sys::cursor_pos()
}
/// Hand the drag to the OS move loop (Windows `SC_MOVE|HTCAPTION`): smooth,
/// cursor-locked, and DPI-correct across monitors. Posted, so it never
/// re-enters gpui's wndproc. `false` = not supported here, keep moving by hand.
pub fn begin_os_move(hwnd: Hwnd) -> bool {
    sys::begin_os_move(hwnd)
}
/// Left mouse button state; `None` where it cannot be read.
pub fn left_button_down() -> Option<bool> {
    sys::left_button_down()
}
/// Every monitor: physical bounds + work area, stable id, label, primary.
/// `id` = GDI device name (`\\.\DISPLAY1`); `label` = EDID friendly name via
/// `QueryDisplayConfig`, else the adapter's monitor string, else the id.
pub fn displays() -> Vec<Display> {
    sys::displays()
}
/// DPI scale of the monitor containing `p`.
pub fn scale_at(p: Point) -> f64 {
    dpi_to_scale(sys::dpi_at(p))
}

// ── added pub helpers (W4-WIN; listed in the report) ────────────────────────

/// Win11 DWM rounded corners on/off. `false` before Windows 11.
pub fn rounded_corners(hwnd: Hwnd, on: bool) -> bool {
    sys::rounded(hwnd, on)
}
/// Acrylic blur-behind (`SetWindowCompositionAttribute`, accent state 4).
pub fn set_acrylic(hwnd: Hwnd, on: bool) -> bool {
    sys::acrylic(hwnd, on)
}
/// Current foreground window, `None` when there is none.
pub fn foreground_hwnd() -> Option<Hwnd> {
    sys::foreground()
}
/// `true` while the window is minimised (Win+D); drives the self-heal.
pub fn is_minimized(hwnd: Hwnd) -> bool {
    sys::is_minimized(hwnd)
}
/// Make the process Per-Monitor-V2 DPI aware (F4 §12.5). Call once before any
/// window exists; `false` when already set (e.g. by the manifest) or refused.
pub fn enable_per_monitor_dpi() -> bool {
    sys::enable_per_monitor_dpi()
}

// ── deferred (re-entrancy-safe) variants ────────────────────────────────────
// Use these from inside a gpui App borrow. They return at once; a worker thread
// performs the Win32 call, so WM_MOVE/WM_SIZE reach gpui's wndproc only when
// the UI thread pumps messages. Per-hwnd order kept; same-kind ops coalesce
// (latest wins). Without a worker (spawn failed) they run directly.

fn post(op: deferred::Op) {
    match deferred::global() {
        Some(w) => w.post(op),
        None => deferred::Sink::apply(&mut deferred::RealSink, op),
    }
}
/// Deferred [`set_rect`].
pub fn post_rect(hwnd: Hwnd, r: Rect) {
    post(deferred::Op::Rect(hwnd, r));
}
/// Deferred [`show_no_activate`].
pub fn post_show_no_activate(hwnd: Hwnd) {
    post(deferred::Op::Show(hwnd, true));
}
/// Deferred [`hide`].
pub fn post_hide(hwnd: Hwnd) {
    post(deferred::Op::Show(hwnd, false));
}
/// Deferred [`reassert_topmost`].
pub fn post_topmost(hwnd: Hwnd) {
    post(deferred::Op::Topmost(hwnd));
}
/// Deferred [`apply_widget_style`] + [`rounded_corners`]`(true)`.
pub fn post_widget_style(hwnd: Hwnd) {
    post(deferred::Op::Style(hwnd));
}
/// Deferred [`set_click_through`].
pub fn post_click_through(hwnd: Hwnd, on: bool) {
    post(deferred::Op::ClickThrough(hwnd, on));
}

// ── pure logic (tested on every platform) ───────────────────────────────────

fn dpi_to_scale(dpi: u32) -> f64 {
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn rect_from_ltrb(l: i32, t: i32, r: i32, b: i32) -> Rect {
    Rect::new(l, t, r - l, b - t)
}

/// main.js `usableRect`: an empty card gets no pane.
fn usable(r: &Rect) -> bool {
    r.width >= 1 && r.height >= 1
}

#[derive(Debug, PartialEq)]
enum PaneOp {
    Place(usize, Rect),
    Hide(usize),
}

/// `prev[i]` = rect pane `i` is visible at (`None` = hidden). Returns how many
/// panes to create and the minimal ops: unchanged panes are not touched
/// (DWM re-blurs on every move), surplus panes hide, never die.
fn plan_panes(prev: &[Option<Rect>], rects: &[Rect]) -> (usize, Vec<PaneOp>) {
    let want: Vec<Rect> = rects.iter().copied().filter(usable).collect();
    let create = want.len().saturating_sub(prev.len());
    let mut ops: Vec<PaneOp> = want
        .iter()
        .enumerate()
        .filter(|(i, r)| prev.get(*i).copied().flatten() != Some(**r))
        .map(|(i, r)| PaneOp::Place(i, *r))
        .collect();
    ops.extend(
        (want.len()..prev.len())
            .filter(|&i| prev[i].is_some())
            .map(PaneOp::Hide),
    );
    (create, ops)
}

/// Edge detector: `feed` is true when the value differs from the last one.
/// The first value is the baseline and never counts as a change.
struct Changed<T> {
    last: Option<T>,
}

impl<T: PartialEq> Changed<T> {
    fn feed(&mut self, t: T) -> bool {
        let changed = self.last.as_ref().is_some_and(|l| *l != t);
        self.last = Some(t);
        changed
    }
}

/// Frost panes: one acrylic, rounded, click-through toolwindow per card,
/// z-ordered directly below the widget (main.js pane pool, panes.jsx).
///
/// Panes are NOT owned windows: Win32 always keeps an owned window ABOVE its
/// owner. They are unowned `WS_EX_TOPMOST` windows inserted directly after the
/// widget in the z-order (`SetWindowPos(pane, widget)`) on every placement.
/// Must be used on the thread that created the panes (the UI thread).
pub struct PanePool {
    owner: Hwnd,
    /// (pane hwnd, rect it is visible at).
    panes: Vec<(Hwnd, Option<Rect>)>,
    suspended: bool,
}

impl PanePool {
    pub fn new(owner: Hwnd) -> Self {
        Self {
            owner,
            panes: Vec::new(),
            suspended: false,
        }
    }
    /// Place panes at `rects` (physical px); extra panes hide.
    pub fn sync(&mut self, rects: &[Rect]) {
        if self.suspended {
            return;
        }
        let prev: Vec<Option<Rect>> = self.panes.iter().map(|p| p.1).collect();
        let (create, ops) = plan_panes(&prev, rects);
        for _ in 0..create {
            match sys::create_pane() {
                Some(h) => self.panes.push((h, None)),
                None => {
                    log::warn!("nw-winctl: frost pane creation failed");
                    break;
                }
            }
        }
        for op in ops {
            match op {
                PaneOp::Place(i, r) => {
                    if let Some(p) = self.panes.get_mut(i)
                        && sys::place_pane(p.0, self.owner, r)
                    {
                        p.1 = Some(r);
                    }
                }
                PaneOp::Hide(i) => {
                    if let Some(p) = self.panes.get_mut(i) {
                        sys::show(p.0, false);
                        p.1 = None;
                    }
                }
            }
        }
    }
    pub fn hide_all(&mut self) {
        for p in self.panes.iter_mut().filter(|p| p.1.is_some()) {
            sys::show(p.0, false);
            p.1 = None;
        }
    }
    /// Frost off (< 92 % scale): hide and keep hidden until un-suspended.
    /// Un-suspending shows nothing; the next `sync` does.
    pub fn set_suspended(&mut self, on: bool) {
        self.suspended = on;
        if on {
            self.hide_all();
        }
    }
}

impl Drop for PanePool {
    fn drop(&mut self) {
        for p in &self.panes {
            sys::destroy(p.0);
        }
    }
}

/// How often `DisplayWatch::poll` really re-reads the monitor set.
/// ponytail: 250 ms poll instead of a message-only window hooking
/// WM_DISPLAYCHANGE/WM_DPICHANGED; upgrade if the latency ever shows.
const WATCH_EVERY: Duration = Duration::from_millis(250);

/// Display configuration / DPI change notification (WM_DISPLAYCHANGE,
/// WM_DPICHANGED, WM_SETTINGCHANGE work area). `poll()` returns true once per
/// change; cheap to call every frame.
///
/// Compares (device name, bounds, work area, effective DPI) per monitor, at
/// most every 250 ms. The app keeps its 800 ms relocate debounce (F4 §12.6).
pub struct DisplayWatch {
    seen: Changed<Vec<sys::Mon>>,
    next: Instant,
}

impl DisplayWatch {
    pub fn new() -> Self {
        let mut seen = Changed { last: None };
        seen.feed(sys::fingerprint());
        Self {
            seen,
            next: Instant::now() + WATCH_EVERY,
        }
    }
    pub fn poll(&mut self) -> bool {
        let now = Instant::now();
        if now < self.next {
            return false;
        }
        self.next = now + WATCH_EVERY;
        self.seen.feed(sys::fingerprint())
    }
}

impl Default for DisplayWatch {
    fn default() -> Self {
        Self::new()
    }
}

// ── Win32 ───────────────────────────────────────────────────────────────────

#[cfg(windows)]
mod sys {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use nw_shelllogic::geometry::{Display, Point, Rect};
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows::Win32::Foundation::{
        COLORREF, ERROR_CLASS_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT,
        POINT, RECT, SetLastError, WIN32_ERROR, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DONOTROUND, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BLACK_BRUSH, DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW,
        GetStockObject, HBRUSH, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MONITORINFOEXW, MonitorFromPoint,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
        MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetCursorPos,
        GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
        HTTRANSPARENT, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, LWA_ALPHA, MA_NOACTIVATE,
        MONITORINFOF_PRIMARY, RegisterClassExW, SET_WINDOW_POS_FLAGS, SW_HIDE, SW_SHOWNOACTIVATE,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WNDPROC, WS_CAPTION,
        WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME,
    };
    use windows::core::{BOOL, PCWSTR, s, w};

    use super::{Hwnd, rect_from_ltrb};

    /// Per-monitor fingerprint for `DisplayWatch`: (id, bounds, work, dpi).
    pub type Mon = (String, Rect, Rect, u32);

    /// DWMWA_COLOR_NONE (no Win11 1 px border).
    const COLOR_NONE: u32 = 0xFFFF_FFFE;
    /// Pane frost tint, AABBGGRR. ponytail: one fixed faint dark tint; the
    /// card above paints its own translucent fill. Make it a parameter if
    /// light/dark themes ever need different frost.
    const FROST_TINT: u32 = 0x1010_1010;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    const WCA_ACCENT_POLICY: u32 = 0x13;
    const PANE_CLASS: PCWSTR = w!("NwWinctlFrostPane");

    pub(crate) fn hw(h: Hwnd) -> HWND {
        HWND(h as *mut c_void)
    }

    /// The window, if `h` names a live one.
    pub(crate) fn alive(h: Hwnd) -> Option<HWND> {
        if h == 0 {
            return None;
        }
        let w = hw(h);
        // SAFETY: IsWindow accepts any value, including stale handles.
        if !unsafe { IsWindow(Some(w)) }.as_bool() {
            return None;
        }
        // A recycled handle may name another process's window: only ours.
        let mut pid = 0u32;
        // SAFETY: `w` was just checked live; `pid` outlives the call.
        unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
        // SAFETY: no arguments.
        (pid == unsafe { GetCurrentProcessId() }).then_some(w)
    }

    pub(crate) fn styles(w: HWND) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
        // SAFETY: `w` is a live window; GetWindowLongPtrW only reads.
        let (s, e) = unsafe {
            (
                GetWindowLongPtrW(w, GWL_STYLE),
                GetWindowLongPtrW(w, GWL_EXSTYLE),
            )
        };
        (WINDOW_STYLE(s as u32), WINDOW_EX_STYLE(e as u32))
    }

    /// One checked SetWindowLongPtrW: 0 is only a failure when GetLastError != 0.
    fn set_long(
        w: HWND,
        idx: windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX,
        v: u32,
    ) -> bool {
        // SAFETY: `w` is a live window; both indices take a style bitmask.
        unsafe {
            SetLastError(WIN32_ERROR(0));
            let prev = SetWindowLongPtrW(w, idx, v as i32 as isize);
            if prev == 0 && GetLastError() != WIN32_ERROR(0) {
                log::warn!("nw-winctl: SetWindowLongPtrW({}) failed", idx.0);
                return false;
            }
        }
        true
    }

    /// Sets style then ex-style; false (and no ex-style write) if either fails.
    fn set_style(w: HWND, s: WINDOW_STYLE, e: WINDOW_EX_STYLE) -> bool {
        set_long(w, GWL_STYLE, s.0) && set_long(w, GWL_EXSTYLE, e.0)
    }

    /// `HWND_TOPMOST`, verified: Windows silently ignores it (returns success)
    /// for the first top-level window of a thread, which owns the thread's
    /// default `IME` window. gpui's hidden platform window takes that role, so
    /// the widget is never that window; if it ever is, this returns `false`.
    fn topmost(w: HWND, extra: SET_WINDOW_POS_FLAGS) -> bool {
        // SAFETY: `w` is a live window; NOMOVE|NOSIZE|NOACTIVATE only restacks.
        let ok = unsafe {
            SetWindowPos(
                w,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | extra,
            )
        }
        .is_ok();
        ok && styles(w).1.contains(WS_EX_TOPMOST)
    }

    pub fn apply_widget_style(h: Hwnd) -> bool {
        let Some(w) = alive(h) else { return false };
        let (s0, e0) = styles(w);
        let s1 = (s0 & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX)) | WS_POPUP;
        let e1 = (e0
            & !(WS_EX_APPWINDOW | WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE))
            | WS_EX_TOOLWINDOW;
        let reshow = e1 != e0 && is_visible(h);
        if reshow {
            show(h, false);
        }
        if !set_style(w, s1, e1) {
            if reshow {
                show(h, true);
            }
            return false;
        }
        corner(w, DWMWCP_DONOTROUND);
        // SAFETY: `w` is live; pointer/size describe a local u32 that outlives the call.
        let _ = unsafe {
            DwmSetWindowAttribute(w, DWMWA_BORDER_COLOR, (&COLOR_NONE as *const u32).cast(), 4)
        };
        let ok = topmost(w, SWP_FRAMECHANGED);
        if reshow {
            show(h, true);
        }
        ok
    }

    pub fn reassert_topmost(h: Hwnd) -> bool {
        alive(h).is_some_and(|w| topmost(w, SET_WINDOW_POS_FLAGS(0)))
    }

    pub fn set_click_through(h: Hwnd, on: bool) -> bool {
        let Some(w) = alive(h) else { return false };
        let (s0, e0) = styles(w);
        let bits = WS_EX_LAYERED | WS_EX_TRANSPARENT;
        let e1 = if on { e0 | bits } else { e0 & !bits };
        if e1 == e0 {
            return true;
        }
        if !set_style(w, s0, e1) {
            return false;
        }
        if on {
            // A layered window without attributes is invisible; alpha 255 = unchanged look.
            // SAFETY: `w` is live and now WS_EX_LAYERED.
            return unsafe { SetLayeredWindowAttributes(w, COLORREF(0), 255, LWA_ALPHA) }.is_ok();
        }
        true
    }

    pub fn show(h: Hwnd, on: bool) {
        if let Some(w) = alive(h) {
            // SAFETY: `w` is live; the return value is only the previous visibility.
            let _ = unsafe { ShowWindow(w, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
        }
    }

    pub fn is_visible(h: Hwnd) -> bool {
        // SAFETY: `w` is live; read-only query.
        alive(h).is_some_and(|w| unsafe { IsWindowVisible(w) }.as_bool())
    }

    pub fn is_minimized(h: Hwnd) -> bool {
        // SAFETY: `w` is live; read-only query.
        alive(h).is_some_and(|w| unsafe { IsIconic(w) }.as_bool())
    }

    pub fn set_rect(h: Hwnd, r: Rect) -> bool {
        let Some(w) = alive(h) else { return false };
        // SAFETY: `w` is live; NOZORDER|NOACTIVATE only moves/sizes.
        unsafe {
            SetWindowPos(
                w,
                None,
                r.x,
                r.y,
                r.width,
                r.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        }
        .is_ok()
    }

    pub fn window_rect(h: Hwnd) -> Option<Rect> {
        let w = alive(h)?;
        let mut rc = RECT::default();
        // SAFETY: `w` is live; `rc` is a valid out-pointer for the call.
        unsafe { GetWindowRect(w, &mut rc) }.ok()?;
        Some(rect_from_ltrb(rc.left, rc.top, rc.right, rc.bottom))
    }

    pub fn dpi_for(h: Hwnd) -> u32 {
        // SAFETY: `w` is live; read-only query (0 on failure).
        alive(h).map_or(0, |w| unsafe { GetDpiForWindow(w) })
    }

    pub fn begin_os_move(h: Hwnd) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_SYSCOMMAND};
        /// SC_MOVE | HTCAPTION: the "drag by caption" move loop.
        const SC_DRAGMOVE: usize = 0xF012;
        let Some(w) = alive(h) else { return false };
        // GPUI holds mouse capture since WM_LBUTTONDOWN (SetCapture); the
        // DefWindowProc move loop never starts while it does. Drop it first.
        // SAFETY: plain call on this (the UI) thread.
        let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
        // SAFETY: `w` is live; a posted message runs later, outside any borrow.
        unsafe { PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_DRAGMOVE), LPARAM(0)) }.is_ok()
    }

    pub fn left_button_down() -> Option<bool> {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
        // SAFETY: plain reads of global input state.
        let vk = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
            0x02
        } else {
            0x01
        };
        Some(unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000 != 0)
    }

    pub fn cursor_pos() -> Option<Point> {
        let mut p = POINT::default();
        // SAFETY: `p` is a valid out-pointer.
        unsafe { GetCursorPos(&mut p) }.ok()?;
        Some(Point {
            x: f64::from(p.x),
            y: f64::from(p.y),
        })
    }

    pub fn foreground() -> Option<Hwnd> {
        // SAFETY: no arguments; may return null.
        let w = unsafe { GetForegroundWindow() };
        (!w.0.is_null()).then_some(w.0 as Hwnd)
    }

    pub fn enable_per_monitor_dpi() -> bool {
        // SAFETY: process-wide flag; fails harmlessly when already set.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.is_ok()
    }

    fn monitor_dpi(m: HMONITOR) -> u32 {
        let (mut x, mut y) = (0u32, 0u32);
        // SAFETY: `m` came from the system; x/y are valid out-pointers.
        match unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
            Ok(()) => x,
            Err(_) => 0,
        }
    }

    pub fn dpi_at(p: Point) -> u32 {
        let pt = POINT {
            x: p.x.round() as i32,
            y: p.y.round() as i32,
        };
        // SAFETY: by-value POINT; NEAREST always yields a monitor.
        monitor_dpi(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) })
    }

    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<HMONITOR>` that `monitors()` passes and
        // keeps alive for the whole synchronous EnumDisplayMonitors call.
        let v = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        v.push(m);
        BOOL(1)
    }

    fn monitors() -> Vec<HMONITOR> {
        let mut v: Vec<HMONITOR> = Vec::new();
        // SAFETY: `collect` only touches `v`, which outlives this synchronous call.
        let _ = unsafe {
            EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut v as *mut _ as isize))
        };
        v
    }

    fn wide(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    /// (device name, bounds, work area, primary).
    fn info(m: HMONITOR) -> Option<(String, Rect, Rect, bool)> {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: cbSize announces MONITORINFOEXW, whose first field is MONITORINFO.
        let ok =
            unsafe { GetMonitorInfoW(m, (&mut mi as *mut MONITORINFOEXW).cast::<MONITORINFO>()) };
        if !ok.as_bool() {
            return None;
        }
        let (b, wk) = (mi.monitorInfo.rcMonitor, mi.monitorInfo.rcWork);
        Some((
            wide(&mi.szDevice),
            rect_from_ltrb(b.left, b.top, b.right, b.bottom),
            rect_from_ltrb(wk.left, wk.top, wk.right, wk.bottom),
            mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        ))
    }

    /// GDI device name -> EDID friendly name (ppi.js `UserFriendlyName`).
    /// ponytail: one QueryDisplayConfig try; a topology change racing the size
    /// query only yields the fallback label until the next call.
    fn friendly_names() -> HashMap<String, String> {
        let mut out = HashMap::new();
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: valid out-pointers.
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) }
            != ERROR_SUCCESS
        {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        // SAFETY: buffers hold exactly np/nm elements, as announced in np/nm.
        let rc = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return out;
        }
        paths.truncate(np as usize);
        for p in &paths {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt.header.adapterId = p.targetInfo.adapterId;
            tgt.header.id = p.targetInfo.id;
            // SAFETY: each header's size/type match the struct it heads.
            let ok = unsafe {
                DisplayConfigGetDeviceInfo(&mut src.header) == 0
                    && DisplayConfigGetDeviceInfo(&mut tgt.header) == 0
            };
            let name = wide(&tgt.monitorFriendlyDeviceName);
            if ok && !name.is_empty() {
                out.entry(wide(&src.viewGdiDeviceName)).or_insert(name);
            }
        }
        out
    }

    /// First monitor string on the adapter (`Generic PnP Monitor` etc).
    fn device_string(device: &str) -> Option<String> {
        let name: Vec<u16> = device.encode_utf16().chain(Some(0)).collect();
        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `name` is NUL-terminated and outlives the call; `dd.cb` is set.
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR(name.as_ptr()), 0, &mut dd, 0) }.as_bool();
        let s = wide(&dd.DeviceString);
        (ok && !s.is_empty()).then_some(s)
    }

    pub fn displays() -> Vec<Display> {
        let names = friendly_names();
        monitors()
            .into_iter()
            .filter_map(info)
            .map(|(id, bounds, work_area, primary)| {
                let label = names
                    .get(&id)
                    .cloned()
                    .or_else(|| device_string(&id))
                    .unwrap_or_else(|| id.clone());
                Display {
                    id,
                    label,
                    primary,
                    bounds,
                    work_area,
                }
            })
            .collect()
    }

    pub fn fingerprint() -> Vec<Mon> {
        monitors()
            .into_iter()
            .filter_map(|m| info(m).map(|(id, b, wk, _)| (id, b, wk, monitor_dpi(m))))
            .collect()
    }

    fn corner(w: HWND, pref: DWM_WINDOW_CORNER_PREFERENCE) -> bool {
        // SAFETY: `w` is live; pointer/size describe a local i32 that outlives the call.
        unsafe {
            DwmSetWindowAttribute(
                w,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref.0 as *const i32).cast(),
                4,
            )
        }
        .is_ok()
    }

    pub fn rounded(h: Hwnd, on: bool) -> bool {
        alive(h).is_some_and(|w| corner(w, if on { DWMWCP_ROUND } else { DWMWCP_DONOTROUND }))
    }

    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        color: u32,
        anim: u32,
    }

    #[repr(C)]
    struct CompositionData {
        attrib: u32,
        data: *mut c_void,
        size: usize,
    }

    type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

    /// Undocumented user32 export (the same call gpui uses for its blur).
    fn swca() -> Option<SetWca> {
        static F: OnceLock<Option<SetWca>> = OnceLock::new();
        *F.get_or_init(|| {
            // SAFETY: user32 is loaded in every GUI process; static names.
            let p = unsafe {
                GetProcAddress(
                    GetModuleHandleW(w!("user32.dll")).ok()?,
                    s!("SetWindowCompositionAttribute"),
                )
            }?;
            // SAFETY: the export has exactly the SetWca signature (gpui, Electron).
            Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, SetWca>(p) })
        })
    }

    pub fn acrylic(h: Hwnd, on: bool) -> bool {
        let (Some(w), Some(f)) = (alive(h), swca()) else {
            return false;
        };
        let mut accent = AccentPolicy {
            state: if on {
                ACCENT_ENABLE_ACRYLICBLURBEHIND
            } else {
                ACCENT_DISABLED
            },
            flags: 0,
            color: FROST_TINT,
            anim: 0,
        };
        let mut data = CompositionData {
            attrib: WCA_ACCENT_POLICY,
            data: (&mut accent as *mut AccentPolicy).cast(),
            size: std::mem::size_of::<AccentPolicy>(),
        };
        // SAFETY: `w` is live; `data` and `accent` outlive the synchronous call.
        unsafe { f(w, &mut data) }.as_bool()
    }

    unsafe extern "system" fn pane_proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // SAFETY: forwarding the exact arguments the system gave us.
            _ => unsafe { DefWindowProcW(w, msg, wp, lp) },
        }
    }

    pub(crate) fn register(class: PCWSTR, proc: WNDPROC) -> bool {
        // SAFETY: own module handle; never freed.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            return false;
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: module.into(),
            // SAFETY: stock objects are process-global and never freed.
            hbrBackground: HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0),
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: `wc` is fully initialised; `class` is a static wide string.
        unsafe { RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS }
    }

    pub(crate) fn create(
        class: PCWSTR,
        ex: WINDOW_EX_STYLE,
        style: WINDOW_STYLE,
        r: Rect,
    ) -> Option<HWND> {
        // SAFETY: own module handle.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        // SAFETY: registered class, no parent/menu/param; the window lives on this thread.
        unsafe {
            CreateWindowExW(
                ex,
                class,
                w!(""),
                style,
                r.x,
                r.y,
                r.width,
                r.height,
                None,
                None,
                Some(module.into()),
                None,
            )
        }
        .ok()
    }

    pub fn create_pane() -> Option<Hwnd> {
        static REG: OnceLock<bool> = OnceLock::new();
        if !*REG.get_or_init(|| register(PANE_CLASS, Some(pane_proc))) {
            return None;
        }
        let ex =
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST;
        let w = create(PANE_CLASS, ex, WS_POPUP, Rect::new(0, 0, 10, 10))?;
        // SAFETY: `w` was just created WS_EX_LAYERED on this thread.
        let _ = unsafe { SetLayeredWindowAttributes(w, COLORREF(0), 255, LWA_ALPHA) };
        let h = w.0 as Hwnd;
        rounded(h, true);
        acrylic(h, true);
        Some(h)
    }

    /// Move/size + show `pane` directly below `owner` (top of the topmost band
    /// when there is no live owner). Never activates.
    pub fn place_pane(pane: Hwnd, owner: Hwnd, r: Rect) -> bool {
        let Some(p) = alive(pane) else { return false };
        let after = alive(owner).unwrap_or(HWND_TOPMOST);
        // SAFETY: both handles valid; NOACTIVATE.
        unsafe {
            SetWindowPos(
                p,
                Some(after),
                r.x,
                r.y,
                r.width,
                r.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
        .is_ok()
    }

    pub fn destroy(h: Hwnd) {
        if let Some(w) = alive(h) {
            // SAFETY: we created `w`; fails harmlessly off its thread.
            if let Err(e) = unsafe { DestroyWindow(w) } {
                log::warn!("nw-winctl: DestroyWindow failed: {e}");
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod sys;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod sys {
    //! Non-Windows stub: every call fails soft.
    use super::Hwnd;
    use nw_shelllogic::geometry::{Display, Point, Rect};

    pub type Mon = (String, Rect, Rect, u32);

    pub fn apply_widget_style(_: Hwnd) -> bool {
        false
    }
    pub fn reassert_topmost(_: Hwnd) -> bool {
        false
    }
    pub fn set_click_through(_: Hwnd, _: bool) -> bool {
        false
    }
    pub fn show(_: Hwnd, _: bool) {}
    pub fn is_visible(_: Hwnd) -> bool {
        false
    }
    pub fn is_minimized(_: Hwnd) -> bool {
        false
    }
    pub fn set_rect(_: Hwnd, _: Rect) -> bool {
        false
    }
    pub fn window_rect(_: Hwnd) -> Option<Rect> {
        None
    }
    pub fn dpi_for(_: Hwnd) -> u32 {
        0
    }
    pub fn dpi_at(_: Point) -> u32 {
        0
    }
    pub fn cursor_pos() -> Option<Point> {
        None
    }
    pub fn begin_os_move(_: Hwnd) -> bool {
        false
    }
    pub fn left_button_down() -> Option<bool> {
        None
    }
    pub fn foreground() -> Option<Hwnd> {
        None
    }
    pub fn enable_per_monitor_dpi() -> bool {
        false
    }
    pub fn displays() -> Vec<Display> {
        Vec::new()
    }
    pub fn fingerprint() -> Vec<Mon> {
        Vec::new()
    }
    pub fn rounded(_: Hwnd, _: bool) -> bool {
        false
    }
    pub fn acrylic(_: Hwnd, _: bool) -> bool {
        false
    }
    pub fn create_pane() -> Option<Hwnd> {
        None
    }
    pub fn place_pane(_: Hwnd, _: Hwnd, _: Rect) -> bool {
        false
    }
    pub fn destroy(_: Hwnd) {}
}

#[cfg(test)]
mod tests;
