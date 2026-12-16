//! Real Windows launcher: plain PowerShell via `std::process` (no window) and
//! elevated PowerShell via `ShellExecuteExW` verb `runas` (one UAC prompt).
//! Replaces core.py:2453-2502 (`_ps`, `_ps_elevated`); the Python build went
//! through an outer `Start-Process -Verb RunAs` shell, this calls the same
//! Win32 API directly and reads the exit code itself.

use crate::{Elevated, Powershell, powershell_args};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ERROR_CANCELLED: u32 = 1223;

/// Production [`Powershell`]. `owner_hwnd` (raw HWND, 0 = none) parents the
/// UAC prompt so it comes to the foreground instead of flashing in the taskbar.
#[derive(Debug, Clone, Copy, Default)]
pub struct WinPowershell {
    pub owner_hwnd: isize,
}

/// `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` from
/// GetSystemDirectoryW — never a PATH lookup, so the binary that gets admin
/// rights cannot be planted earlier on PATH.
fn powershell_exe() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: buffer is valid and its length is passed by the wrapper.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let sys = if n > 0 && n < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    } else {
        PathBuf::from(r"C:\Windows\System32")
    };
    sys.join(r"WindowsPowerShell\v1.0\powershell.exe")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Win32 code inside an `HRESULT_FROM_WIN32` value, else the raw HRESULT bits.
fn win32_code(hr: i32) -> u32 {
    let u = hr as u32;
    if u & 0xFFFF_0000 == 0x8007_0000 {
        u & 0xFFFF
    } else {
        u
    }
}

impl Powershell for WinPowershell {
    fn run(&self, script: &str, timeout: Duration) -> (i32, String) {
        let args = [
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &crate::encode_command(script),
        ];
        let mut child = match Command::new(powershell_exe())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return (-1, String::new()),
        };
        let Some(mut out) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return (-1, String::new());
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            let _ = tx.send(b);
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(30))
                }
                _ => break None,
            }
        };
        let Some(status) = status else {
            let _ = child.kill();
            let _ = child.wait();
            return (-1, String::new());
        };
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1));
        let bytes = rx.recv_timeout(left).unwrap_or_default();
        (
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&bytes).trim().to_string(),
        )
    }

    fn run_elevated(&self, script: &str, timeout: Duration) -> Elevated {
        let file = wide(&powershell_exe().to_string_lossy());
        let params = wide(&powershell_args(script));
        // SAFETY: COM init for ShellExecuteEx on this thread; balanced below
        // only when it succeeded (S_OK / S_FALSE).
        let com_ok =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                .is_ok();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: HWND(self.owner_hwnd as *mut core::ffi::c_void),
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: `info` is fully initialised; `file`/`params` outlive the call.
        let launched = unsafe { ShellExecuteExW(&mut info) };
        let res = match launched {
            Err(e) => {
                let code = win32_code(e.code().0);
                if code == ERROR_CANCELLED {
                    Elevated::Cancelled
                } else {
                    Elevated::LaunchFailed(code)
                }
            }
            Ok(()) if info.hProcess.is_invalid() => Elevated::Exit(-1),
            Ok(()) => {
                let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
                // SAFETY: hProcess is a live handle we own (SEE_MASK_NOCLOSEPROCESS).
                let waited = unsafe { WaitForSingleObject(info.hProcess, ms) };
                let mut code = 0u32;
                let got = waited == WAIT_OBJECT_0
                    // SAFETY: same handle, valid out pointer.
                    && unsafe { GetExitCodeProcess(info.hProcess, &mut code) }.is_ok();
                // SAFETY: closing the handle we own exactly once.
                let _ = unsafe { CloseHandle(info.hProcess) };
                // Timeout leaves the elevated child running (we cannot and
                // should not kill it); Python reported -1 in that case too.
                if got {
                    Elevated::Exit(code as i32)
                } else {
                    Elevated::Exit(-1)
                }
            }
        };
        if com_ok {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hresult_to_win32() {
        assert_eq!(win32_code(0x8007_04C7_u32 as i32), ERROR_CANCELLED);
        assert_eq!(win32_code(0x8000_4005_u32 as i32), 0x8000_4005);
    }

    #[test]
    fn powershell_path_is_absolute_system32() {
        let p = powershell_exe();
        assert!(p.is_absolute());
        assert!(p.ends_with(r"WindowsPowerShell\v1.0\powershell.exe"));
    }

    /// Read-only live check (lists adapters, changes nothing, no UAC):
    /// `cargo test -p nw-netcut -- --ignored`.
    #[test]
    #[ignore]
    fn live_list_adapters() {
        let (rc, out) = WinPowershell::default().run(crate::LIST_SCRIPT, crate::PS_TIMEOUT);
        assert_eq!(rc, 0, "{out}");
        let skip: Vec<String> = crate::NET_SKIP_DEFAULT
            .split(';')
            .map(str::to_string)
            .collect();
        eprintln!("raw={out}\nparsed={:?}", crate::parse_adapters(&out, &skip));
    }

    /// Read-only live check that the generated payloads parse and resolve each
    /// name exactly: every `-Confirm:$false` gets `-WhatIf`, nothing changes.
    #[test]
    #[ignore]
    fn live_whatif_payloads() {
        let ps = WinPowershell::default();
        let (_, out) = ps.run(crate::LIST_SCRIPT, crate::PS_TIMEOUT);
        let names: Vec<String> = crate::parse_adapters(&out, &[])
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert!(!names.is_empty());
        let whatif = |s: String| {
            s.replace("-Confirm:$false", "-Confirm:$false -WhatIf")
                .replace("netsh wlan set", "netsh wlan show")
        };
        let (rc, out) = ps.run(&whatif(crate::cut_script(&names)), crate::PS_TIMEOUT);
        eprintln!("cut rc={rc}\n{out}");
        assert_eq!(rc, 0);
        let (rc, out) = ps.run(&whatif(crate::restore_script(&names)), crate::PS_TIMEOUT);
        eprintln!("restore rc={rc}\n{out}");
        // A wildcard-looking name that does not exist must FAIL under Stop
        // (escaped literal), not silently match nothing / something else.
        let (rc, _) = ps.run(
            &whatif(crate::cut_script(&["Ethernet*".to_string()])),
            crate::PS_TIMEOUT,
        );
        assert_ne!(rc, 0);
    }
}
