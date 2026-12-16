//! nw-acct: tools/aiacct.py as `net-watch acct <verb> ...`.
//! Owner: W4-ACCT (wave 4). Public signatures are CONTROLLER-FROZEN.

mod cli;
mod cmds;
mod diag;
mod util;

pub use cmds::Net;

use nw_core::Config;
use nw_providers::{AiHttp, HttpReply};
use nw_vault::{CliSource, FsCliSource, Identity, ReadStatus, SecretStore, StoreError};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::Path;

/// Everything `run_with` needs from the outside world.
pub struct Env<'a> {
    pub cfg: &'a Config,
    pub store: Box<dyn SecretStore>,
    pub src: &'a dyn CliSource,
    /// `usage` geo gate verdict (true = verified non-Iran egress).
    pub allowed: bool,
    pub http: &'a dyn AiHttp,
}

/// aiaccounts' durable identity seam over nw-providers.
pub struct ProvIdentity;

impl Identity for ProvIdentity {
    fn candidates(&self, provider: &str, cred: &Value, cred_path: Option<&str>) -> Vec<String> {
        nw_providers::cred_fingerprint_candidates(provider, cred, cred_path.map(Path::new))
    }
    fn is_durable(&self, fp: &str) -> bool {
        nw_providers::is_durable_fingerprint(fp)
    }
}

/// nw-secrets (DPAPI envelope) as the vault's byte store.
pub struct SecretsStore(pub nw_secrets::Secrets);

impl SecretStore for SecretsStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        let r = self.0.read_secret_ex(path);
        let st = match r.status {
            nw_secrets::Status::Ok => ReadStatus::Ok,
            nw_secrets::Status::Absent => ReadStatus::Absent,
            nw_secrets::Status::Unreadable => ReadStatus::Unreadable,
            nw_secrets::Status::Error => ReadStatus::Error,
        };
        (r.data, st)
    }
    fn write(&self, path: &Path, data: &[u8], allow: bool) -> Result<(), StoreError> {
        match self.0.write_secret(path, data, allow) {
            Ok(_) => Ok(()),
            Err(nw_secrets::WriteError::Unreadable(_)) => Err(StoreError::Unreadable),
            Err(nw_secrets::WriteError::Verification(_)) => Err(StoreError::Verification),
            Err(nw_secrets::WriteError::Io(e)) => Err(StoreError::Io(e)),
        }
    }
}

/// Python `"%g" % x` for the common cases.
pub(crate) fn g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// `time.strftime("%H:%M:%S")` in local time.
pub(crate) fn clock_hms() -> String {
    let now = time::OffsetDateTime::now_utc();
    let l = time::UtcOffset::local_offset_at(now).map_or(now, |o| now.to_offset(o));
    format!("{:02}:{:02}:{:02}", l.hour(), l.minute(), l.second())
}

/// `e.strerror or "unknown"`.
pub(crate) fn os_reason(e: &std::io::Error) -> String {
    let s = e.to_string();
    let s = s.split(" (os error").next().unwrap_or("").to_string();
    if s.is_empty() { "unknown".into() } else { s }
}

/// aiacct.py:1257-1310 dispatch. Returns the exit code.
pub fn run_with(
    args: &[String],
    env: Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    input: &mut dyn BufRead,
) -> i32 {
    let parsed = match cli::parse(args, out, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let vault = nw_vault::Vault::open(env.cfg, env.store, Box::new(ProvIdentity));
    let c = cmds::Ctx {
        vault: &vault,
        cfg: env.cfg,
    };
    let net = Net {
        allowed: env.allowed,
        http: env.http,
    };
    let mut io = util::Io { out, err, input };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match parsed.cmd.as_str() {
        "list" => cmds::list(
            &mut io,
            &c,
            parsed.flag("full-ids"),
            parsed.val("provider"),
            parsed.flag("json"),
            parsed.float("watch"),
        ),
        "show" => cmds::show(&mut io, &c, parsed.pos(0)),
        "add" => cmds::add(
            &mut io,
            &c,
            parsed.pos(0),
            parsed.pos(1),
            parsed.val("from-file"),
        ),
        "remove" => cmds::remove(&mut io, &c, parsed.pos(0), parsed.flag("yes")),
        "rename" => cmds::rename(&mut io, &c, parsed.pos(0), parsed.pos(1)),
        "import" => cmds::import(&mut io, &c, env.src),
        "usage" => cmds::usage(&mut io, &c, &net, parsed.pos(0)),
        "providers" => cmds::providers(&mut io, parsed.flag("hints")),
        "doctor" => diag::doctor(&mut io, &c, env.src),
        _ => diag::repair(&mut io, &c, env.src, parsed.flag("yes")),
    }));
    match r {
        Ok(code) => code,
        Err(_) => {
            // Never print the panic payload: this stack holds credentials.
            let _ = writeln!(
                io.err,
                "aiacct: unexpected internal error (panic). No details are printed because this stack can hold credential values; re-run with the vault path set to a copy if you need to debug."
            );
            util::EXIT_FAIL
        }
    }
}

/// No egress evidence in this build: `usage` is gated off (deferred).
struct NoHttp;

impl AiHttp for NoHttp {
    fn request(
        &self,
        _m: &str,
        _u: &str,
        _h: &[(String, String)],
        _b: Option<&[u8]>,
        _t: f64,
    ) -> HttpReply {
        HttpReply::offline("offline")
    }
}

/// Run with the arguments AFTER `acct` (e.g. `["list"]`). Returns the process
/// exit code aiacct.py would return. Prints to stdout/stderr like aiacct.py.
pub fn run(args: Vec<String>) -> i32 {
    let cfg = Config::load_default();
    let store = SecretsStore(nw_secrets::Secrets::from_config(&cfg));
    let src = FsCliSource::new(cfg.clone());
    let env = Env {
        cfg: &cfg,
        store: Box::new(store),
        src: &src,
        allowed: false,
        http: &NoHttp,
    };
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let stdin = std::io::stdin();
    let code = run_with(
        &args,
        env,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        &mut stdin.lock(),
    );
    std::panic::set_hook(prev);
    code
}

#[cfg(test)]
mod tests;
