//! nw-netcut: the network kill-switch. Cut or restore every physical NIC
//! behind ONE UAC prompt per toggle, persist what was cut, and report the
//! `netstate` the UI draws.
//!
//! Port of core.py:2439-2592 (NET_STATE_FILE, NET_SKIP, `_ps`, `_ps_elevated`,
//! `_psq`, `net_adapters`, `_net_state_save/_load`, `net_cut`, `net_restore`,
//! `net_is_down`) and sidecar.py:814-841 (`net_state_push`, `net_adopt`,
//! `net_toggle`) WITHOUT the sidecar.py:834 bug: `net_toggle` tested the
//! `(ok, msg)` tuple for truthiness, so `net_up` flipped even on "needs admin"
//! or "cut failed". Here `up` follows the real outcome.
//!
//! Every PowerShell payload is built by a pure function (tested below). All
//! process launching sits behind [`Powershell`], so tests never elevate,
//! never spawn, and never touch a real adapter.

use base64::Engine as _;
use nw_core::Config;
use parking_lot::Mutex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::WinPowershell;
pub mod unix;
#[cfg(unix)]
pub use unix::SysRunner;
pub use unix::{CmdRunner, Platform, UnixNetCut};

// ---------------------------------------------------------------- config

/// core.py:2448-2451 default for `NET_SKIP`.
pub const NET_SKIP_DEFAULT: &str = "hyper-v;vmware;virtualbox;openvpn;tap-windows;wintun;bluetooth;loopback;wan miniport;teredo;vethernet;vpn;wireguard;tailscale;zerotier;anyconnect;fortinet;nordlynx";
/// core.py:2440 default file name under the home dir.
pub const NET_STATE_FILE_NAME: &str = ".ipbar_net_state.json";
/// core.py:2455 `_ps` timeout.
pub const PS_TIMEOUT: Duration = Duration::from_secs(25);
/// core.py:2466 `_ps_elevated` timeout.
pub const ELEVATED_TIMEOUT: Duration = Duration::from_secs(120);

/// core.py:2448-2451: `NET_SKIP` split on `;`, trimmed, lowercased, empties dropped.
pub fn net_skip(cfg: &Config) -> Vec<String> {
    cfg.str("NET_SKIP", NET_SKIP_DEFAULT)
        .split(';')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// core.py:2439-2440: `NET_STATE_FILE`, expanded, default `~/.ipbar_net_state.json`.
/// Same default file as the Python build, so NICs cut by the old widget can be
/// restored by this one (F8 §migration "critical").
pub fn state_file(cfg: &Config) -> PathBuf {
    let default = cfg.home().join(NET_STATE_FILE_NAME);
    PathBuf::from(cfg.expand(&cfg.str("NET_STATE_FILE", &default.to_string_lossy())))
}

// ---------------------------------------------------------------- PowerShell payloads (pure)

/// PowerShell single-quote characters. PS 5.1 treats the typographic quotes
/// U+2018..U+201B exactly like `'` (verified on this host: `'x’’y'` → `x’y`),
/// so all five are doubled. core.py:2505 `_psq` doubled only `'` — a name
/// such as `Shawn’s Wi-Fi` broke its script (listed under Bugs).
const PS_SQUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];
/// Wildcard metacharacters of `-Name` on the NetAdapter cmdlets (and the
/// backtick that escapes them).
const PS_WILDCARDS: [char; 5] = ['`', '*', '?', '[', ']'];

/// Adapter name as a single-quoted PowerShell literal for `-Name`, matching
/// that adapter only. Port of core.py:2505-2507 `_psq` plus two fixes: all PS
/// quote characters are doubled, and wildcard metacharacters are backtick
/// escaped because `-Name` is a wildcard pattern (verified: `Ethernet*`
/// matched two adapters, `Ethernet [2]` matched none).
pub fn ps_name_literal(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('\'');
    for c in name.chars() {
        if PS_WILDCARDS.contains(&c) {
            out.push('`');
            out.push(c);
        } else if PS_SQUOTES.contains(&c) {
            out.push(c);
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// core.py:2512-2514 adapter listing. Same filter (`-not $_.Virtual`), but the
/// rows travel as UTF-8 JSON instead of `name|status|desc` over the console
/// code page: Python decoded OEM output with the ANSI code page (mangling
/// non-ASCII names), and a `|` in a name shifted the columns.
pub const LIST_SCRIPT: &str = "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
ConvertTo-Json -Compress -InputObject @(Get-NetAdapter | Where-Object { -not $_.Virtual } | \
ForEach-Object { [pscustomobject]@{ n = [string]$_.Name; s = [string]$_.Status; d = [string]$_.InterfaceDescription } })";

/// core.py:2549-2551: `$ErrorActionPreference='Stop'; Disable-NetAdapter -Name '<n>' -Confirm:$false; …`
pub fn cut_script(names: &[String]) -> String {
    let body: Vec<String> = names
        .iter()
        .map(|n| {
            format!(
                "Disable-NetAdapter -Name {} -Confirm:$false",
                ps_name_literal(n)
            )
        })
        .collect();
    format!("$ErrorActionPreference='Stop'; {}", body.join("; "))
}

/// core.py:2571-2581: enable each name, then clear any `netsh wlan set
/// autoconfig enabled=no` block on every present adapter (no-op on wired ones).
/// The netsh argument is built inside PowerShell from `$_.Name`, so adapter
/// names never pass through Rust-side quoting there.
pub fn restore_script(names: &[String]) -> String {
    let body: Vec<String> = names
        .iter()
        .map(|n| {
            format!(
                "Enable-NetAdapter -Name {} -Confirm:$false",
                ps_name_literal(n)
            )
        })
        .collect();
    format!(
        "$ErrorActionPreference='Continue'; {}; Get-NetAdapter | Where-Object {{ $_.Status -ne 'Not Present' }} | \
ForEach-Object {{ netsh wlan set autoconfig enabled=yes interface=\"$($_.Name)\" 2>$null | Out-Null }}",
        body.join("; ")
    )
}

/// `-EncodedCommand` payload: UTF-16LE, standard base64 (core.py:2487).
pub fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Command line handed to `powershell.exe` (elevated and plain alike).
/// Only `[A-Za-z0-9+/=-]` and spaces: nothing for CommandLineToArgvW to mangle.
pub fn powershell_args(script: &str) -> String {
    format!(
        "-NoProfile -NonInteractive -EncodedCommand {}",
        encode_command(script)
    )
}

// ---------------------------------------------------------------- runner trait

/// Result of one elevated run (core.py:2466-2502 `_ps_elevated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevated {
    /// Child ran; its exit code. `-1` = no code (timeout / unreadable), as Python.
    Exit(i32),
    /// UAC declined (`ERROR_CANCELLED` 1223) — Python's `"cancelled"`.
    Cancelled,
    /// Launch failed for another Win32 reason. Python's outer `catch` mapped
    /// every Start-Process failure to `"cancelled"`; callers keep that mapping.
    LaunchFailed(u32),
}

/// PowerShell launcher. The real one is [`WinPowershell`]; tests fake it.
pub trait Powershell: Send + Sync {
    /// core.py:2453-2463 `_ps`: no window, returns `(rc, trimmed stdout)`,
    /// `(-1, "")` on any failure or timeout.
    fn run(&self, script: &str, timeout: Duration) -> (i32, String);
    /// core.py:2466 `_ps_elevated`: one UAC prompt, wait, exit code.
    fn run_elevated(&self, script: &str, timeout: Duration) -> Elevated;
}

// ---------------------------------------------------------------- adapters

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub status: String,
}

impl Adapter {
    fn disabled(&self) -> bool {
        self.status.to_lowercase() == "disabled"
    }
}

/// core.py:2516-2526 row filter: drop empty names, status `not present`, and
/// any description containing a `skip` substring (case-insensitive).
/// Accepts a JSON array (or a lone object) of `{n, s, d}`; junk → empty.
pub fn parse_adapters(json: &str, skip: &[String]) -> Vec<Adapter> {
    let rows = match serde_json::from_str::<serde_json::Value>(json.trim()) {
        Ok(serde_json::Value::Array(a)) => a,
        Ok(o @ serde_json::Value::Object(_)) => vec![o],
        _ => return Vec::new(),
    };
    let field = |r: &serde_json::Value, k: &str| {
        r.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
    };
    rows.iter()
        .filter_map(|r| {
            let (name, status, desc) = (field(r, "n")?, field(r, "s")?, field(r, "d")?);
            if name.is_empty() || status.to_lowercase() == "not present" {
                return None;
            }
            let d = desc.to_lowercase();
            if skip.iter().any(|s| d.contains(s.as_str())) {
                return None;
            }
            Some(Adapter { name, status })
        })
        .collect()
}

// ---------------------------------------------------------------- state file

#[derive(Serialize)]
struct StateDoc<'a> {
    cut: &'a [String],
    at: f64,
}

/// core.py:2529-2533: atomic `{"cut": [...], "at": epoch}`, errors swallowed (logged).
pub fn save_state(path: &Path, names: &[String], at: f64) {
    if let Err(e) = nw_core::atomic_write_json(path, &StateDoc { cut: names, at }) {
        log::warn!("net state save failed: {e}");
    }
}

/// core.py:2536-2541: the `cut` list, `[]` on any problem. Non-string items
/// are skipped (Python would have passed them on and failed later).
pub fn load_state(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    v.get("cut")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- cut / restore

/// `(ok, message)` of core.py `net_cut` / `net_restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ok: bool,
    pub msg: &'static str,
}

pub(crate) const fn outcome(ok: bool, msg: &'static str) -> Outcome {
    Outcome { ok, msg }
}

/// What [`NetSwitch`] needs from a kill-switch: Windows [`NetCut`] or Unix
/// [`UnixNetCut`].
pub trait NetBackend {
    fn cut(&self) -> Outcome;
    fn restore(&self) -> Outcome;
    fn is_down(&self) -> bool;
}

impl<P: Powershell> NetBackend for NetCut<P> {
    fn cut(&self) -> Outcome {
        NetCut::cut(self)
    }
    fn restore(&self) -> Outcome {
        NetCut::restore(self)
    }
    fn is_down(&self) -> bool {
        NetCut::is_down(self)
    }
}

pub struct NetCut<P: Powershell> {
    pub ps: P,
    pub state_file: PathBuf,
    pub skip: Vec<String>,
}

impl<P: Powershell> NetCut<P> {
    pub fn from_config(cfg: &Config, ps: P) -> Self {
        Self {
            ps,
            state_file: state_file(cfg),
            skip: net_skip(cfg),
        }
    }

    /// core.py:2510 `net_adapters`.
    pub fn adapters(&self) -> Vec<Adapter> {
        let (_rc, out) = self.ps.run(LIST_SCRIPT, PS_TIMEOUT);
        parse_adapters(&out, &self.skip)
    }

    /// core.py:2544-2559 `net_cut`.
    pub fn cut(&self) -> Outcome {
        let live: Vec<String> = self
            .adapters()
            .into_iter()
            .filter(|a| !a.disabled())
            .map(|a| a.name)
            .collect();
        if live.is_empty() {
            return outcome(true, "already down");
        }
        match self.ps.run_elevated(&cut_script(&live), ELEVATED_TIMEOUT) {
            Elevated::Cancelled | Elevated::LaunchFailed(_) => outcome(false, "needs admin"),
            Elevated::Exit(0) => {
                // Record what was taken down so restore puts back exactly that
                // set, even across a widget restart.
                save_state(&self.state_file, &live, nw_core::now_epoch());
                outcome(true, "down")
            }
            Elevated::Exit(_) => outcome(false, "cut failed"),
        }
    }

    /// core.py:2562-2586 `net_restore`. Only a refused prompt fails: the
    /// script runs with `ErrorActionPreference='Continue'`, so any exit code
    /// counts as "up" (Python behaviour, kept).
    pub fn restore(&self) -> Outcome {
        let mut names = load_state(&self.state_file);
        let ads = self.adapters();
        for a in &ads {
            if a.disabled() && !names.contains(&a.name) {
                names.push(a.name.clone());
            }
        }
        if names.is_empty() {
            names = ads.into_iter().map(|a| a.name).collect();
        }
        if names.is_empty() {
            return outcome(false, "no adapters");
        }
        match self
            .ps
            .run_elevated(&restore_script(&names), ELEVATED_TIMEOUT)
        {
            Elevated::Cancelled | Elevated::LaunchFailed(_) => outcome(false, "needs admin"),
            Elevated::Exit(_) => {
                save_state(&self.state_file, &[], nw_core::now_epoch());
                outcome(true, "up")
            }
        }
    }

    /// core.py:2589-2592: true iff ≥1 physical NIC and all are disabled.
    pub fn is_down(&self) -> bool {
        let ads = self.adapters();
        !ads.is_empty() && ads.iter().all(Adapter::disabled)
    }
}

// ---------------------------------------------------------------- netstate (sidecar)

/// `netstate` payload (sidecar.py:815).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NetState {
    pub up: bool,
    pub busy: bool,
}

impl NetState {
    /// sidecar.py:107-110 + :815 `emit("netstate", up=, busy=)` line shape.
    pub fn message(&self) -> serde_json::Value {
        serde_json::json!({ "up": self.up, "busy": self.busy, "t": "netstate" })
    }
}

/// Toggle state machine (sidecar.py:129-130 initial `net_up=True, net_busy=False`).
pub struct NetSwitch {
    state: Mutex<NetState>,
}

impl Default for NetSwitch {
    fn default() -> Self {
        Self {
            state: Mutex::new(NetState {
                up: true,
                busy: false,
            }),
        }
    }
}

impl NetSwitch {
    pub fn state(&self) -> NetState {
        *self.state.lock()
    }

    /// sidecar.py:818-823 `net_adopt` (startup): up = not every NIC disabled.
    /// A failed listing reads as "up", as Python's exception path did.
    /// Returns the state to emit.
    pub fn adopt<B: NetBackend>(&self, nc: &B) -> NetState {
        let up = !NetBackend::is_down(nc);
        let mut s = self.state.lock();
        s.up = up;
        *s
    }

    /// sidecar.py:826-841 `net_toggle`. No-op (`None`) while a toggle runs.
    /// `emit` receives the busy state, then the final state. `up` flips only
    /// when the core call really succeeded (fix for sidecar.py:834). The
    /// caller must trigger an immediate refresh afterwards (`_refresh_now.set()`,
    /// sidecar.py:841).
    pub fn toggle<B: NetBackend>(&self, nc: &B, mut emit: impl FnMut(NetState)) -> Option<Outcome> {
        let was_up = {
            let mut s = self.state.lock();
            if s.busy {
                return None;
            }
            s.busy = true;
            s.up
        };
        emit(NetState {
            up: was_up,
            busy: true,
        });
        let res = if was_up {
            NetBackend::cut(nc)
        } else {
            NetBackend::restore(nc)
        };
        let done = {
            let mut s = self.state.lock();
            if res.ok {
                s.up = !was_up;
            }
            s.busy = false;
            *s
        };
        emit(done);
        Some(res)
    }
}

// ---------------------------------------------------------------- non-Windows stub

/// Non-Windows stand-in: nothing runs, nothing elevates.
#[cfg(not(windows))]
#[derive(Debug, Default, Clone, Copy)]
pub struct WinPowershell {
    // Private so callers build it with `default()` on every OS, like the Windows one.
    _private: (),
}
#[cfg(not(windows))]
impl Powershell for WinPowershell {
    fn run(&self, _script: &str, _timeout: Duration) -> (i32, String) {
        (-1, String::new())
    }
    fn run_elevated(&self, _script: &str, _timeout: Duration) -> Elevated {
        Elevated::LaunchFailed(50) // ERROR_NOT_SUPPORTED
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod unix_tests;
