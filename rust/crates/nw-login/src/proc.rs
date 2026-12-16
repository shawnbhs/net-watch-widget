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
            cmd.creation_flags(if console {
                CREATE_NEW_CONSOLE
            } else {
                CREATE_NO_WINDOW
            });
        }
        #[cfg(not(windows))]
        let _ = console;
        let child = cmd.spawn()?;
        #[cfg(windows)]
        {
            let job = job::Job::assign(&child);
            Ok(Box::new(RealChild { child, job }))
        }
        #[cfg(not(windows))]
        Ok(Box::new(RealChild { child }))
    }
}

impl ChildProc for RealChild {
    fn poll(&mut self) -> Result<Option<Option<i32>>, ()> {
        match self.child.try_wait() {
            Ok(Some(st)) => Ok(Some(st.code())),
            Ok(None) => Ok(None),
            Err(_) => Err(()),
        }
    }
    fn terminate(&mut self) -> Result<(), ()> {
        // Python `terminate()` on Windows is TerminateProcess == kill; on
        // POSIX it is SIGTERM. std has no SIGTERM; kill the direct child.
        self.child.kill().map_err(|_| ())
    }
    fn kill_tree(&mut self) -> Result<(), ()> {
        #[cfg(windows)]
        if let Some(j) = &self.job {
            j.terminate();
        }
        self.child.kill().map_err(|_| ())
    }
    fn wait(&mut self, grace: f64) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(grace.max(0.0));
        loop {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return true;
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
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
            return None;
        }
        let arg = wslpath_arg(root);
        let mut cmd = Command::new("wsl.exe");
        cmd.args(["wslpath", "-a", "-u", &arg])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().ok()?;
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    if !st.success() {
                        return None;
                    }
                    let mut out = String::new();
                    use std::io::Read;
                    child.stdout.take()?.read_to_string(&mut out).ok()?;
                    let s = out.trim().to_string();
                    return (!s.is_empty()).then_some(s);
                }
                Ok(None) if std::time::Instant::now() < end => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                _ => {
                    let _ = child.kill();
                    return None;
                }
            }
        }
    }
}
