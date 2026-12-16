//! One-day diagnostic log — port of app/electron/daylog.js.
//!
//! The day starts at a fixed LOCAL time (05:30, `NET_WATCH_LOG_ROTATE=HH:MM`
//! to change it). Every write and every `check()` asks "was the current file
//! started before the most recent boundary?" and rotates the first time the
//! answer is yes, so a cut missed while asleep is caught on the next call,
//! never skipped and never doubled. Exactly one previous day is kept
//! (`net-watch.yesterday.log`). 8 MiB per day cap. Nothing here may panic or
//! return an error: a log that can take the app down is worse than none
//! (daylog.js:1-21).
//!
//! Times are local wall-clock `PrimitiveDateTime`s (JS used local `Date`s).
//! Comparing wall-clock values instead of epoch ms differs from JS only inside
//! the repeated hour of a DST fall-back; Iran has no DST since 2022.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use time::{
    Date, Duration, PrimitiveDateTime, Time, format_description::BorrowedFormatItem,
    macros::format_description,
};

/// daylog.js:26 — per day; a runaway loop must not fill a disk.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// daylog.js:27
pub const HEADER: &str = "# net-watch log, day started ";
/// File names (daylog.js:69-70).
pub const LOG_FILE: &str = "net-watch.log";
pub const PREV_FILE: &str = "net-watch.yesterday.log";
/// Env key for the rotation time (daylog.js:68).
pub const ROTATE_ENV: &str = "NET_WATCH_LOG_ROTATE";
/// daylog.js:115
pub const FULL_LINE: &str = "log full for today -- further lines dropped until the next rotation";

const STAMP: &[BorrowedFormatItem<'static>] =
    format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");

/// Rotation time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotateAt {
    pub h: u8,
    pub m: u8,
}

impl Default for RotateAt {
    fn default() -> Self {
        Self { h: 5, m: 30 }
    }
}

/// daylog.js:29-35 `parseRotate`: `^\s*(\d{1,2}):(\d{2})\s*$`, h ≤ 23,
/// m ≤ 59, else 05:30.
pub fn parse_rotate(spec: Option<&str>) -> RotateAt {
    let s = spec.unwrap_or("").trim_matches(crate::validate::js_is_ws);
    let Some((h, m)) = s.split_once(':') else {
        return RotateAt::default();
    };
    let digits = |x: &str| x.bytes().all(|b| b.is_ascii_digit());
    if !(1..=2).contains(&h.len()) || m.len() != 2 || !digits(h) || !digits(m) {
        return RotateAt::default();
    }
    match (h.parse::<u8>(), m.parse::<u8>()) {
        (Ok(h), Ok(m)) if h <= 23 && m <= 59 => RotateAt { h, m },
        _ => RotateAt::default(),
    }
}

/// daylog.js:38-42 `boundaryBefore`: the most recent boundary at or before `now`.
pub fn boundary_before(now: PrimitiveDateTime, at: RotateAt) -> PrimitiveDateTime {
    let t = Time::from_hms(at.h, at.m, 0).unwrap_or(Time::MIDNIGHT);
    let b = PrimitiveDateTime::new(now.date(), t);
    if b > now { b - Duration::days(1) } else { b }
}

/// daylog.js:46-49 `stamp`: `YYYY-MM-DD HH:MM:SS`.
pub fn stamp(d: PrimitiveDateTime) -> String {
    d.format(STAMP).unwrap_or_default()
}

/// daylog.js:52-64 `dayOfFile`: the boundary in the file's header, or `None`.
pub fn day_of_file(file: &Path) -> Option<PrimitiveDateTime> {
    let mut f = fs::File::open(file).ok()?;
    let mut buf = [0u8; 120];
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    let text = String::from_utf8_lossy(&buf[..n]);
    let first = text.split('\n').next().unwrap_or("");
    let rest = first.strip_prefix(HEADER)?;
    PrimitiveDateTime::parse(rest.trim_matches(crate::validate::js_is_ws), STAMP).ok()
}

/// Local wall-clock source (injectable for tests).
pub type LocalClock = Box<dyn Fn() -> PrimitiveDateTime + Send + Sync>;

/// The system's local time; UTC when the offset cannot be determined.
pub fn system_local_now() -> PrimitiveDateTime {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    PrimitiveDateTime::new(now.date(), now.time())
}

/// daylog.js:67-128 `createDayLog`.
pub struct DayLog {
    dir: PathBuf,
    file: PathBuf,
    prev: PathBuf,
    at: RotateAt,
    now: LocalClock,
    day_start: Option<PrimitiveDateTime>,
    size: u64,
    full: bool,
}

impl std::fmt::Debug for DayLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DayLog")
            .field("file", &self.file)
            .field("rotate_at", &self.rotate_at())
            .finish()
    }
}

impl DayLog {
    /// `dir` is the logs directory; `rotate` the `HH:MM` spec (None = 05:30).
    pub fn new(dir: impl Into<PathBuf>, rotate: Option<&str>, now: LocalClock) -> Self {
        let dir = dir.into();
        Self {
            file: dir.join(LOG_FILE),
            prev: dir.join(PREV_FILE),
            dir,
            at: parse_rotate(rotate),
            now,
            day_start: None,
            size: 0,
            full: false,
        }
    }

    /// Production wiring: `app_data_dir/logs`, `NET_WATCH_LOG_ROTATE` from
    /// `Config` (`.env` then process env), system local clock (main.js:46).
    pub fn open_default(cfg: &nw_core::Config) -> Self {
        let dir = nw_core::app_data_dir(cfg).join("logs");
        Self::new(
            dir,
            cfg.get(ROTATE_ENV).as_deref(),
            Box::new(system_local_now),
        )
    }

    pub fn file(&self) -> &Path {
        &self.file
    }
    pub fn prev(&self) -> &Path {
        &self.prev
    }
    /// daylog.js:125 `rotateAt` (`HH:MM`).
    pub fn rotate_at(&self) -> String {
        format!("{:02}:{:02}", self.at.h, self.at.m)
    }

    fn start_file(&mut self, boundary: PrimitiveDateTime) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let head = format!("{HEADER}{}\n", stamp(boundary));
        fs::write(&self.file, head.as_bytes())?;
        self.day_start = Some(boundary);
        self.size = head.len() as u64;
        self.full = false;
        Ok(())
    }

    fn rotate_and_start(&mut self, b: PrimitiveDateTime) -> std::io::Result<()> {
        if self.file.exists() {
            fs::rename(&self.file, &self.prev)?; // replaces an older yesterday
        }
        self.start_file(b)
    }

    /// daylog.js:84-107: rotate if the current file predates the latest
    /// boundary. Returns true if it did. Never fails.
    pub fn check(&mut self) -> bool {
        let b = boundary_before((self.now)(), self.at);
        match self.day_start {
            None => {
                // First call in this process: adopt today's file on disk.
                let on_disk = if self.file.exists() {
                    day_of_file(&self.file)
                } else {
                    None
                };
                if let Some(d) = on_disk.filter(|d| *d >= b) {
                    let Ok(meta) = fs::metadata(&self.file) else {
                        return false;
                    };
                    self.day_start = Some(d);
                    self.size = meta.len();
                    self.full = self.size >= MAX_BYTES;
                    return false;
                }
                self.rotate_and_start(b).is_ok()
            }
            Some(start) if start < b => self.rotate_and_start(b).is_ok(),
            Some(_) => false,
        }
    }

    /// daylog.js:109-123 `write`: one `[stamp] text` line. Never fails.
    pub fn write(&mut self, text: &str) {
        self.check();
        if self.full {
            return;
        }
        let mut line = format!("[{}] {text}\n", stamp((self.now)()));
        if self.size + line.len() as u64 > MAX_BYTES {
            line = format!("[{}] {FULL_LINE}\n", stamp((self.now)()));
            self.full = true;
        }
        let ok = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if ok.is_ok() {
            self.size += line.len() as u64;
        }
    }

    /// `write(...parts)` with JS' `join(' ')`; callers stringify non-strings.
    pub fn write_parts(&mut self, parts: &[&str]) {
        self.write(&parts.join(" "));
    }
}

/// Midnight-free helper for tests and the shell: a local date + time.
pub fn local(date: Date, h: u8, m: u8, s: u8) -> PrimitiveDateTime {
    PrimitiveDateTime::new(date, Time::from_hms(h, m, s).unwrap_or(Time::MIDNIGHT))
}

#[cfg(test)]
mod tests {
    //! Port of tests/daylog_regression.mjs (18 checks) + edge cases.
    use super::*;
    use std::sync::{Arc, Mutex};
    use time::macros::datetime;

    const R: RotateAt = RotateAt { h: 5, m: 30 };

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap_or_default()
    }
    fn clock(start: PrimitiveDateTime) -> (Arc<Mutex<PrimitiveDateTime>>, LocalClock) {
        let c = Arc::new(Mutex::new(start));
        let c2 = c.clone();
        (c, Box::new(move || *c2.lock().unwrap()))
    }
    fn set(c: &Arc<Mutex<PrimitiveDateTime>>, t: PrimitiveDateTime) {
        *c.lock().unwrap() = t;
    }

    #[test]
    fn boundaries() {
        assert_eq!(
            boundary_before(datetime!(2026-10-26 06:00:00), R),
            datetime!(2026-10-26 05:30:00)
        );
        assert_eq!(
            boundary_before(datetime!(2026-10-26 03:00:00), R),
            datetime!(2026-10-25 05:30:00)
        );
        assert_eq!(
            boundary_before(datetime!(2026-10-26 05:30:00), R),
            datetime!(2026-10-26 05:30:00)
        );
        // month/year roll-back
        assert_eq!(
            boundary_before(datetime!(2027-01-01 01:00:00), R),
            datetime!(2026-12-31 05:30:00)
        );
    }

    #[test]
    fn parse_rotate_table() {
        assert_eq!(parse_rotate(Some("nonsense")), R);
        assert_eq!(parse_rotate(Some("25:00")), R);
        assert_eq!(parse_rotate(Some("04:15")), RotateAt { h: 4, m: 15 });
        // own edge cases
        assert_eq!(parse_rotate(None), R);
        assert_eq!(parse_rotate(Some(" 7:05 ")), RotateAt { h: 7, m: 5 });
        assert_eq!(parse_rotate(Some("07:5")), R);
        assert_eq!(parse_rotate(Some("123:00")), R);
        assert_eq!(parse_rotate(Some("12:60")), R);
        assert_eq!(parse_rotate(Some("+1:00")), R);
        assert_eq!(parse_rotate(Some("00:00")), RotateAt { h: 0, m: 0 });
    }

    #[test]
    fn one_day_then_the_cut() {
        let d = tempfile::tempdir().unwrap();
        let (c, now) = clock(datetime!(2026-10-26 09:00:00));
        let mut log = DayLog::new(d.path(), Some("05:30"), now);
        log.write("first");
        let f = read(log.file());
        assert!(
            f.contains("day started 2026-10-26 05:30:00") && f.contains("first"),
            "first write creates today file with header"
        );
        set(&c, datetime!(2026-10-27 05:29:00));
        log.write("late night");
        assert!(
            read(log.file()).contains("late night") && !log.prev().exists(),
            "before the cut: same file"
        );
        set(&c, datetime!(2026-10-27 05:31:00));
        log.write("morning");
        assert!(
            read(log.prev()).contains("first") && read(log.prev()).contains("late night"),
            "after the cut: old day moved"
        );
        assert!(
            read(log.file()).contains("morning") && !read(log.file()).contains("first"),
            "after the cut: fresh file"
        );
        set(&c, datetime!(2026-10-30 11:00:00));
        log.write("woke up");
        assert!(
            read(log.prev()).contains("morning") && !read(log.prev()).contains("first"),
            "missed cuts: rotates once"
        );
        assert!(
            read(log.file()).contains("day started 2026-10-30 05:30:00"),
            "missed cuts: new file belongs to today"
        );
        set(&c, datetime!(2026-10-31 06:00:00));
        assert!(
            log.check() && read(log.prev()).contains("woke up"),
            "check() rotates on the clock alone"
        );
        assert!(!log.check(), "check() twice in a day rotates once");
    }

    #[test]
    fn restart_same_day_adopts_and_after_cut_rotates() {
        let d = tempfile::tempdir().unwrap();
        let (c, now) = clock(datetime!(2026-10-26 09:00:00));
        let c2 = c.clone();
        DayLog::new(d.path(), None, now).write("run one");
        let mut again = DayLog::new(d.path(), None, Box::new(move || *c2.lock().unwrap()));
        again.write("run two");
        let f = read(again.file());
        assert!(
            f.contains("run one") && f.contains("run two") && !again.prev().exists(),
            "restart same day keeps the file"
        );
        set(&c, datetime!(2026-10-28 08:00:00));
        let c3 = c.clone();
        let mut later = DayLog::new(d.path(), None, Box::new(move || *c3.lock().unwrap()));
        later.write("run three");
        assert!(
            read(later.prev()).contains("run two") && read(later.file()).contains("run three"),
            "restart after the cut rotates first"
        );
    }

    #[test]
    fn headerless_file_rotated_away() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(LOG_FILE), "garbage\n").unwrap();
        let mut log = DayLog::new(d.path(), None, Box::new(|| datetime!(2026-10-26 09:00:00)));
        log.write("x");
        assert_eq!(read(log.prev()), "garbage\n");
        assert!(read(log.file()).starts_with("# net-watch log"));
    }

    #[test]
    fn unwritable_dir_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let blocker = d.path().join("file");
        fs::write(&blocker, "").unwrap();
        let mut log = DayLog::new(
            blocker.join("logs"),
            None,
            Box::new(|| datetime!(2026-10-26 09:00:00)),
        );
        log.write("x");
        assert!(!log.check());
    }

    // ---- own edge cases

    #[test]
    fn line_format_and_rotate_at() {
        let d = tempfile::tempdir().unwrap();
        let mut log = DayLog::new(
            d.path(),
            Some("4:05"),
            Box::new(|| datetime!(2026-10-26 09:08:07)),
        );
        assert_eq!(log.rotate_at(), "04:05");
        log.write_parts(&["[start]", "pid", "42"]);
        assert_eq!(
            read(log.file()),
            "# net-watch log, day started 2026-10-26 04:05:00\n[2026-10-26 09:08:07] [start] pid 42\n"
        );
    }

    #[test]
    fn cap_writes_one_full_line_then_drops() {
        let d = tempfile::tempdir().unwrap();
        let mut log = DayLog::new(d.path(), None, Box::new(|| datetime!(2026-10-26 09:00:00)));
        log.write("seed");
        // Pretend the file is near the cap without writing 8 MiB.
        log.size = MAX_BYTES - 10;
        log.write("this line does not fit");
        log.write("second-overflow");
        let f = read(log.file());
        assert!(
            f.contains(FULL_LINE) && !f.contains("does not fit") && !f.contains("second-overflow")
        );
        assert_eq!(f.matches(FULL_LINE).count(), 1);
    }

    #[test]
    fn adopt_full_file_stays_full() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(LOG_FILE);
        let mut body = format!("{HEADER}2026-10-26 05:30:00\n").into_bytes();
        body.resize(MAX_BYTES as usize, b'x');
        fs::write(&p, &body).unwrap();
        let mut log = DayLog::new(d.path(), None, Box::new(|| datetime!(2026-10-26 09:00:00)));
        log.write("nope");
        assert_eq!(fs::metadata(&p).unwrap().len(), MAX_BYTES);
    }

    #[test]
    fn day_of_file_reads_header_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.log");
        fs::write(&p, format!("{HEADER}2026-10-26 05:30:00\n[x] y\n")).unwrap();
        assert_eq!(day_of_file(&p), Some(datetime!(2026-10-26 05:30:00)));
        fs::write(&p, format!("{HEADER}bogus\n")).unwrap();
        assert_eq!(day_of_file(&p), None);
        assert_eq!(day_of_file(&d.path().join("missing")), None);
    }

    #[test]
    fn open_default_uses_app_data_dir_and_env() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_string_lossy().to_string();
        let env = std::collections::HashMap::from([
            ("APPDATA".to_string(), home.clone()),
            ("USERPROFILE".to_string(), home.clone()),
            ("HOME".to_string(), home),
            (ROTATE_ENV.to_string(), "06:15".to_string()),
        ]);
        let cfg = nw_core::Config::from_maps(Default::default(), env);
        let log = DayLog::open_default(&cfg);
        assert_eq!(
            log.file(),
            nw_core::app_data_dir(&cfg).join("logs").join(LOG_FILE)
        );
        assert_eq!(
            log.prev(),
            nw_core::app_data_dir(&cfg).join("logs").join(PREV_FILE)
        );
        assert_eq!(log.rotate_at(), "06:15");
    }
}
