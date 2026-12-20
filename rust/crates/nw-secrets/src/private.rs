//! Owner-only atomic file writer shared by the secret envelope and the account vault.
//!
//! Wave 5C C3 (B14 #2 #3): random tmp name + `create_new` (a stale or pre-planted tmp is never
//! reused or followed), mode 0600 from the first byte on unix, protected owner-only DACL on
//! Windows (applied to the tmp file BEFORE any data is written, so the rename carries it).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `<dir>/<file>.<random>.tmp` in the same directory as `path` (same volume => atomic rename).
fn random_tmp(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "secret".into());
    let tmp = format!("{name}.{}.tmp", uuid::Uuid::new_v4().simple());
    match path.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(d) => d.join(tmp),
        None => PathBuf::from(tmp),
    }
}

/// Atomically write `bytes` to `path`, readable by the current user only.
/// Parent dirs are created. The tmp file is removed on any failure.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = random_tmp(path);
    let res = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(windows)]
        acl::restrict_to_owner(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        // std::fs::rename = MoveFileExW(MOVEFILE_REPLACE_EXISTING) on Windows: atomic replace.
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        return res;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Best effort (belt and braces; the tmp was already 0600).
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// True when only the current user can access `path`: unix = no group/other mode bits;
/// Windows = protected DACL with exactly one allow ACE for the current user's SID.
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(fs::metadata(path)?.permissions().mode() & 0o077 == 0)
    }
    #[cfg(windows)]
    {
        acl::dacl_is_owner_only(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(false)
    }
}

#[cfg(windows)]
mod acl {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, AclSizeInformation,
        AddAccessAllowedAce, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;

    fn win_err(e: windows::core::Error) -> io::Error {
        io::Error::other(e.to_string())
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// 8-aligned buffer holding a `TOKEN_USER` (the SID lives inside it).
    struct OwnerSid(Vec<u64>);

    impl OwnerSid {
        fn current() -> io::Result<Self> {
            let mut tok = HANDLE::default();
            // SAFETY: pseudo-handle from GetCurrentProcess; `tok` is a valid out-pointer.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }
                .map_err(win_err)?;
            let mut need = 0u32;
            // SAFETY: size query only (no buffer); the expected failure just fills `need`.
            let _ = unsafe { GetTokenInformation(tok, TokenUser, None, 0, &mut need) };
            let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
            // SAFETY: `buf` is writable for `buf.len()*8` bytes and 8-aligned.
            let r = unsafe {
                GetTokenInformation(
                    tok,
                    TokenUser,
                    Some(buf.as_mut_ptr().cast()),
                    (buf.len() * 8) as u32,
                    &mut need,
                )
            };
            // SAFETY: `tok` was opened above and is closed exactly once.
            let _ = unsafe { CloseHandle(tok) };
            r.map_err(win_err)?;
            Ok(Self(buf))
        }

        fn sid(&self) -> PSID {
            // SAFETY: GetTokenInformation(TokenUser) filled a TOKEN_USER at the start of the
            // buffer; the buffer is 8-aligned and outlives the returned (borrowed) PSID use.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    /// Replace the DACL of `path` with a single allow-all ACE for the current user and
    /// block inheritance (protected DACL).
    pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
        let owner = OwnerSid::current()?;
        let psid = owner.sid();
        // SAFETY: `psid` is a valid SID inside `owner`.
        let sid_len = unsafe { GetLengthSid(psid) } as usize;
        let len = (size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid_len)
            .next_multiple_of(4);
        let mut abuf = vec![0u32; len / 4];
        let pacl = abuf.as_mut_ptr().cast::<ACL>();
        // SAFETY: `abuf` is a 4-aligned writable buffer of `len` bytes, big enough for the
        // ACL header plus one ACCESS_ALLOWED_ACE carrying `sid_len` SID bytes.
        unsafe {
            InitializeAcl(pacl, len as u32, ACL_REVISION).map_err(win_err)?;
            AddAccessAllowedAce(pacl, ACL_REVISION, FILE_ALL_ACCESS.0, psid).map_err(win_err)?;
        }
        let w = wide(path);
        // SAFETY: `w` is NUL-terminated and alive; `pacl` points at the initialised ACL.
        let rc = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(pacl.cast_const()),
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        Ok(())
    }

    /// Read the DACL back: protected, exactly one ACCESS_ALLOWED ACE, SID == current user.
    pub fn dacl_is_owner_only(path: &Path) -> io::Result<bool> {
        let owner = OwnerSid::current()?;
        let w = wide(path);
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: out-pointers are valid locals; `w` is NUL-terminated.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut pdacl as *mut *mut ACL),
                None,
                &mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        let res = (|| -> io::Result<bool> {
            let mut ctl = 0u16;
            let mut rev = 0u32;
            // SAFETY: `sd` was returned by GetNamedSecurityInfoW.
            unsafe { GetSecurityDescriptorControl(sd, &mut ctl, &mut rev) }.map_err(win_err)?;
            let protected = ctl & SE_DACL_PROTECTED.0 != 0;
            if pdacl.is_null() {
                return Ok(false); // NULL DACL = everyone has full access
            }
            let mut info = ACL_SIZE_INFORMATION::default();
            // SAFETY: `pdacl` lives inside `sd`; `info` is the right size for this class.
            unsafe {
                GetAclInformation(
                    pdacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                    size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            }
            .map_err(win_err)?;
            if info.AceCount != 1 {
                return Ok(false);
            }
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: index 0 < AceCount; `ace` receives a pointer into the ACL.
            unsafe { GetAce(pdacl, 0, &mut ace) }.map_err(win_err)?;
            let a = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: the ACE is ACCESS_ALLOWED-shaped when AceType == 0; SidStart is the
            // first DWORD of the embedded SID.
            let (ty, ace_sid) = unsafe {
                (
                    (*a).Header.AceType,
                    PSID(std::ptr::addr_of!((*a).SidStart).cast_mut().cast()),
                )
            };
            // SAFETY: both SIDs are valid for the duration of the call.
            let same = unsafe { EqualSid(ace_sid, owner.sid()) }.is_ok();
            Ok(protected && ty == 0 && same)
        })();
        // SAFETY: `sd` is the LocalAlloc'd descriptor from GetNamedSecurityInfoW, freed once.
        let _ = unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        res
    }
}
