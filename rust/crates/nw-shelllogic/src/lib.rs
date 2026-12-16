//! nw-shelllogic: the pure half of the Electron main process (app/electron/
//! main.js, fsgate.js, daylog.js) plus the renderer click-through hit test
//! (app/src/passThrough.js). No Win32 and no windows here: every function
//! takes plain rects (physical px) and returns a decision the app shell
//! carries out.

pub mod cmd;
pub mod daylog;
pub mod fsgate;
pub mod geometry;
pub mod passthrough;
pub mod position;
pub mod shell;
pub mod validate;

/// Timings the shell owns (F4 §11). Kept here so the app shell does not
/// re-type them.
pub mod timing {
    /// Move-event coalescing window (main.js:684).
    pub const MOVE_COALESCE_MS: u64 = 16;
    /// Frost comes back once a hand-drag has been still this long (main.js:713-719).
    pub const MOVE_IDLE_MS: u64 = 140;
    /// Win+D minimise self-heal delay (main.js:161-166).
    pub const MINIMIZE_HEAL_MS: u64 = 300;
    /// Resize dead-band check delay (main.js:1562).
    pub const RESIZE_CHECK_MS: u64 = 400;
    /// Display-change debounce before `relocate` (main.js:1739).
    pub const RELOCATE_DEBOUNCE_MS: u64 = 800;
    /// Life tick: day-log check + fullscreen silence watchdog (main.js:1848-1851).
    pub const LIFE_TICK_MS: u64 = 3000;
    /// No `fg` report for this long while hidden forces a show (main.js:1768, 1850).
    pub const FG_SILENCE_MS: u64 = 6000;
    /// Sidecar kill grace after `quit` (main.js:1876).
    pub const SIDECAR_KILL_GRACE_MS: u64 = 250;
}

/// `NET_WATCH_FULLSCREEN_HIDE !== '0'` (main.js:1767). Read through `Config`
/// (`.env` first, then process env) — Electron read process env only.
pub fn fullscreen_hide_enabled(cfg: &nw_core::Config) -> bool {
    cfg.get("NET_WATCH_FULLSCREEN_HIDE").as_deref() != Some("0")
}

/// Watchdog of main.js:1850: hidden for full screen and the foreground
/// reporter has been silent longer than `FG_SILENCE_MS` → show again.
pub fn fg_silence_expired(fs_hidden: bool, now_ms: i64, fg_last_at_ms: i64) -> bool {
    fs_hidden && now_ms - fg_last_at_ms > timing::FG_SILENCE_MS as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(env: &[(&str, &str)]) -> nw_core::Config {
        nw_core::Config::from_maps(
            HashMap::new(),
            env.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    #[test]
    fn fullscreen_hide_switch() {
        assert!(fullscreen_hide_enabled(&cfg(&[])));
        assert!(!fullscreen_hide_enabled(&cfg(&[(
            "NET_WATCH_FULLSCREEN_HIDE",
            "0"
        )])));
        assert!(fullscreen_hide_enabled(&cfg(&[(
            "NET_WATCH_FULLSCREEN_HIDE",
            "false"
        )])));
    }

    #[test]
    fn fg_silence_watchdog() {
        assert!(!fg_silence_expired(true, 6000, 0));
        assert!(fg_silence_expired(true, 6001, 0));
        assert!(!fg_silence_expired(false, 60_000, 0));
    }
}
