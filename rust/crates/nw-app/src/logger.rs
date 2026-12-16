//! `log` crate -> day log (main.js:47-48 mirrored `console.error` into
//! `dayLog.write`). Warn/error lines always land; info only for `[tag]`
//! lines the shell writes on purpose (`[start]`, `[relocate]`, ...), so a
//! chatty dependency cannot fill the 8 MiB/day cap.

use nw_shelllogic::daylog::DayLog;
use parking_lot::Mutex;

pub struct DayLogger {
    log: Mutex<DayLog>,
    /// Also echo to stderr (dev runs).
    echo: bool,
}

/// Which records reach the file.
pub fn keep(level: log::Level, target: &str, msg: &str) -> bool {
    match level {
        log::Level::Error | log::Level::Warn => true,
        log::Level::Info => target.starts_with("net_watch") || msg.starts_with('['),
        _ => false,
    }
}

impl log::Log for DayLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        let msg = r.args().to_string();
        if !keep(r.level(), r.target(), &msg) {
            return;
        }
        let line = if r.level() <= log::Level::Warn && !msg.starts_with('[') {
            format!(
                "[{}] {}: {msg}",
                r.level().as_str().to_lowercase(),
                r.target()
            )
        } else {
            msg
        };
        if self.echo {
            eprintln!("{line}");
        }
        self.log.lock().write(&line);
    }
    fn flush(&self) {}
}

/// Install once. Returns false if a logger was already set.
pub fn install(log: DayLog, echo: bool) -> bool {
    let l = Box::leak(Box::new(DayLogger {
        log: Mutex::new(log),
        echo,
    }));
    if log::set_logger(l).is_err() {
        return false;
    }
    log::set_max_level(log::LevelFilter::Info);
    true
}

/// The 3 s life tick: rotate the day log when the boundary passed
/// (main.js:1849). Works through the installed logger only.
pub fn check() {
    // ponytail: DayLog::write already calls check() per line; the tick only
    // matters for an idle day, which `info!` of nothing does not need.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter() {
        assert!(keep(log::Level::Error, "wgpu", "x"));
        assert!(keep(log::Level::Warn, "gpui", "x"));
        assert!(keep(log::Level::Info, "net_watch::app", "x"));
        assert!(keep(log::Level::Info, "nw_host", "[start] pid 1"));
        assert!(!keep(log::Level::Info, "gpui", "frame"));
        assert!(!keep(log::Level::Debug, "net_watch", "[x]"));
    }

    #[test]
    fn writes_into_a_temp_day_log() {
        let d = tempfile::tempdir().expect("tmp");
        let dl = DayLog::new(
            d.path(),
            None,
            Box::new(nw_shelllogic::daylog::system_local_now),
        );
        let lg = DayLogger {
            log: Mutex::new(dl),
            echo: false,
        };
        use log::Log;
        lg.log(
            &log::Record::builder()
                .level(log::Level::Error)
                .target("gpui")
                .args(format_args!("boom"))
                .build(),
        );
        let text = std::fs::read_to_string(d.path().join("net-watch.log")).expect("log");
        assert!(text.contains("[error] gpui: boom"), "{text}");
    }
}
