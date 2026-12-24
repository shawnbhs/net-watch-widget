//! Real launcher: argv-only `std::process::Command`, CREATE_NEW_CONSOLE,
//! env built from scratch, whole tree in a Windows Job Object so
//! `kill_tree` takes grandchildren (wsl.exe → bash → CLI) too.
//! Port of ailogin.py:868-883 + 987-1019 (`Popen` + `terminate`/`kill`).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command};

use crate::sandbox::{ChildProc, Launcher, WslPath};

/// Production [`Launcher`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RealLauncher;

/// A spawned login CLI plus (Windows) its job object.
pub struct RealChild {
    child: Child,
    /// Set once `try_wait` reported exit: the pid may be reaped and reused,
    /// so no signal is sent to it/its group afterwards (B13 #9).
    exited: bool,
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl Launcher for RealLauncher {
    fn spawn(
        &self,
        argv: &[String],
        env: &BTreeMap<String, String>,
        cwd: &Path,
        console: bool,
    ) -> std::io::Result<Box<dyn ChildProc>> {
        let (head, tail) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty argv"))?;
        let mut cmd = Command::new(head);
        cmd.args(tail).env_clear().envs(env).current_dir(cwd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // Suspended so the child is in the job before it runs a single
            // instruction (no escaped grandchildren, B13 #11).
            cmd.creation_flags(
                job::CREATE_SUSPENDED
                    | if console {
                        CREATE_NEW_CONSOLE
                    } else {
                        CREATE_NO_WINDOW
                    },
            );
        }
        #[cfg(not(windows))]
        let _ = console;
        // Unix: own session + process group, so `kill_tree` can `killpg` the
        // whole tree (shell -> CLI -> helpers), the Job Object equivalent.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        {
            let job = job::Job::assign(&child);
            if let Err(e) = job::resume(&child) {
                let _ = child.kill();
                return Err(e);
            }
            Ok(Box::new(RealChild {
                child,
                exited: false,
                job,
            }))
        }
        #[cfg(not(windows))]
        Ok(Box::new(RealChild {
            child,
            exited: false,
        }))
    }
}

impl ChildProc for RealChild {
    fn poll(&mut self) -> Result<Option<Option<i32>>, ()> {
        match self.child.try_wait() {
            Ok(Some(st)) => {
                self.exited = true;
                Ok(Some(st.code()))
            }
            Ok(None) => Ok(None),
            Err(_) => Err(()),
        }
    }
    fn terminate(&mut self) -> Result<(), ()> {
        // Python `terminate()` on Windows is TerminateProcess == kill; on
        // POSIX it is SIGTERM (to the group: the CLI is often a wrapper).
        #[cfg(unix)]
        if !self.exited && signal_group(self.child.id(), libc::SIGTERM) {
            return Ok(());
        }
        self.child.kill().map_err(|_| ())
    }
    fn kill_tree(&mut self) -> Result<(), ()> {
        #[cfg(windows)]
        if let Some(j) = &self.job {
            j.terminate();
        }
        #[cfg(unix)]
        if !self.exited {
            let _ = signal_group(self.child.id(), libc::SIGKILL);
        }
        self.child.kill().map_err(|_| ())
    }
    fn wait(&mut self, grace: f64) -> bool {
        let dur = std::time::Duration::from_secs_f64(grace.max(0.0));
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            self.exited = true;
            return true;
        }
        if block_until_exit(&self.child, dur) && matches!(self.child.try_wait(), Ok(Some(_))) {
            self.exited = true;
            return true;
        }
        false
    }
}

/// Block (no sleep-poll) until `child` exits or `dur` passes; `true` = exited.
/// The child is not reaped here: the caller's `try_wait` does that.
#[cfg(windows)]
fn block_until_exit(child: &Child, dur: std::time::Duration) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;
    let ms = u32::try_from(dur.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: the handle is owned by `child`, which outlives this call.
    unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), ms) == WAIT_OBJECT_0 }
}

/// Unix: a helper thread blocks in `waitid(WNOWAIT)` (does not reap, so the
/// pid cannot be reused) and signals over a channel; we `recv_timeout`.
#[cfg(unix)]
fn block_until_exit(child: &Child, dur: std::time::Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        // SAFETY: zeroed siginfo_t is a valid out-param; WNOWAIT leaves the child unreaped.
        let ok = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            ) == 0
        };
        let _ = tx.send(ok);
    });
    rx.recv_timeout(dur).unwrap_or(false)
}

/// Signal the child's process group (`setsid`/`process_group(0)` made the
/// child its own leader, so pgid == pid). `false` if the group is gone.
#[cfg(unix)]
fn signal_group(pid: u32, sig: libc::c_int) -> bool {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pgid <= 1 {
        return false; // never signal pgid 0/1 (own group / init)
    }
    // SAFETY: plain syscall on a positive pgid we created; no memory involved.
    unsafe { libc::killpg(pgid, sig) == 0 }
}

/// `path_var` plus the usual per-user CLI install folders: an app started from
/// Finder, a desktop file or autostart gets a PATH without them. Relative
/// entries are dropped so nothing is ever run from the working directory.
pub fn cli_search_path(
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(path_var?).collect();
    if let Some(h) = home {
        let user: &[&str] = if cfg!(windows) {
            &[".local/bin", "AppData/Roaming/npm", ".bun/bin"]
        } else {
            &[".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin"]
        };
        dirs.extend(user.iter().map(|d| h.join(d)));
        if let Ok(rd) = std::fs::read_dir(h.join(".nvm/versions/node")) {
            dirs.extend(rd.flatten().map(|v| v.path().join("bin")));
        }
    }
    if cfg!(unix) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(Into::into));
        // The Linux build inside WSL: Windows folders last, their CLIs are
        // Windows programs.
        dirs.sort_by_key(|d| d.starts_with("/mnt"));
    }
    std::env::join_paths(dirs.iter().filter(|d| d.is_absolute())).ok()
}

/// PATH lookup of a login CLI (`claude`, `codex`) without a shell. Windows
/// takes `.exe` then `.cmd`; the bare name there is npm's sh script.
pub fn which_in(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    let names = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(path_var?)
        .flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>())
        .find(|p| is_exec(p))
}

fn is_exec(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Default login argv: `<cli> auth login` (claude) / `<cli> login` (codex).
pub fn discover_login_argv(
    provider: &str,
    suffix: &[String],
    path_var: Option<&std::ffi::OsStr>,
) -> Option<Vec<String>> {
    let exe = which_in(provider, path_var)?;
    let mut v = vec![exe.to_string_lossy().into_owned()];
    if suffix.is_empty() && provider == "codex" {
        v.push("login".into());
    } else {
        v.extend(suffix.iter().cloned());
    }
    Some(v)
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    pub const CREATE_SUSPENDED: u32 = 0x0000_0004;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// Resume the suspended initial thread (NTSTATUS >= 0 is success).
    pub fn resume(child: &Child) -> std::io::Result<()> {
        let ph = HANDLE(child.as_raw_handle());
        // SAFETY:  is the live process handle owned by .
        let st = unsafe { NtResumeProcess(ph) };
        if st >= 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("NtResumeProcess {st:#x}")))
        }
    }

    /// Owned job handle; KILL_ON_JOB_CLOSE so dropping it also ends the tree.
    pub struct Job(HANDLE);
    // SAFETY: a job HANDLE is a kernel object reference usable from any thread.
    unsafe impl Send for Job {}

    impl Job {
        /// `None` when the OS refuses (e.g. already in a non-nestable job);
        /// the direct-child kill still works then.
        pub fn assign(child: &Child) -> Option<Self> {
            // SAFETY: null name/attributes are valid; result checked.
            let h = unsafe { CreateJobObjectW(None, None) }.ok()?;
            let job = Job(h);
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
            let ph = HANDLE(child.as_raw_handle());
            // SAFETY: both handles are live; the child handle is borrowed only.
            unsafe { AssignProcessToJobObject(job.0, ph) }.ok()?;
            Some(job)
        }
        pub fn terminate(&self) {
            // SAFETY: owned live job handle.
            let _ = unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: owned handle, closed exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// ailogin.py:716-731 — forward slashes: the interop layer eats
/// backslashes as escapes and `wslpath` then exits 1 (the w02 defect).
pub fn wslpath_arg(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/")
}

/// Production [`WslPath`]: `wsl.exe wslpath -a -u <root>` with a 10 s cap
/// (ailogin.py:716-731), argv only, no window.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealWslPath;

impl WslPath for RealWslPath {
    fn to_wsl(&self, root: &Path) -> Option<String> {
        if !cfg!(windows) {
            return None; // unix: wsl.exe is never called
        }
        let arg = wslpath_arg(root);
        if arg.starts_with('-') {
            return None; // never let a path be parsed as a wsl/wslpath option
        }
        run_wsl(&["wslpath", "-a", "-u", &arg], 10)
    }

    fn find_cli(&self, name: &str) -> Option<String> {
        if !cfg!(windows) || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        // /mnt/ hits are Windows shims seen through interop. The marker keeps
        // profile output (motd) out of the answer.
        // ponytail: nvm inside WSL is not searched (its `node` would be missing
        // in the sandboxed HOME); such setups set AI_LOGIN_CMD_*.
        let script = format!(
            "PATH=\"$PATH:$HOME/.local/bin:$HOME/.npm-global/bin:/usr/local/bin\"; \
             echo \"nwcli:$(type -aP {name} | grep -v ^/mnt/ | head -n1)\""
        );
        run_wsl(&["-e", "bash", "-lc", &script], 20)?
            .lines()
            .find_map(|l| l.strip_prefix("nwcli:"))
            .filter(|p| p.starts_with('/'))
            .map(String::from)
    }
}

/// `wsl.exe <args>` without a window; trimmed stdout, `None` on failure or
/// after `secs`.
fn run_wsl(args: &[&str], secs: u64) -> Option<String> {
    let mut cmd = Command::new("wsl.exe");
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out); // EOF == process exit
        let _ = tx.send(out);
    });
    let Ok(out) = rx.recv_timeout(std::time::Duration::from_secs(secs)) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    if !child.wait().ok()?.success() {
        return None;
    }
    let s = out.trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn which_and_discover_use_fake_path() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("codex");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(d.path().join("claude"), "x").unwrap(); // not executable
        let p = std::env::join_paths([d.path()]).unwrap();
        assert_eq!(which_in("codex", Some(&p)), Some(exe.clone()));
        assert_eq!(which_in("claude", Some(&p)), None);
        let a = discover_login_argv("codex", &[], Some(&p)).unwrap();
        assert_eq!(a[1], "login");
        assert_eq!(discover_login_argv("claude", &[], Some(&p)), None);
    }

    #[test]
    fn no_signal_after_exit_seen() {
        let d = tempfile::tempdir().unwrap();
        let argv: Vec<String> = ["/bin/sh", "-c", "exit 0"].map(String::from).to_vec();
        let mut c = RealLauncher
            .spawn(&argv, &BTreeMap::new(), d.path(), false)
            .unwrap();
        assert!(c.wait(5.0));
        // red before: `exited` flag absent; kill_tree/terminate re-signalled the stale pgid.
        c.terminate().unwrap();
        c.kill_tree().unwrap();
    }

    #[test]
    fn exited_flag_set_by_poll() {
        let d = tempfile::tempdir().unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let _ = d;
        let mut rc = RealChild {
            child,
            exited: false,
        };
        assert!(!rc.exited);
        let _ = rc.poll();
        assert!(rc.exited);
    }

    #[test]
    fn kill_tree_takes_grandchild_group() {
        let d = tempfile::tempdir().unwrap();
        let l = RealLauncher;
        let argv: Vec<String> = ["/bin/sh", "-c", "sleep 30 & wait"]
            .map(String::from)
            .to_vec();
        let mut c = l.spawn(&argv, &BTreeMap::new(), d.path(), false).unwrap();
        assert_eq!(c.poll(), Ok(None));
        c.kill_tree().unwrap();
        assert!(c.wait(5.0));
    }
}

#[cfg(test)]
mod arg_tests {
    use super::*;

    #[test]
    fn leading_dash_root_is_not_passed_to_wsl() {
        // On non-Windows to_wsl is always None; on Windows the guard trips.
        assert_eq!(RealWslPath.to_wsl(Path::new("-d evil")), None);
        assert!(wslpath_arg(Path::new("-x")).starts_with('-'));
    }
}
