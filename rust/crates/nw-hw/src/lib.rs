//! nw-hw: hardware metrics (CPU / RAM / GPU) and the Windows timezone id.
//!
//! Ports `core.hw` (core.py:2376-2385), `core.get_tz` (core.py:2432-2437),
//! sidecar `hw_loop` (sidecar.py:288-305) and `tz_once` (sidecar.py:310-316).
//! The TZ→country table and the suspect set (core.py:179-194) are owned by
//! `nw-geo`; this crate takes them as closures so it never depends on it.

use serde::Serialize;
use std::collections::VecDeque;
use std::time::Duration;

/// sidecar.py:299 — each history series keeps at most 40 samples.
pub const HIST_LEN: usize = 40;
/// Wave 6 (was sidecar.py:304 `_STOP.wait(2)`): sample every 500 ms.
pub const HW_INTERVAL: Duration = Duration::from_millis(500);
/// `-lms` value of the persistent nvidia-smi child (same as [`HW_INTERVAL`]).
pub const GPU_STREAM_MS: &str = "500";
/// core.py:2382 — nvidia-smi `timeout=3`.
pub const GPU_TIMEOUT: Duration = Duration::from_secs(3);
/// core.py:2379 — fallback text when the GPU cannot be read.
pub const GPU_NA: &str = "N/A";
/// core.py:2381 — exact nvidia-smi argv.
pub const NVIDIA_SMI_ARGS: [&str; 2] = [
    "--query-gpu=utilization.gpu",
    "--format=csv,noheader,nounits",
];

/// psutil rounds both percents to one decimal (psutil `_common.usage_percent`).
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// ---------------------------------------------------------------- CPU / RAM

/// Source of CPU and RAM percents (real: sysinfo; tests: fake).
pub trait CpuRam {
    /// psutil `cpu_percent(interval=None)`: system-wide busy % since the
    /// previous call; the FIRST call returns 0.0.
    fn cpu_percent(&mut self) -> f64;
    /// psutil `virtual_memory().percent`: (total - available) / total.
    fn ram_percent(&mut self) -> f64;
}

/// psutil first-sample rule (core.py:2377): the first call only primes the
/// counters and returns 0.0; later calls return the rounded delta usage.
pub fn cpu_sample(primed: &mut bool, raw: f64) -> f64 {
    if !*primed {
        *primed = true;
        return 0.0;
    }
    if raw.is_finite() {
        round1(raw.clamp(0.0, 100.0))
    } else {
        0.0
    }
}

/// RAM percent from byte counts; 0.0 when total is 0 (psutil returns 0.0).
pub fn ram_percent_of(total: u64, available: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let used = total.saturating_sub(available) as f64;
    round1(used / total as f64 * 100.0)
}

/// Real CPU/RAM via sysinfo. `System::new()` is fallible in sysinfo 0.40;
/// on failure every read returns 0.0 (Python's hw_loop would emit an error
/// and keep looping; a steady 0 keeps the UI alive instead).
pub struct SysCpuRam {
    sys: Option<sysinfo::System>,
    primed: bool,
}

impl Default for SysCpuRam {
    fn default() -> Self {
        Self::new()
    }
}

impl SysCpuRam {
    pub fn new() -> Self {
        Self {
            sys: sysinfo::System::new().ok(),
            primed: false,
        }
    }
}

impl CpuRam for SysCpuRam {
    fn cpu_percent(&mut self) -> f64 {
        let Some(sys) = self.sys.as_mut() else {
            return 0.0;
        };
        sys.refresh_cpu_usage();
        let raw = f64::from(sys.global_cpu_usage());
        cpu_sample(&mut self.primed, raw)
    }
    fn ram_percent(&mut self) -> f64 {
        let Some(sys) = self.sys.as_mut() else {
            return 0.0;
        };
        sys.refresh_memory();
        ram_percent_of(sys.total_memory(), sys.available_memory())
    }
}

// ---------------------------------------------------------------- GPU

/// Result of running the GPU query command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuOutput {
    pub success: bool,
    pub stdout: String,
}

/// GPU query seam: real impl spawns nvidia-smi; tests fake it.
/// `None` = could not run (missing exe, timeout, spawn error).
pub trait GpuQuery {
    fn query(&self) -> Option<GpuOutput>;
}

/// core.py:2383: rc 0 → `<first line stripped>%`, otherwise `"N/A"`.
/// Deviation (listed in report): an empty first line gives `"N/A"`, not `"%"`.
pub fn gpu_raw(out: Option<&GpuOutput>) -> String {
    match out {
        Some(o) if o.success => {
            let first = o.stdout.trim().lines().next().unwrap_or("").trim();
            if first.is_empty() {
                GPU_NA.to_string()
            } else {
                format!("{first}%")
            }
        }
        _ => GPU_NA.to_string(),
    }
}

/// sidecar.py:293-296: `float(gpu.replace("%","").strip())`, else `None`.
/// Deviation: non-finite values (`nan`, `inf`) are `None`.
pub fn gpu_value(raw: &str) -> Option<f64> {
    raw.replace('%', "")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

/// Restart backoff for the persistent child: 1 s doubling to 30 s.
pub fn backoff_after(failures: u32) -> Duration {
    Duration::from_secs((1u64 << failures.min(5)).min(30))
}

/// Latest line read from the child, with its arrival time.
#[derive(Default)]
struct Latest {
    line: std::sync::Mutex<Option<(std::time::Instant, String)>>,
    /// Signalled by the reader thread on every line and on exit.
    changed: std::sync::Condvar,
    exited: std::sync::atomic::AtomicBool,
}

impl Latest {
    #[cfg(test)]
    fn fresh(&self, max_age: Duration) -> Option<String> {
        let g = self.line.lock().ok()?;
        let (t, l) = g.as_ref()?;
        (t.elapsed() <= max_age).then(|| l.clone())
    }

    /// Block (no polling) until a fresh line exists, the child exited, or
    /// `timeout` elapsed. `None` = no reading.
    fn wait_fresh(&self, max_age: Duration, timeout: Duration) -> Option<String> {
        use std::sync::atomic::Ordering;
        let deadline = std::time::Instant::now() + timeout;
        let mut g = self.line.lock().ok()?;
        loop {
            if let Some((t, l)) = g.as_ref()
                && t.elapsed() <= max_age
            {
                return Some(l.clone());
            }
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            if self.exited.load(Ordering::SeqCst) || left.is_zero() {
                return None;
            }
            g = self.changed.wait_timeout(g, left).ok()?.0;
        }
    }
}

/// A running `nvidia-smi ... -lms 500` child; killed on drop.
struct Stream {
    child: std::process::Child,
    latest: std::sync::Arc<Latest>,
    /// Kill-on-close job: the child dies with this process even when Drop
    /// never runs (velopack `exit(0)`, crash, kill). An orphan kept
    /// `current\` as its cwd and blocked every update apply.
    #[cfg(windows)]
    _job: Option<job::Job>,
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// Owned job handle; closing it (Drop or process exit) kills the child.
    pub struct Job(HANDLE);
    // SAFETY: a job HANDLE is a kernel object reference usable from any thread.
    unsafe impl Send for Job {}
    // SAFETY: the handle is never mutated after creation.
    unsafe impl Sync for Job {}

    impl Job {
        pub fn assign(child: &std::process::Child) -> Option<Self> {
            // SAFETY: null name/attributes are valid; result checked.
            let job = Job(unsafe { CreateJobObjectW(None, None) }.ok()?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `info` is a valid, correctly sized struct for this class.
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }
            .ok()?;
            // SAFETY: both handles are live; the child handle is borrowed only.
            unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) }.ok()?;
            Some(job)
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: owned handle, closed exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_stream(exe: &str) -> Option<Stream> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    let mut cmd = Command::new(exe);
    cmd.args(NVIDIA_SMI_ARGS)
        .args(["-lms", GPU_STREAM_MS])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    #[cfg(windows)]
    let job = job::Job::assign(&child);
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let latest = std::sync::Arc::new(Latest::default());
    let l2 = latest.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(mut g) = l2.line.lock() {
                *g = Some((std::time::Instant::now(), line));
            }
            l2.changed.notify_all();
        }
        // Hold the lock while flagging exit so a waiter between its `exited`
        // check and its wait cannot miss the wakeup.
        if let Ok(_g) = l2.line.lock() {
            l2.exited.store(true, Ordering::SeqCst);
        }
        l2.changed.notify_all();
    });
    Some(Stream {
        child,
        latest,
        #[cfg(windows)]
        _job: job,
    })
}

struct StreamState {
    stream: Option<Stream>,
    failures: u32,
    retry_at: Option<std::time::Instant>,
    /// No NVIDIA GPU on this host (exe missing, or it exited without ever
    /// printing a reading): never spawn nvidia-smi again this session.
    no_gpu: bool,
    /// A reading was ever received from the child.
    ever_read: bool,
}

/// Real nvidia-smi reader: ONE persistent child (`-lms 500`), read line by
/// line; restarts on exit with backoff; killed on drop. `query` never spawns
/// per tick. A line older than `timeout` counts as no reading (`None` → N/A).
pub struct NvidiaSmi {
    pub exe: String,
    pub timeout: Duration,
    state: std::sync::Mutex<StreamState>,
    /// Child spawn attempts (test seam: proves no re-spawn without a GPU).
    spawns: std::sync::atomic::AtomicUsize,
}

impl NvidiaSmi {
    pub fn new(exe: impl Into<String>, timeout: Duration) -> Self {
        Self {
            exe: exe.into(),
            timeout,
            state: std::sync::Mutex::new(StreamState {
                stream: None,
                failures: 0,
                retry_at: None,
                no_gpu: false,
                ever_read: false,
            }),
            spawns: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl Default for NvidiaSmi {
    fn default() -> Self {
        Self::new("nvidia-smi", GPU_TIMEOUT)
    }
}

impl GpuQuery for NvidiaSmi {
    fn query(&self) -> Option<GpuOutput> {
        use std::sync::atomic::Ordering;
        use std::time::Instant;
        let mut st = self.state.lock().ok()?;
        if st.no_gpu {
            return None;
        }
        if st
            .stream
            .as_ref()
            .is_some_and(|s| s.latest.exited.load(Ordering::SeqCst))
        {
            st.stream = None; // drop kills + reaps
            if !st.ever_read {
                // Exited without a single reading: no usable NVIDIA GPU.
                st.no_gpu = true;
                return None;
            }
            st.failures = st.failures.saturating_add(1);
            st.retry_at = Some(Instant::now() + backoff_after(st.failures - 1));
        }
        if st.stream.is_none() {
            if st.retry_at.is_some_and(|t| Instant::now() < t) {
                return None;
            }
            self.spawns.fetch_add(1, Ordering::SeqCst);
            match spawn_stream(&self.exe) {
                Some(s) => st.stream = Some(s),
                None => {
                    // Exe missing / not spawnable: no NVIDIA GPU, cache it.
                    st.no_gpu = true;
                    return None;
                }
            }
        }
        let latest = st.stream.as_ref()?.latest.clone();
        drop(st);
        // Fresh child: block (bounded) until its first line arrives.
        let line = latest.wait_fresh(self.timeout, self.timeout)?;
        if let Ok(mut st) = self.state.lock() {
            st.failures = 0;
            st.ever_read = true;
        }
        Some(GpuOutput {
            success: true,
            stdout: line,
        })
    }
}

/// Spawn `exe args`, wait at most `timeout`, kill on timeout (→ `None`).
pub fn run_with_timeout(exe: &str, args: &[&str], timeout: Duration) -> Option<GpuOutput> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // Reader thread so a chatty child never blocks on a full pipe.
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = done_tx.send(());
        buf
    });
    // The reader hits EOF when the child exits; wait for that with a timeout
    // instead of polling `try_wait`.
    let status = match done_rx.recv_timeout(timeout) {
        Ok(()) => child.wait().ok(),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    };
    let buf = reader.join().unwrap_or_default();
    let st = status?;
    Some(GpuOutput {
        success: st.success(),
        stdout: String::from_utf8_lossy(&buf).into_owned(),
    })
}

// ---------------------------------------------------------------- history + message

/// sidecar.py:289 local `hist` — three ring buffers capped at [`HIST_LEN`].
#[derive(Debug, Clone, Default)]
pub struct HwHistory {
    cpu: VecDeque<f64>,
    ram: VecDeque<f64>,
    gpu: VecDeque<f64>,
}

fn push_capped(q: &mut VecDeque<f64>, v: f64) {
    q.push_back(v);
    while q.len() > HIST_LEN {
        q.pop_front();
    }
}

impl HwHistory {
    /// sidecar.py:297-300 — GPU `None` is recorded as 0.
    pub fn push(&mut self, cpu: f64, ram: f64, gpu: Option<f64>) {
        push_capped(&mut self.cpu, cpu);
        push_capped(&mut self.ram, ram);
        push_capped(&mut self.gpu, gpu.unwrap_or(0.0));
    }
    pub fn snapshot(&self) -> HwHist {
        HwHist {
            cpu: self.cpu.iter().copied().collect(),
            ram: self.ram.iter().copied().collect(),
            gpu: self.gpu.iter().copied().collect(),
        }
    }
}

/// `hist` field of the `hw` message (F2 §4).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HwHist {
    pub cpu: Vec<f64>,
    pub ram: Vec<f64>,
    pub gpu: Vec<f64>,
}

/// `hw` message (sidecar.py:301-302).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HwMsg {
    pub cpu: f64,
    pub ram: f64,
    pub gpu: Option<f64>,
    pub gpu_raw: String,
    pub hist: HwHist,
}

/// One sampler = core.hw + the hw_loop history state.
pub struct HwSampler<C: CpuRam, G: GpuQuery> {
    pub cpu_ram: C,
    pub gpu: G,
    hist: HwHistory,
}

impl<C: CpuRam, G: GpuQuery> HwSampler<C, G> {
    pub fn new(cpu_ram: C, gpu: G) -> Self {
        Self {
            cpu_ram,
            gpu,
            hist: HwHistory::default(),
        }
    }
    /// One hw_loop pass (sidecar.py:291-302). Order matches core.hw:
    /// cpu, ram, then GPU query.
    pub fn tick(&mut self) -> HwMsg {
        let cpu = self.cpu_ram.cpu_percent();
        let ram = self.cpu_ram.ram_percent();
        let raw = gpu_raw(self.gpu.query().as_ref());
        let gpu = gpu_value(&raw);
        self.hist.push(cpu, ram, gpu);
        HwMsg {
            cpu,
            ram,
            gpu,
            gpu_raw: raw,
            hist: self.hist.snapshot(),
        }
    }
}

/// sidecar.py:288-305 loop: sample, emit, then `wait(HW_INTERVAL)`; `wait`
/// returns `true` when the app is stopping (Python `_STOP.wait(2)`).
pub fn hw_loop<C: CpuRam, G: GpuQuery>(
    sampler: &mut HwSampler<C, G>,
    mut emit: impl FnMut(HwMsg),
    mut wait: impl FnMut(Duration) -> bool,
) {
    loop {
        emit(sampler.tick());
        if wait(HW_INTERVAL) {
            break;
        }
    }
}

// ---------------------------------------------------------------- timezone

/// `tz` message (sidecar.py:314-315).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TzMsg {
    pub tz: String,
    pub suspect: bool,
    pub tz_code: String,
}

/// sidecar.py:314-315: `suspect = tz in SUSPECT`, `tz_code = TZ_CC.get(tz, "")`.
/// Tables come from nw-geo via the two lookups.
pub fn tz_msg(
    tz: &str,
    tz_cc: impl Fn(&str) -> Option<String>,
    is_suspect: impl Fn(&str) -> bool,
) -> TzMsg {
    TzMsg {
        tz: tz.to_string(),
        suspect: is_suspect(tz),
        tz_code: tz_cc(tz).unwrap_or_default(),
    }
}

/// UTF-16 fixed buffer → String (stops at the first NUL), trimmed like
/// `r.stdout.strip()` (core.py:2436).
pub fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// core.py:2432-2437 `get_tz`: Windows time zone id (same ids as
/// `(Get-TimeZone).Id`), read via `GetDynamicTimeZoneInformation` →
/// `TimeZoneKeyName`. Failure → `""`.
#[cfg(windows)]
pub fn windows_tz_id() -> String {
    use windows::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
    };
    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `info` is a valid, writable, properly aligned struct owned by
    // this frame; the API only writes into it.
    let rc = unsafe { GetDynamicTimeZoneInformation(&mut info) };
    if rc == TIME_ZONE_ID_INVALID {
        return String::new();
    }
    wide_to_string(&info.TimeZoneKeyName)
}

/// Non-Windows: best-effort IANA zone id (`TZ`, `/etc/timezone`, or the
/// `/etc/localtime` symlink target after `zoneinfo/`); `""` when unknown.
#[cfg(not(windows))]
pub fn windows_tz_id() -> String {
    #[cfg(unix)]
    {
        unix_tz_id()
    }
    #[cfg(not(unix))]
    {
        String::new()
    }
}

#[cfg(unix)]
fn unix_tz_id() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim().trim_start_matches(':');
        if !tz.is_empty() {
            return tz.to_string();
        }
    }
    if let Ok(s) = std::fs::read_to_string("/etc/timezone") {
        let s = s.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| {
            let s = p.to_string_lossy().into_owned();
            s.split_once("zoneinfo/").map(|(_, z)| z.to_string())
        })
        .unwrap_or_default()
}

/// Tehran has no DST since 2022: fixed UTC+03:30.
#[cfg(unix)]
pub const TEHRAN_OFFSET_SECS: i32 = 3 * 3600 + 30 * 60;

/// `HH:MM:SS` for `utc_epoch` shifted by `offset_secs` (pure; testable).
#[cfg(unix)]
pub fn clock_at(utc_epoch: i64, offset_secs: i32) -> String {
    let Ok(off) = time::UtcOffset::from_whole_seconds(offset_secs) else {
        return String::new();
    };
    let Ok(t) = time::OffsetDateTime::from_unix_timestamp(utc_epoch) else {
        return String::new();
    };
    let t = t.to_offset(off);
    format!("{:02}:{:02}:{:02}", t.hour(), t.minute(), t.second())
}

/// Tehran wall clock now.
#[cfg(unix)]
pub fn tehran_clock() -> String {
    clock_at(
        time::OffsetDateTime::now_utc().unix_timestamp(),
        TEHRAN_OFFSET_SECS,
    )
}

/// Local wall clock now (UTC when the local offset cannot be read safely).
#[cfg(unix)]
pub fn local_clock() -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    format!("{:02}:{:02}:{:02}", now.hour(), now.minute(), now.second())
}

/// Parse `system_profiler SPDisplaysDataType -json`: first GPU's
/// `sppci_model` (or `_name`).
pub fn parse_system_profiler_gpu(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let first = v.get("SPDisplaysDataType")?.as_array()?.first()?;
    ["sppci_model", "_name"]
        .iter()
        .find_map(|k| first.get(*k)?.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// macOS GPU name via `system_profiler` (3 s cap); `None` elsewhere/on error.
pub fn mac_gpu_name() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = run_with_timeout(
        "system_profiler",
        &["SPDisplaysDataType", "-json"],
        GPU_TIMEOUT,
    )?;
    out.success
        .then(|| parse_system_profiler_gpu(&out.stdout))
        .flatten()
}

/// sidecar.py:310-316 `tz_once`: read the id once and build the message.
pub fn tz_once(
    read_tz: impl FnOnce() -> String,
    tz_cc: impl Fn(&str) -> Option<String>,
    is_suspect: impl Fn(&str) -> bool,
) -> TzMsg {
    tz_msg(&read_tz(), tz_cc, is_suspect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct FakeCpuRam {
        primed: bool,
        cpu: Vec<f64>,
        ram: f64,
        i: usize,
    }
    impl CpuRam for FakeCpuRam {
        fn cpu_percent(&mut self) -> f64 {
            let raw = self.cpu.get(self.i).copied().unwrap_or(0.0);
            self.i += 1;
            cpu_sample(&mut self.primed, raw)
        }
        fn ram_percent(&mut self) -> f64 {
            self.ram
        }
    }
    struct FakeGpu(Option<GpuOutput>);
    impl GpuQuery for FakeGpu {
        fn query(&self) -> Option<GpuOutput> {
            self.0.clone()
        }
    }
    fn ok(s: &str) -> Option<GpuOutput> {
        Some(GpuOutput {
            success: true,
            stdout: s.into(),
        })
    }

    #[test]
    fn cpu_first_sample_is_zero_then_delta_rounded() {
        let mut p = false;
        assert_eq!(cpu_sample(&mut p, 55.0), 0.0);
        assert_eq!(cpu_sample(&mut p, 12.345), 12.3);
        assert_eq!(cpu_sample(&mut p, 150.0), 100.0);
        assert_eq!(cpu_sample(&mut p, f64::NAN), 0.0);
    }

    #[test]
    fn ram_percent_matches_psutil() {
        assert_eq!(ram_percent_of(16, 4), 75.0);
        assert_eq!(ram_percent_of(3, 2), 33.3);
        assert_eq!(ram_percent_of(0, 0), 0.0);
        assert_eq!(ram_percent_of(4, 8), 0.0);
    }

    #[test]
    fn gpu_parse_first_line_only() {
        assert_eq!(gpu_raw(ok("37\n").as_ref()), "37%");
        assert_eq!(gpu_raw(ok(" 12 \r\n 80\r\n").as_ref()), "12%");
        assert_eq!(
            gpu_raw(Some(&GpuOutput {
                success: false,
                stdout: "5".into()
            })),
            "N/A"
        );
        assert_eq!(gpu_raw(None), "N/A");
        assert_eq!(gpu_raw(ok("").as_ref()), "N/A");
        assert_eq!(gpu_raw(ok("[N/A]").as_ref()), "[N/A]%");
        assert_eq!(gpu_value("37%"), Some(37.0));
        assert_eq!(gpu_value("N/A"), None);
        assert_eq!(gpu_value("[N/A]%"), None);
        assert_eq!(gpu_value("nan%"), None);
    }

    #[test]
    fn history_ring_caps_at_40_and_gpu_none_is_zero() {
        let mut h = HwHistory::default();
        for i in 0..45 {
            h.push(i as f64, 1.0, if i % 2 == 0 { None } else { Some(9.0) });
        }
        let s = h.snapshot();
        assert_eq!((s.cpu.len(), s.ram.len(), s.gpu.len()), (40, 40, 40));
        assert_eq!(s.cpu[0], 5.0);
        assert_eq!(s.cpu[39], 44.0);
        assert_eq!(s.gpu[39], 0.0);
        assert_eq!(s.gpu[38], 9.0);
    }

    #[test]
    fn sampler_message_shape() {
        let cr = FakeCpuRam {
            primed: false,
            cpu: vec![50.0, 20.04],
            ram: 61.2,
            i: 0,
        };
        let mut s = HwSampler::new(cr, FakeGpu(ok("37\n")));
        let m1 = s.tick();
        assert_eq!(
            (m1.cpu, m1.ram, m1.gpu, m1.gpu_raw.as_str()),
            (0.0, 61.2, Some(37.0), "37%")
        );
        let m2 = s.tick();
        assert_eq!(m2.cpu, 20.0);
        assert_eq!(m2.hist.cpu, vec![0.0, 20.0]);
        let v = serde_json::to_value(&m2).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"cpu":20.0,"ram":61.2,"gpu":37.0,"gpu_raw":"37%",
                "hist":{"cpu":[0.0,20.0],"ram":[61.2,61.2],"gpu":[37.0,37.0]}})
        );
        s.gpu = FakeGpu(None);
        let m3 = s.tick();
        assert_eq!(m3.gpu, None);
        assert_eq!(
            serde_json::to_value(&m3).unwrap()["gpu"],
            serde_json::Value::Null
        );
        assert_eq!(m3.gpu_raw, "N/A");
        assert_eq!(m3.hist.gpu[2], 0.0);
    }

    #[test]
    fn hw_loop_emits_then_waits_500ms_until_stop() {
        let cr = FakeCpuRam {
            primed: false,
            cpu: vec![],
            ram: 1.0,
            i: 0,
        };
        let mut s = HwSampler::new(cr, FakeGpu(None));
        let n = Cell::new(0);
        let mut waits = vec![];
        hw_loop(
            &mut s,
            |_| n.set(n.get() + 1),
            |d| {
                waits.push(d);
                waits.len() == 3
            },
        );
        assert_eq!(n.get(), 3);
        assert!(waits.iter().all(|d| *d == Duration::from_millis(500)));
    }

    fn fake_cc(tz: &str) -> Option<String> {
        match tz {
            "Iran Standard Time" => Some("IR".into()),
            "GMT Standard Time" => Some("GB".into()),
            _ => None,
        }
    }
    fn fake_suspect(tz: &str) -> bool {
        tz == "Iran Standard Time"
    }

    #[test]
    fn tz_mapping_via_fake_tables() {
        assert_eq!(
            tz_once(|| "Iran Standard Time".into(), fake_cc, fake_suspect),
            TzMsg {
                tz: "Iran Standard Time".into(),
                suspect: true,
                tz_code: "IR".into()
            }
        );
        let m = tz_msg("GMT Standard Time", fake_cc, fake_suspect);
        assert!(!m.suspect);
        assert_eq!(m.tz_code, "GB");
        let m = tz_msg("", fake_cc, fake_suspect);
        assert_eq!((m.suspect, m.tz_code.as_str()), (false, ""));
        assert_eq!(
            serde_json::to_value(tz_msg("X", fake_cc, fake_suspect)).unwrap(),
            serde_json::json!({"tz":"X","suspect":false,"tz_code":""})
        );
    }

    #[test]
    fn wide_buffer_decoding() {
        let mut b = [0u16; 128];
        for (i, c) in " Iran Standard Time".encode_utf16().enumerate() {
            b[i] = c;
        }
        assert_eq!(wide_to_string(&b), "Iran Standard Time");
        assert_eq!(wide_to_string(&[0u16; 4]), "");
        assert_eq!(wide_to_string(&[65, 66]), "AB");
    }

    #[test]
    fn missing_gpu_exe_is_none() {
        // No real nvidia-smi: a nonexistent exe fails to spawn → None → "N/A".
        let g = NvidiaSmi::new("nw-hw-definitely-missing-exe-xyz", GPU_TIMEOUT);
        assert_eq!(gpu_raw(g.query().as_ref()), "N/A");
        let t = std::time::Instant::now();
        assert!(g.query().is_none());
        assert!(t.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn no_gpu_never_respawns() {
        use std::sync::atomic::Ordering;
        let g = NvidiaSmi::new("nw-hw-definitely-missing-exe-xyz", GPU_TIMEOUT);
        for _ in 0..5 {
            assert!(g.query().is_none());
        }
        assert_eq!(g.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn wait_fresh_wakes_on_line() {
        let l = std::sync::Arc::new(Latest::default());
        let l2 = l.clone();
        let h = std::thread::spawn(move || {
            l2.wait_fresh(Duration::from_secs(5), Duration::from_secs(5))
        });
        std::thread::sleep(Duration::from_millis(50));
        *l.line.lock().unwrap() = Some((std::time::Instant::now(), "7".into()));
        l.changed.notify_all();
        assert_eq!(h.join().unwrap().as_deref(), Some("7"));
    }

    #[test]
    fn wait_fresh_times_out_and_stops_on_exit() {
        let l = Latest::default();
        let t = std::time::Instant::now();
        let r = l.wait_fresh(Duration::from_secs(1), Duration::from_millis(100));
        assert!(r.is_none() && t.elapsed() >= Duration::from_millis(90));
        l.exited.store(true, std::sync::atomic::Ordering::SeqCst);
        let t = std::time::Instant::now();
        assert!(
            l.wait_fresh(Duration::from_secs(1), Duration::from_secs(5))
                .is_none()
        );
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    #[test]
    /// The stream child must not outlive a parent that never ran Drop
    /// (velopack apply = exit(0)): an orphan locked `current\\` for updates.
    #[cfg(windows)]
    #[test]
    fn job_kills_child_when_handle_closes() {
        use std::process::{Command, Stdio};
        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn");
        let job = super::job::Job::assign(&child).expect("job");
        assert!(child.try_wait().unwrap().is_none());
        drop(job); // what process exit does to the handle
        let t0 = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "child survived job close"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn run_with_timeout_collects_and_kills() {
        let me = std::env::current_exe().unwrap();
        let me = me.to_str().unwrap();
        // The test binary itself: `--list` exits fast with output.
        let ok = run_with_timeout(me, &["--list"], Duration::from_secs(10)).unwrap();
        assert!(ok.success && ok.stdout.contains("run_with_timeout_collects_and_kills"));
        assert!(run_with_timeout("nw-hw-missing-exe-xyz", &[], Duration::from_secs(1)).is_none());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let v: Vec<u64> = (0..8).map(|n| backoff_after(n).as_secs()).collect();
        assert_eq!(v, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn interval_is_500ms_and_stream_arg_matches() {
        assert_eq!(HW_INTERVAL, Duration::from_millis(500));
        assert_eq!(GPU_STREAM_MS, "500");
    }

    #[test]
    fn latest_line_goes_stale() {
        let l = Latest::default();
        assert!(l.fresh(Duration::from_secs(1)).is_none());
        *l.line.lock().unwrap() = Some((std::time::Instant::now(), "42".into()));
        assert_eq!(l.fresh(Duration::from_secs(1)).as_deref(), Some("42"));
        *l.line.lock().unwrap() = Some((
            std::time::Instant::now() - Duration::from_secs(5),
            "42".into(),
        ));
        assert!(l.fresh(Duration::from_secs(1)).is_none());
    }

    #[test]
    fn parses_system_profiler_gpu() {
        let j = r#"{"SPDisplaysDataType":[{"_name":"kHW_AppleM2Item","sppci_model":"Apple M2"}]}"#;
        assert_eq!(parse_system_profiler_gpu(j).as_deref(), Some("Apple M2"));
        let j = r#"{"SPDisplaysDataType":[{"_name":"Intel UHD"}]}"#;
        assert_eq!(parse_system_profiler_gpu(j).as_deref(), Some("Intel UHD"));
        assert_eq!(parse_system_profiler_gpu("{}"), None);
        assert_eq!(parse_system_profiler_gpu("junk"), None);
    }

    #[cfg(unix)]
    #[test]
    fn tehran_clock_fixed_offset() {
        // 2026-01-01T00:00:00Z -> 03:30:00 Tehran.
        assert_eq!(clock_at(1_767_225_600, TEHRAN_OFFSET_SECS), "03:30:00");
        assert_eq!(clock_at(1_767_225_600, 0), "00:00:00");
    }

    /// Local-only smoke: reads the real CPU/RAM/TZ (no network, no subprocess).
    #[test]
    fn smoke_real_cpu_ram_tz() {
        let mut r = SysCpuRam::new();
        assert_eq!(r.cpu_percent(), 0.0);
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let c = r.cpu_percent();
        assert!((0.0..=100.0).contains(&c));
        let ram = r.ram_percent();
        assert!(ram > 0.0 && ram <= 100.0, "ram {ram}");
        let tz = windows_tz_id();
        if cfg!(windows) {
            assert!(!tz.is_empty());
        }
        println!("smoke cpu={c} ram={ram} tz={tz:?}");
    }
}
