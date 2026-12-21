//! nw-ppi: real, physical pixel density per monitor (port of `app/electron/ppi.js`).
//!
//! Windows' scale factor is a user preference, not a measurement: two panels at 167 and
//! 102 real PPI can both be set to 150%. The panel's own EDID is the only trustworthy
//! number (ppi.js:1-23).
//!
//! Contract (ppi.js:19-23): `0.0` means "unknown", never an error; nothing here panics,
//! and [`Ppi::ppi_for`] is a pure cache read that never blocks on I/O.
//!
//! Data source: the PowerShell/WMI probe (ppi.js:76-236) is replaced by native Win32:
//! `EnumDisplayDevicesW` + `EnumDisplaySettingsW` for pixels/origin and the raw EDID blob
//! from `HKLM\SYSTEM\CurrentControlSet\Enum\<PnP>\Device Parameters\EDID`, joined on the
//! `DISPLAY\X\Y` PnP id. That registry blob is exactly what the `root\wmi` monitor classes
//! parse, so the numbers match, without COM apartments, WMI service latency ("WMI is busy")
//! or a 20 s child process. EDID parsing is the pure [`parse_edid`].

use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Below this the EDID is lying (projector reporting 0 mm, TV claiming 3 m). ppi.js:32
pub const MIN_PPI: f64 = 30.0;
/// Above this the EDID is lying (VM inventing a 1 mm panel). ppi.js:33
pub const MAX_PPI: f64 = 800.0;
/// Both sides round independently; origins cannot collide. ppi.js:39
pub const ORIGIN_TOLERANCE_PX: i32 = 2;
/// A probe slower than this is abandoned and counts as a failure. ppi.js:41
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(20_000);
/// Hotplug debounce: an event storm costs one re-probe. ppi.js:457
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_millis(2_000);

/// One active monitor as the probe sees it (PS row, ppi.js:217-231).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub ppi: Option<f64>,
    pub ppi_h: Option<f64>,
    pub ppi_v: Option<f64>,
    pub mm_w: Option<f64>,
    pub mm_h: Option<f64>,
    pub name: Option<String>,
    pub pnp: String,
    pub gdi: String,
    pub primary: bool,
}

/// A cached, believable panel (buildCache, ppi.js:294-303).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub ppi: f64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub name: Option<String>,
    pub mm_w: Option<f64>,
    pub mm_h: Option<f64>,
}

/// Device-pixel rectangle of a display on the virtual desktop: the join key with Win32.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DeviceRect {
    /// DIP bounds times the display's own scale factor (originOf fallback, ppi.js:243-272).
    ///
    /// Only right for the display containing the DIP origin: a secondary's DIP offset is
    /// accumulated through its neighbours' scale factors. The shell should pass the exact
    /// device rect from the OS when it has it (dipToScreenRect path, ppi.js:263-264).
    /// `None` for a non-finite origin; a bad scale factor counts as 1.
    pub fn from_dip(x: f64, y: f64, w: f64, h: f64, scale: f64) -> Option<Self> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let sf = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        // JS Math.round: halves go towards +inf. `as i32` saturates, never panics.
        let r = |v: f64| {
            let v = (v * sf + 0.5).floor();
            if v.is_finite() { v as i32 } else { 0 }
        };
        Some(Self {
            x: r(x),
            y: r(y),
            w: r(w),
            h: r(h),
        })
    }
}

/// Physical size read out of an EDID blob.
#[derive(Clone, Debug, PartialEq)]
pub struct EdidSize {
    pub mm_w: f64,
    pub mm_h: f64,
    /// Native (preferred-mode) pixels, 0 when only the centimetre field was usable.
    pub px_w: u32,
    pub px_h: u32,
    /// Monitor name descriptor (0xFC), the source of WmiMonitorID.UserFriendlyName.
    pub name: Option<String>,
}

/// Parse a raw EDID (base block; extensions ignored).
///
/// Millimetres come from the first detailed timing descriptor, which EDID 1.3+ defines as
/// the preferred mode (= WmiMonitorListedSupportedSourceModes[Preferred...Index],
/// ppi.js:133-148). Only when that is missing is the centimetre field ×10 used
/// (WmiMonitorBasicDisplayParams, ppi.js:151-161); its rounding is worth up to 0.8%.
/// `None` for a short blob, a bad header or no usable size.
// ponytail: checksum not enforced (WMI does not either); the 30..800 bound catches garbage.
pub fn parse_edid(b: &[u8]) -> Option<EdidSize> {
    const HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
    if b.len() < 128 || b[..8] != HEADER {
        return None;
    }
    let name = [54usize, 72, 90, 108].iter().find_map(|&o| {
        let d = &b[o..o + 18];
        if d[..4] != [0, 0, 0, 0xFC] {
            return None;
        }
        let s: String = d[5..]
            .iter()
            .take_while(|&&c| c != 0x0A)
            .filter(|&&c| c != 0)
            .map(|&c| c as char)
            .collect();
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    });
    // Detailed timing descriptor at 54: pixel clock (54-55) non-zero marks a timing.
    if b[54] != 0 || b[55] != 0 {
        let px_w = u32::from(b[56]) | (u32::from(b[58] >> 4) << 8);
        let px_h = u32::from(b[59]) | (u32::from(b[61] >> 4) << 8);
        let mm_w = u32::from(b[66]) | (u32::from(b[68] >> 4) << 8);
        let mm_h = u32::from(b[67]) | (u32::from(b[68] & 0x0F) << 8);
        if mm_w > 0 && mm_h > 0 {
            return Some(EdidSize {
                mm_w: f64::from(mm_w),
                mm_h: f64::from(mm_h),
                px_w,
                px_h,
                name,
            });
        }
    }
    let (cm_w, cm_h) = (b[21], b[22]);
    (cm_w > 0 && cm_h > 0).then(|| EdidSize {
        mm_w: f64::from(cm_w) * 10.0,
        mm_h: f64::from(cm_h) * 10.0,
        px_w: 0,
        px_h: 0,
        name,
    })
}

/// `\\?\DISPLAY#BOE0CE4#4&102fce2&0&UID8388688#{guid}` -> `DISPLAY\BOE0CE4\4&102FCE2&0&UID8388688`.
/// ppi.js:192-197
pub fn pnp_from_interface(device_id: &str) -> Option<String> {
    let parts: Vec<&str> = device_id.split('#').collect();
    if parts.len() < 3 {
        return None;
    }
    Some(format!("DISPLAY\\{}\\{}", parts[1], parts[2]).to_uppercase())
}

/// .NET `[math]::Round(v, 3)`: banker's rounding.
fn round3(v: f64) -> f64 {
    (v * 1000.0).round_ties_even() / 1000.0
}

/// `(ppi, ppiH, ppiV)`, each rounded to 3 dp; `ppi = (ppiH + ppiV) / 2`. ppi.js:208-214
pub fn compute_ppi(px_w: u32, px_h: u32, mm_w: f64, mm_h: f64) -> Option<(f64, f64, f64)> {
    if px_w == 0 || px_h == 0 || mm_w <= 0.0 || mm_h <= 0.0 {
        return None;
    }
    let h = f64::from(px_w) / (mm_w / 25.4);
    let v = f64::from(px_h) / (mm_h / 25.4);
    Some((round3((h + v) / 2.0), round3(h), round3(v)))
}

/// One active GDI display device and the monitors attached to it.
#[derive(Clone, Debug, Default)]
pub struct Adapter {
    pub gdi: String,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// PnP ids (`DISPLAY\X\Y`, upper case) of the attached monitors.
    pub monitors: Vec<String>,
}

/// Join desktop geometry with EDID sizes on the PnP id (ppi.js:169-233).
/// The EDID's own native mode beats the current mode for pixels (ppi.js:204-207).
pub fn join(adapters: &[Adapter], edid: impl Fn(&str) -> Option<EdidSize>) -> Vec<Row> {
    let mut rows = Vec::new();
    for a in adapters {
        for pnp in &a.monitors {
            let e = edid(pnp);
            let mut row = Row {
                x: a.x,
                y: a.y,
                w: a.w as i32,
                h: a.h as i32,
                name: e.as_ref().and_then(|e| e.name.clone()),
                pnp: pnp.clone(),
                gdi: a.gdi.clone(),
                primary: a.primary,
                ..Row::default()
            };
            if let Some(e) = e {
                row.mm_w = Some(e.mm_w);
                row.mm_h = Some(e.mm_h);
                let px_w = if e.px_w > 0 { e.px_w } else { a.w };
                let px_h = if e.px_h > 0 { e.px_h } else { a.h };
                if let Some((p, h, v)) = compute_ppi(px_w, px_h, e.mm_w, e.mm_h) {
                    (row.ppi, row.ppi_h, row.ppi_v) = (Some(p), Some(h), Some(v));
                }
            }
            rows.push(row);
        }
    }
    rows
}

/// Keep only believable panels, keyed by device-pixel origin (buildCache, ppi.js:288-306).
/// A later row with the same origin replaces the earlier one in place (JS `Map.set`).
pub fn build_cache(rows: &[Row]) -> Vec<Entry> {
    let mut next: Vec<Entry> = Vec::new();
    for row in rows {
        let Some(ppi) = row
            .ppi
            .filter(|p| p.is_finite() && (MIN_PPI..=MAX_PPI).contains(p))
        else {
            continue;
        };
        let entry = Entry {
            ppi,
            x: row.x,
            y: row.y,
            w: row.w,
            h: row.h,
            name: row.name.clone(),
            mm_w: row.mm_w.filter(|v| *v != 0.0),
            mm_h: row.mm_h.filter(|v| *v != 0.0),
        };
        match next.iter_mut().find(|e| e.x == row.x && e.y == row.y) {
            Some(slot) => *slot = entry,
            None => next.push(entry),
        }
    }
    next
}

/// Density the layout is authored against (tkinter `TARGET_PPI`). A divisor: lower = bigger widget.
pub const TARGET_PPI: f64 = 84.0;
/// Taste multiplier on the primary monitor (tkinter `WIDGET_SCALE_PRIMARY`).
pub const DEFAULT_BIAS_PRIMARY: f64 = 0.85;
/// Taste multiplier on every other monitor (tkinter `WIDGET_SCALE_SECONDARY`).
pub const DEFAULT_BIAS_SECONDARY: f64 = 1.0;
/// Final zoom clamp.
pub const SCALE_MIN: f64 = 0.5;
pub const SCALE_MAX: f64 = 2.0;
/// Windows' 100% DPI, used when a monitor's real PPI is unknown (`ppi <= 0`).
const FALLBACK_BASE_PPI: f64 = 96.0;

/// Zoom (logical-px multiplier) giving the same PHYSICAL widget size on every monitor.
/// `ppi` = physical density from `Ppi::ppi_for*` (0 = unknown -> `96 * dpi_scale`),
/// `dpi_scale` = OS/gpui scale factor of that monitor, `bias` = taste multiplier.
/// `ppi / TARGET_PPI / dpi_scale * bias`, clamped 0.5..2.0; any NaN/inf/non-positive input -> 1.0.
pub fn target_scale(ppi: f64, dpi_scale: f64, bias: f64) -> f64 {
    if !dpi_scale.is_finite()
        || dpi_scale <= 0.0
        || !bias.is_finite()
        || bias <= 0.0
        || ppi.is_nan()
    {
        return 1.0;
    }
    let ppi = if ppi.is_finite() && ppi > 0.0 {
        ppi
    } else {
        FALLBACK_BASE_PPI * dpi_scale
    };
    let v = ppi / TARGET_PPI / dpi_scale * bias;
    if v.is_finite() {
        v.clamp(SCALE_MIN, SCALE_MAX)
    } else {
        1.0
    }
}

/// Bias for a monitor from env values (`WIDGET_SCALE_PRIMARY` / `_SECONDARY`); bad/missing -> default.
pub fn bias_for(is_primary: bool, env_primary: Option<&str>, env_secondary: Option<&str>) -> f64 {
    let (raw, def) = if is_primary {
        (env_primary, DEFAULT_BIAS_PRIMARY)
    } else {
        (env_secondary, DEFAULT_BIAS_SECONDARY)
    };
    raw.and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(def)
}

/// True when the physical rect's origin is the primary monitor's (primary sits at 0,0 in Windows/X11;
/// `primary_origin` lets callers pass what their display list says). Tolerance = `ORIGIN_TOLERANCE_PX`.
pub fn is_primary(r: DeviceRect, primary_origin: (i32, i32)) -> bool {
    (i64::from(r.x) - i64::from(primary_origin.0)).abs() <= i64::from(ORIGIN_TOLERANCE_PX)
        && (i64::from(r.y) - i64::from(primary_origin.1)).abs() <= i64::from(ORIGIN_TOLERANCE_PX)
}

/// Exact origin, then origin within ±2 px, then a UNIQUE size match, else 0 (ppi.js:544-580).
/// Two same-size panels stay ambiguous: a guess can be 1.64x wrong.
pub fn lookup(cache: &[Entry], r: DeviceRect) -> f64 {
    let near =
        |a: i32, b: i32| (i64::from(a) - i64::from(b)).abs() <= i64::from(ORIGIN_TOLERANCE_PX);
    if let Some(e) = cache.iter().find(|e| e.x == r.x && e.y == r.y) {
        return e.ppi;
    }
    if let Some(e) = cache.iter().find(|e| near(e.x, r.x) && near(e.y, r.y)) {
        return e.ppi;
    }
    if r.w > 0 && r.h > 0 {
        let mut hits = cache.iter().filter(|e| near(e.w, r.w) && near(e.h, r.h));
        if let (Some(e), None) = (hits.next(), hits.next()) {
            return e.ppi;
        }
    }
    0.0
}

/// `(what, message)` of a probe that could not find out.
pub type ProbeFailure = (&'static str, String);
/// `Ok(rows)` = the probe looked (empty is a real answer); `Err` = it could not find out.
pub type ProbeResult = Result<Vec<Row>, ProbeFailure>;

#[derive(Default)]
struct State {
    cache: Vec<Entry>,
    probing: bool,
    queued: bool,
    probes: u64,
    warning: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    idle: Condvar,
    probe: Box<dyn Fn() -> ProbeResult + Send + Sync>,
    timeout: Duration,
    debounce: Duration,
    settle_tx: Mutex<Option<mpsc::Sender<()>>>,
    watching: AtomicBool,
}

/// One line of noise per instance, however often the probe fails (complainOnce, ppi.js:58-67).
fn complain(s: &mut State, what: &str, msg: &str) {
    if s.warning.is_some() {
        return;
    }
    let line = format!(
        "[ppi] physical panel size unavailable ({what}): {msg} -- falling back to scaleFactor"
    );
    log::warn!("{line}");
    s.warning = Some(line);
}

/// The PPI service: cache + coalesced refresh + debounced hotplug. Cheap to clone.
#[derive(Clone)]
pub struct Ppi(Arc<Shared>);

impl Ppi {
    /// A service over any probe. Nothing runs until [`Ppi::start`] / [`Ppi::refresh`].
    pub fn with_probe(
        probe: impl Fn() -> ProbeResult + Send + Sync + 'static,
        timeout: Duration,
        debounce: Duration,
    ) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::new(State::default()),
            idle: Condvar::new(),
            probe: Box::new(probe),
            timeout,
            debounce,
            settle_tx: Mutex::new(None),
            watching: AtomicBool::new(false),
        }))
    }

    /// The real native probe with the source's timeout and debounce.
    pub fn native() -> Self {
        Self::with_probe(native_probe, PROBE_TIMEOUT, RESUBSCRIBE_DELAY)
    }

    /// Probe once and subscribe to display changes (load-time behaviour, ppi.js:590-599).
    /// Cannot fail.
    pub fn start(&self) {
        self.refresh();
        self.watch_display_changes();
    }

    /// Real PPI of the panel at this device rect, or 0 when unknown. Pure cache read.
    pub fn ppi_for(&self, rect: DeviceRect) -> f64 {
        lookup(&self.0.state.lock().cache, rect)
    }

    /// [`Ppi::ppi_for`] over DIP bounds × scale factor (the no-exact-rect fallback).
    pub fn ppi_for_dip(&self, x: f64, y: f64, w: f64, h: f64, scale: f64) -> f64 {
        DeviceRect::from_dip(x, y, w, h, scale).map_or(0.0, |r| self.ppi_for(r))
    }

    /// Copies of everything the cache knows (diagnostics). ppi.js:583-585
    pub fn snapshot(&self) -> Vec<Entry> {
        self.0.state.lock().cache.clone()
    }

    /// Re-probe in the background. Overlapping calls collapse into one trailing re-probe
    /// (ppi.js:417-439). Never blocks, never panics.
    pub fn refresh(&self) {
        {
            let mut s = self.0.state.lock();
            if s.probing {
                s.queued = true;
                return;
            }
            s.probing = true;
        }
        let me = self.clone();
        if let Err(e) = thread::Builder::new()
            .name("nw-ppi-refresh".into())
            .spawn(move || me.probe_loop())
        {
            let mut s = self.0.state.lock();
            s.probing = false;
            complain(&mut s, "spawn", &e.to_string());
            self.0.idle.notify_all();
        }
    }

    fn probe_loop(&self) {
        loop {
            let result = self.run_probe();
            let mut s = self.0.state.lock();
            match result {
                // Empty is a current answer ("nothing here"): it replaces the cache.
                // ppi.js:382-403
                Ok(rows) => {
                    let built = build_cache(&rows);
                    if built.is_empty() {
                        let msg = format!(
                            "probe returned {} display(s), none with sane EDID",
                            rows.len()
                        );
                        complain(&mut s, "no usable EDID", &msg);
                    }
                    s.cache = built;
                }
                // A failure keeps the last good cache. ppi.js:424-429
                Err((what, msg)) => complain(&mut s, what, &msg),
            }
            if s.queued {
                s.queued = false;
                continue;
            }
            s.probing = false;
            self.0.idle.notify_all();
            return;
        }
    }

    /// Run the probe on its own thread under the watchdog (runProbe, ppi.js:322-409).
    /// Late output from an abandoned probe goes to a dropped receiver and is ignored.
    // ponytail: a hung native probe thread cannot be killed, only abandoned; fine while
    // Win32 enumeration is the only probe.
    fn run_probe(&self) -> ProbeResult {
        self.0.state.lock().probes += 1;
        let (tx, rx) = mpsc::channel();
        let sh = Arc::clone(&self.0);
        let spawned = thread::Builder::new()
            .name("nw-ppi-probe".into())
            .spawn(move || {
                let _ = tx.send((sh.probe)());
            });
        if let Err(e) = spawned {
            return Err(("spawn", e.to_string()));
        }
        match rx.recv_timeout(self.0.timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => Err((
                "timeout",
                format!("probe exceeded {}ms", self.0.timeout.as_millis()),
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(("probe", "probe thread died".into())),
        }
    }

    /// Debounced refresh for display events: a storm costs one probe once things settle
    /// (refreshSoon, ppi.js:465-478).
    pub fn refresh_soon(&self) {
        let mut tx = self.0.settle_tx.lock();
        if tx.is_none() {
            let (t, rx) = mpsc::channel();
            let me = self.clone();
            match thread::Builder::new()
                .name("nw-ppi-settle".into())
                .spawn(move || me.settle_loop(rx))
            {
                Ok(_) => *tx = Some(t),
                Err(e) => {
                    complain(&mut self.0.state.lock(), "schedule", &e.to_string());
                    return;
                }
            }
        }
        if let Some(t) = tx.as_ref() {
            let _ = t.send(());
        }
    }

    // ponytail: the settle thread holds a clone of the service, so it lives for the process;
    // fine for the one app-wide instance.
    fn settle_loop(&self, rx: mpsc::Receiver<()>) {
        while rx.recv().is_ok() {
            loop {
                match rx.recv_timeout(self.0.debounce) {
                    Ok(()) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            self.refresh();
        }
    }

    /// Subscribe to display changes (hidden top-level window receiving `WM_DISPLAYCHANGE`,
    /// the event behind Electron's display-added/removed/metrics-changed; ppi.js:491-535).
    /// Idempotent; `false` off Windows or when the window could not be created.
    pub fn watch_display_changes(&self) -> bool {
        if self.0.watching.swap(true, Ordering::SeqCst) {
            return true;
        }
        #[cfg(windows)]
        {
            match win::watch(self.clone()) {
                Ok(()) => return true,
                Err(msg) => complain(&mut self.0.state.lock(), "watch", &msg),
            }
        }
        self.0.watching.store(false, Ordering::SeqCst);
        false
    }

    /// Block until no probe is running or queued; `true` when idle. Tests and diagnostics.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut s = self.0.state.lock();
        while s.probing {
            if self.0.idle.wait_until(&mut s, deadline).timed_out() {
                break;
            }
        }
        !s.probing
    }

    /// How many probes have been started.
    pub fn probe_count(&self) -> u64 {
        self.0.state.lock().probes
    }

    /// The single warning logged so far, if any.
    pub fn first_warning(&self) -> Option<String> {
        self.0.state.lock().warning.clone()
    }
}

/// The native Win32 probe (Windows) or "no probe here" (elsewhere, ppi.js:324-328).
pub fn native_probe() -> ProbeResult {
    #[cfg(windows)]
    {
        win::probe()
    }
    #[cfg(target_os = "linux")]
    {
        linux::probe()
    }
    #[cfg(target_os = "macos")]
    {
        mac::probe()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Err((
            "platform",
            format!("{} has no EDID probe", std::env::consts::OS),
        ))
    }
}

/// `GetMessageW` returns 0 on WM_QUIT and -1 on error; only >0 is a message (B13 #4).
#[cfg_attr(not(windows), allow(dead_code))]
fn pump_continues(r: i32) -> bool {
    r > 0
}

/// `DEVMODEW.dmPosition` is only valid when `DM_POSITION` (0x20) is set in `dmFields`;
/// otherwise fall back to the origin (B13 #5).
#[cfg_attr(not(windows), allow(dead_code))]
fn dm_position(fields: u32, x: i32, y: i32) -> (i32, i32) {
    const DM_POSITION: u32 = 0x0000_0020;
    if fields & DM_POSITION != 0 {
        (x, y)
    } else {
        (0, 0)
    }
}

/// Run `f` at most once per cell; later callers get the first outcome (B13 #6).
#[cfg_attr(not(windows), allow(dead_code))]
fn once_result(
    cell: &std::sync::OnceLock<Result<(), String>>,
    f: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    cell.get_or_init(f).clone()
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;

#[cfg(windows)]
mod win {
    use super::{Adapter, Ppi, ProbeResult, join, parse_edid, pnp_from_interface};
    use super::{dm_position, once_result, pump_continues};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::{OnceLock, mpsc};
    use std::time::Duration;
    use windows::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW,
        ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, EDD_GET_DEVICE_INTERFACE_NAME,
        GetMessageW, MSG, RegisterClassW, WM_DISPLAYCHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    fn wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// Raw EDID of one monitor instance, read-only.
    fn read_edid(pnp: &str) -> Option<Vec<u8>> {
        let key = HSTRING::from(format!(
            "SYSTEM\\CurrentControlSet\\Enum\\{pnp}\\Device Parameters"
        ));
        let mut buf = vec![0u8; 4096];
        let mut len = buf.len() as u32;
        // SAFETY: buf is valid for `len` bytes; RegGetValueW writes at most `len` and updates it.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &key,
                w!("EDID"),
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        if rc.is_err() {
            return None;
        }
        buf.truncate(len as usize);
        Some(buf)
    }

    /// Enumerate active displays + their monitors, read each EDID, join (ppi.js:115-233).
    pub(super) fn probe() -> ProbeResult {
        // Per-monitor DPI awareness BEFORE any measurement, or Windows virtualises the
        // coordinates (ppi.js:115-119). Per-thread; this runs on the dedicated probe thread.
        // SAFETY: plain Win32 call with a predefined context constant.
        unsafe {
            if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                .0
                .is_null()
            {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            }
        }
        let mut adapters = Vec::new();
        for i in 0.. {
            let mut a = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: `a` is a correctly sized, cb-initialised DISPLAY_DEVICEW.
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut a, 0) }.as_bool() {
                break;
            }
            if (a.StateFlags & DISPLAY_DEVICE_ACTIVE).0 == 0 {
                continue;
            }
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            // SAFETY: DeviceName is NUL-terminated by the API; dm is sized via dmSize.
            if !unsafe {
                EnumDisplaySettingsW(
                    PCWSTR(a.DeviceName.as_ptr()),
                    ENUM_CURRENT_SETTINGS,
                    &mut dm,
                )
            }
            .as_bool()
            {
                continue;
            }
            // SAFETY: for display devices the union holds the POINTL position arm.
            let pos = unsafe { dm.Anonymous1.Anonymous2.dmPosition };
            let (px, py) = dm_position(dm.dmFields.0, pos.x, pos.y);
            let mut monitors = Vec::new();
            for j in 0.. {
                let mut m = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                // SAFETY: as above; the adapter name is a valid NUL-terminated buffer.
                let ok = unsafe {
                    EnumDisplayDevicesW(
                        PCWSTR(a.DeviceName.as_ptr()),
                        j,
                        &mut m,
                        EDD_GET_DEVICE_INTERFACE_NAME,
                    )
                };
                if !ok.as_bool() {
                    break;
                }
                monitors.extend(pnp_from_interface(&wide(&m.DeviceID)));
            }
            adapters.push(Adapter {
                gdi: wide(&a.DeviceName),
                primary: (a.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE).0 != 0,
                x: px,
                y: py,
                w: dm.dmPelsWidth,
                h: dm.dmPelsHeight,
                monitors,
            });
        }
        let edid: HashMap<String, _> = adapters
            .iter()
            .flat_map(|a| a.monitors.iter())
            .filter_map(|p| Some((p.clone(), parse_edid(&read_edid(p)?)?)))
            .collect();
        Ok(join(&adapters, |p| edid.get(p).cloned()))
    }

    thread_local! {
        static TARGET: RefCell<Option<Ppi>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_DISPLAYCHANGE {
            TARGET.with(|t| {
                if let Some(p) = t.borrow().as_ref() {
                    p.refresh_soon();
                }
            });
        }
        // SAFETY: default handling for our own window.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// Hidden (never shown) top-level window on its own thread: WM_DISPLAYCHANGE is
    /// broadcast to top-level windows only, so a message-only window would miss it.
    pub(super) fn watch(ppi: Ppi) -> Result<(), String> {
        // Process-wide: one hidden window + thread, ever (B13 #6).
        static WATCHER: OnceLock<Result<(), String>> = OnceLock::new();
        once_result(&WATCHER, || spawn_watch(ppi))
    }

    fn spawn_watch(ppi: Ppi) -> Result<(), String> {
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let spawned = std::thread::Builder::new()
            .name("nw-ppi-watch".into())
            .spawn(move || {
                TARGET.with(|t| *t.borrow_mut() = Some(ppi));
                // SAFETY: standard class registration + window creation on this thread; the
                // class may already exist (second instance), which CreateWindowExW tolerates.
                let hwnd = unsafe {
                    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
                    let class = w!("NwPpiDisplayWatch");
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(wndproc),
                        hInstance: hinst,
                        lpszClassName: class,
                        ..Default::default()
                    };
                    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                        let _ = tx.send(Err(format!("RegisterClassW: {:?}", GetLastError())));
                        return;
                    }
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        class,
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        Some(hinst),
                        None,
                    )
                };
                if let Err(e) = hwnd {
                    let _ = tx.send(Err(e.to_string()));
                    return;
                }
                let _ = tx.send(Ok(()));
                let mut msg = MSG::default();
                // SAFETY: standard message pump for this thread's window.
                unsafe {
                    while pump_continues(GetMessageW(&mut msg, None, 0, 0).0) {
                        DispatchMessageW(&msg);
                    }
                }
            });
        if let Err(e) = spawned {
            return Err(e.to_string());
        }
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests;
