//! Win32 side of nw-netprobe (Windows only). Every function here is total:
//! failures become `None`/`Err`/`false`, never a panic.

use std::io::Read;
use std::mem::size_of;
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToAlias, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
    GetAdaptersAddresses, GetBestRoute, ICMP_ECHO_REPLY, IP_ADAPTER_ADDRESSES_LH, IP_SUCCESS,
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, MIB_IPFORWARDROW,
};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};

use crate::{GATEWAY_PAYLOAD, PING_PAYLOAD, dword_from_ipv4, ipv4_from_dword};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// netfast.py:234 `route print -4` timeout.
const ROUTE_PRINT_TIMEOUT: Duration = Duration::from_secs(3);
/// netfast.py:182 `create_unicode_buffer(256)`.
const ALIAS_LEN: usize = 256;

/// netfast.py:192 `_best_route`.
pub(crate) fn best_route(dest: Ipv4Addr) -> (Option<String>, Option<u32>) {
    let mut row = MIB_IPFORWARDROW::default();
    // SAFETY: `row` is a valid, writable MIB_IPFORWARDROW owned by this frame.
    let rc = unsafe { GetBestRoute(dword_from_ipv4(dest), None, &mut row) };
    if rc != ERROR_SUCCESS.0 {
        return (None, None);
    }
    let hop = ipv4_from_dword(row.dwForwardNextHop);
    let gw = (!hop.is_unspecified()).then(|| hop.to_string());
    (gw, Some(row.dwForwardIfIndex))
}

/// netfast.py:165 `_adapter_alias`.
pub(crate) fn adapter_alias(if_index: u32) -> Option<String> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: `luid` is a valid out pointer for the duration of the call.
    if unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) } != ERROR_SUCCESS {
        return None;
    }
    let mut buf = [0u16; ALIAS_LEN];
    // SAFETY: `luid` was filled above; `buf` is a writable slice whose length
    // the wrapper passes as the character count.
    if unsafe { ConvertInterfaceLuidToAlias(&luid, &mut buf) } != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]);
    (!s.is_empty()).then_some(s)
}

/// netfast.py:229 `route print -4`, hidden window, 3 s cap; None on failure.
pub(crate) fn route_print() -> Option<String> {
    let mut child = Command::new("route")
        .args(["print", "-4"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let out = rx.recv_timeout(ROUTE_PRINT_TIMEOUT).ok();
    if out.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    out
}

/// Owned ICMP handle, closed on drop.
struct Icmp(HANDLE);

impl Icmp {
    fn open() -> Option<Self> {
        // SAFETY: no arguments; the wrapper maps NULL/INVALID_HANDLE_VALUE to Err.
        let h = unsafe { IcmpCreateFile() }.ok()?;
        // Belt and braces: a pointer-sized all-ones handle is failure too.
        if h.is_invalid() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        Some(Self(h))
    }

    /// One echo: Ok(Some(rtt)) on success, Ok(None) when lost (timeout or
    /// non-success status); the reason string is for `icmp_probe`.
    fn echo(&self, dest: Ipv4Addr, payload: &[u8], timeout_ms: u32) -> (Option<u32>, String) {
        let reply_size = size_of::<ICMP_ECHO_REPLY>() + payload.len() + 32;
        // u64 backing keeps the reply struct (which holds pointers) aligned.
        let mut reply = vec![0u64; reply_size.div_ceil(8)];
        let Ok(req_len) = u16::try_from(payload.len()) else {
            return (None, "payload too large".into());
        };
        // SAFETY: handle is open; request buffer is `req_len` readable bytes;
        // reply buffer is at least `reply_size` writable, 8-aligned bytes.
        let count = unsafe {
            IcmpSendEcho(
                self.0,
                dword_from_ipv4(dest),
                payload.as_ptr().cast(),
                req_len,
                None,
                reply.as_mut_ptr().cast(),
                reply_size as u32,
                timeout_ms,
            )
        };
        if count == 0 {
            // SAFETY: reads the calling thread's last-error value.
            let err = unsafe { GetLastError() }.0;
            return (None, format!("no reply (win32 error {err})"));
        }
        // SAFETY: count > 0 means the API wrote at least one ICMP_ECHO_REPLY at
        // the start of the aligned buffer.
        let r = unsafe { &*reply.as_ptr().cast::<ICMP_ECHO_REPLY>() };
        if r.Status != IP_SUCCESS {
            return (None, format!("reply status {}", r.Status));
        }
        (Some(r.RoundTripTime), format!("rtt {} ms", r.RoundTripTime))
    }
}

impl Drop for Icmp {
    fn drop(&mut self) {
        // SAFETY: handle came from IcmpCreateFile and is closed exactly once.
        let _ = unsafe { IcmpCloseHandle(self.0) };
    }
}

/// netfast.py:313 `_icmp_probe` (address already validated by the caller).
pub(crate) fn icmp_probe(dest: Ipv4Addr, timeout_ms: u32) -> (bool, String) {
    let Some(icmp) = Icmp::open() else {
        return (false, "IcmpCreateFile failed".into());
    };
    let (rtt, why) = icmp.echo(dest, GATEWAY_PAYLOAD, timeout_ms);
    (rtt.is_some(), why)
}

/// `count` echoes on one handle; Err only when the ICMP handle cannot open.
pub(crate) fn echo_series(
    dest: Ipv4Addr,
    count: u32,
    timeout_ms: u32,
) -> Result<Vec<Option<u32>>, String> {
    let icmp = Icmp::open().ok_or_else(|| "IcmpCreateFile failed".to_string())?;
    Ok((0..count.max(1))
        .map(|_| icmp.echo(dest, PING_PAYLOAD, timeout_ms).0)
        .collect())
}

/// One entry per operational adapter: its FIRST DNS server if that is IPv4,
/// else None — what core.py:2401's regex captured from `ipconfig /all`
/// (only the "DNS Servers" line, and only an IPv4 literal; disconnected
/// adapters list no DNS servers there).
pub(crate) fn first_dns_per_up_adapter() -> Vec<Option<Ipv4Addr>> {
    let flags = GAA_FLAG_SKIP_UNICAST
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: `buf` is `size` writable, 8-aligned bytes; `size` is in/out.
        let rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC.0),
                flags,
                None,
                Some(buf.as_mut_ptr().cast()),
                &mut size,
            )
        };
        if rc == ERROR_SUCCESS.0 {
            ok = true;
            break;
        }
        if rc != ERROR_BUFFER_OVERFLOW.0 {
            return Vec::new();
        }
    }
    if !ok {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut p = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !p.is_null() {
        // SAFETY: `p` is the list head inside `buf` or a `Next` link the API
        // wrote; `buf` outlives this loop.
        let a = unsafe { &*p };
        if a.OperStatus == IfOperStatusUp {
            out.push(first_dns_v4(a));
        }
        p = a.Next;
    }
    out
}

fn first_dns_v4(a: &IP_ADAPTER_ADDRESSES_LH) -> Option<Ipv4Addr> {
    if a.FirstDnsServerAddress.is_null() {
        return None;
    }
    // SAFETY: non-null list node written by GetAdaptersAddresses.
    let dns = unsafe { &*a.FirstDnsServerAddress };
    let sa = dns.Address.lpSockaddr;
    if sa.is_null() || (dns.Address.iSockaddrLength as usize) < size_of::<SOCKADDR_IN>() {
        return None;
    }
    // SAFETY: non-null sockaddr of at least SOCKADDR_IN size.
    if unsafe { (*sa).sa_family } != AF_INET {
        return None;
    }
    // SAFETY: family is AF_INET and length was checked, so it is a SOCKADDR_IN.
    let sin = unsafe { &*sa.cast::<SOCKADDR_IN>() };
    // SAFETY: every IN_ADDR union view is a plain 4-byte integer.
    Some(ipv4_from_dword(unsafe { sin.sin_addr.S_un.S_addr }))
}
