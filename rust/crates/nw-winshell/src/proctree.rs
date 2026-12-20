//! Process-tree helpers. Port of sidecar.py:1991-2023 `_kill_proc_tree`
//! (psutil `children(recursive=True)` → ToolHelp snapshot walk).

use std::collections::{HashMap, HashSet};

/// One row of the process snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
}

/// Every descendant of `root` in `table` (breadth-first, root excluded).
/// Cycle-safe: Windows recycles PIDs, so a stale ppid can point back into
/// the tree; each pid is visited at most once.
pub fn descendants(table: &[ProcEntry], root: u32) -> Vec<u32> {
    let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
    for e in table.iter().filter(|e| e.pid != e.ppid) {
        kids.entry(e.ppid).or_default().push(e.pid);
    }
    let mut seen = HashSet::from([root]);
    let mut out = Vec::new();
    let mut i = 0;
    let mut frontier = vec![root];
    while i < frontier.len() {
        for &c in kids.get(&frontier[i]).map_or(&[][..], Vec::as_slice) {
            if seen.insert(c) {
                out.push(c);
                frontier.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Python kills the children first, then the parent (sidecar.py:2013-2020).
pub fn kill_order(table: &[ProcEntry], root: u32) -> Vec<u32> {
    let mut v = descendants(table, root);
    v.push(root);
    v
}

/// Current process snapshot (pid, ppid). Empty on failure.
pub fn process_table() -> Vec<ProcEntry> {
    sys::snapshot()
}

/// Terminate one pid. `false` if gone, refused, or pid 0 / our own pid.
/// The start stamp is re-checked right before the kill, so a recycled pid
/// (B13 #3) is not hit.
pub fn kill_pid(pid: u32) -> bool {
    kill_stamped(pid, sys::start_stamp(pid))
}

/// Kill `pid` only if it is still the process that had start stamp `stamp`.
fn kill_stamped(pid: u32, stamp: Option<u64>) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    stamp.is_some() && sys::terminate(pid, stamp)
}

/// `true` when the process now behind a pid is the one we snapshotted.
/// Unknown on either side = not the same (fail closed: never kill).
fn same_process(expected: Option<u64>, actual: Option<u64>) -> bool {
    matches!((expected, actual), (Some(a), Some(b)) if a == b)
}

/// Kill `root` and all its descendants, children first. Never panics;
/// returns how many processes were terminated. Refuses pid 0 and self.
pub fn kill_tree(root: u32) -> usize {
    if root == 0 || root == std::process::id() {
        return 0;
    }
    // Stamp every victim at snapshot time; each kill re-checks its stamp.
    let order = kill_order(&process_table(), root);
    let stamps: Vec<Option<u64>> = order.iter().map(|&p| sys::start_stamp(p)).collect();
    order
        .into_iter()
        .zip(stamps)
        .filter(|&(p, st)| kill_stamped(p, st))
        .count()
}

/// For a `std::process::Child`: kill it the std way first (sidecar.py:2000-2007),
/// then sweep its tree.
pub fn kill_child_tree(child: &mut std::process::Child) -> usize {
    let pid = child.id();
    let tree = kill_tree(pid);
    let _ = child.kill();
    let _ = child.wait();
    tree
}

#[cfg(windows)]
mod sys {
    use super::ProcEntry;
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        TerminateProcess,
    };

    fn creation(h: HANDLE) -> Option<u64> {
        let (mut c, mut x, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: valid handle with query right; four live out-structs.
        unsafe { GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) }.ok()?;
        Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }

    /// Creation time (FILETIME) of `pid`; `None` if gone or inaccessible.
    pub fn start_stamp(pid: u32) -> Option<u64> {
        // SAFETY: handle opened with query right only, closed after use.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let t = creation(h);
            let _ = CloseHandle(h);
            t
        }
    }

    pub fn snapshot() -> Vec<ProcEntry> {
        let mut out = Vec::new();
        // SAFETY: snapshot handle closed below; entry struct is sized via dwSize.
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut e = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                out.push(ProcEntry {
                    pid: e.th32ProcessID,
                    ppid: e.th32ParentProcessID,
                });
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    /// Terminate `pid` only if its creation time still equals `expected`.
    /// Check and kill share ONE handle, so the pid cannot be recycled between.
    pub fn terminate(pid: u32, expected: Option<u64>) -> bool {
        // SAFETY: handle opened with terminate+query rights, closed after use.
        unsafe {
            let Ok(h) = OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            ) else {
                return false;
            };
            let ok = super::same_process(expected, creation(h)) && TerminateProcess(h, 1).is_ok();
            let _ = CloseHandle(h);
            ok
        }
    }
}

/// Parse one `/proc/<pid>/stat` line: `pid (comm) state ppid ...`.
/// `comm` may contain spaces and parens, so split after the LAST `)`.
#[cfg_attr(windows, allow(dead_code))]
fn parse_proc_stat(line: &str) -> Option<ProcEntry> {
    let pid = line.split_whitespace().next()?.parse().ok()?;
    let rest = line.get(line.rfind(')')? + 1..)?;
    let ppid = rest.split_whitespace().nth(1)?.parse().ok()?;
    Some(ProcEntry { pid, ppid })
}

/// Field 22 (`starttime`, ticks since boot) of a `/proc/<pid>/stat` line.
#[cfg_attr(windows, allow(dead_code))]
fn parse_proc_starttime(line: &str) -> Option<u64> {
    let rest = line.get(line.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Parse `ps -A -o pid=,ppid=` output (macOS fallback).
#[cfg_attr(windows, allow(dead_code))]
fn parse_ps(out: &str) -> Vec<ProcEntry> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some(ProcEntry {
                pid: it.next()?.parse().ok()?,
                ppid: it.next()?.parse().ok()?,
            })
        })
        .collect()
}

#[cfg(not(windows))]
mod sys {
    use super::{ProcEntry, parse_proc_starttime, parse_proc_stat, parse_ps};

    /// Linux: `/proc/*/stat`. Elsewhere (macOS): `ps` fallback.
    pub fn snapshot() -> Vec<ProcEntry> {
        if cfg!(target_os = "linux") {
            let Ok(dir) = std::fs::read_dir("/proc") else {
                return Vec::new();
            };
            return dir
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                })
                .filter_map(|e| std::fs::read_to_string(e.path().join("stat")).ok())
                .filter_map(|l| parse_proc_stat(&l))
                .collect();
        }
        std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid="])
            .output()
            .map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default()
    }

    /// Start stamp: Linux `/proc` starttime; elsewhere a hash of
    /// `ps -o lstart=` (second resolution, still catches pid reuse).
    pub fn start_stamp(pid: u32) -> Option<u64> {
        if cfg!(target_os = "linux") {
            let l = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            return parse_proc_starttime(&l);
        }
        let out = std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let t = String::from_utf8_lossy(&out.stdout);
        let t = t.trim();
        (!t.is_empty()).then(|| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            t.hash(&mut h);
            h.finish()
        })
    }

    /// SIGKILL (TerminateProcess parity) once the stamp is re-verified right
    /// before the signal. Linux pins the process with a pidfd first, so the
    /// verified process is the one signalled; elsewhere the window is the
    /// re-check → kill gap (ponytail: macOS has no pidfd).
    /// `false` if gone, refused or recycled.
    pub fn terminate(pid: u32, expected: Option<u64>) -> bool {
        let Ok(p) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if p <= 0 {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            // SAFETY: pidfd_open takes (pid, flags) integers only.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, p, 0) };
            if fd >= 0 {
                let fd = fd as libc::c_int;
                let ok = super::same_process(expected, start_stamp(pid)) && {
                    // SAFETY: valid pidfd; null siginfo, flags 0.
                    unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            fd,
                            libc::SIGKILL,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        ) == 0
                    }
                };
                // SAFETY: fd is ours, closed once.
                unsafe { libc::close(fd) };
                return ok;
            }
        }
        if !super::same_process(expected, start_stamp(pid)) {
            return false;
        }
        // SAFETY: plain syscall on an integer pid; no pointers involved.
        unsafe { libc::kill(p, libc::SIGKILL) == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(rows: &[(u32, u32)]) -> Vec<ProcEntry> {
        rows.iter()
            .map(|&(pid, ppid)| ProcEntry { pid, ppid })
            .collect()
    }

    #[test]
    fn descendants_walks_whole_tree() {
        let table = t(&[
            (1, 0),
            (10, 1),
            (11, 10),
            (12, 10),
            (13, 11),
            (20, 1),
            (99, 5),
        ]);
        let mut d = descendants(&table, 10);
        d.sort_unstable();
        assert_eq!(d, vec![11, 12, 13]);
        assert_eq!(kill_order(&table, 10).last(), Some(&10), "parent last");
        assert!(descendants(&table, 99).is_empty());
        assert!(descendants(&table, 4242).is_empty());
    }

    #[test]
    fn descendants_survives_pid_reuse_cycles() {
        // 2 -> 3 -> 2 (stale ppid after reuse) and a self-parented row.
        let table = t(&[(2, 3), (3, 2), (4, 4), (5, 3)]);
        let mut d = descendants(&table, 2);
        d.sort_unstable();
        assert_eq!(d, vec![3, 5]);
        assert!(descendants(&table, 4).is_empty());
    }

    #[test]
    fn refuses_zero_and_self() {
        assert!(!kill_pid(0));
        assert!(!kill_pid(std::process::id()));
        assert_eq!(kill_tree(0), 0);
        assert_eq!(kill_tree(std::process::id()), 0);
    }

    /// B13 #3. red before: no stamp check existed, a recycled pid was killed.
    #[test]
    fn same_process_fails_closed_on_reuse_or_unknown() {
        assert!(same_process(Some(7), Some(7)));
        assert!(!same_process(Some(7), Some(8)), "recycled pid");
        assert!(!same_process(None, Some(7)));
        assert!(!same_process(Some(7), None));
        assert!(!same_process(None, None));
    }

    #[test]
    fn stamped_kill_refuses_zero_self_and_missing_stamp() {
        let me = std::process::id();
        assert!(!kill_stamped(me, Some(1)), "never self");
        assert!(!kill_stamped(0, Some(1)));
        assert!(
            !kill_stamped(me.wrapping_add(1), None),
            "no stamp = no kill"
        );
        assert!(!kill_pid(4_000_000), "gone pid has no stamp");
    }

    #[test]
    fn proc_starttime_parses_field_22() {
        let l = "42 (we ird) name) S 7 1 1 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 200";
        assert_eq!(parse_proc_starttime(l), Some(987_654));
        assert_eq!(parse_proc_starttime("1 (x) S 1"), None);
    }

    #[test]
    fn proc_stat_and_ps_parsing() {
        let e = parse_proc_stat("42 (we ird) name) S 7 1 1 0").unwrap();
        assert_eq!((e.pid, e.ppid), (42, 7));
        assert!(parse_proc_stat("garbage").is_none());
        let t = parse_ps(
            "  1     0
 55  1
bad
",
        );
        assert_eq!(t.len(), 2);
        assert_eq!((t[1].pid, t[1].ppid), (55, 1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_snapshot_sees_self() {
        let me = std::process::id();
        assert!(process_table().iter().any(|e| e.pid == me));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "spawns real processes"]
    fn kills_a_spawned_tree() {
        use std::process::{Command, Stdio};
        let table = process_table();
        assert!(
            table.iter().any(|e| e.pid == std::process::id()),
            "snapshot sees us"
        );

        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >NUL"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd");
        let pid = child.id();
        // Wait (bounded) for the grandchild to appear.
        let mut grand = Vec::new();
        for _ in 0..50 {
            grand = descendants(&process_table(), pid);
            if !grand.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!grand.is_empty(), "ping started under cmd");
        let n = kill_child_tree(&mut child);
        assert!(n >= 2, "cmd + ping terminated, got {n}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let alive = process_table();
        for g in grand {
            assert!(
                !alive.iter().any(|e| e.pid == g && e.ppid == pid),
                "grandchild {g} gone"
            );
        }
    }
}
