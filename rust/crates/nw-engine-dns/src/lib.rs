//! nw-engine-dns: DNS verbs, store and the `dns` message. Owner: T4.
//!
//! `handle` only queues. A dispatcher thread validates commands in order and
//! runs the slow ones on job threads. Outside effects sit behind [`Probes`]
//! and [`DnsBackend`].

mod doh;
mod store;
mod view;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nw_bus::{EngineSide, Shared};
use nw_dns::{BenchRow, Cause, Diagnosis, Resolver, SiteRow, Verdict};
use nw_dnsctl::{Change, DnsBackend, SiteRule, Snapshot, Target};
use nw_netprobe::LinkState;
use parking_lot::Mutex;
use serde_json::{Value, json};

use store::{Custom, Rule, Store};

/// How often the cheap [`Probes::fingerprint`] is compared.
const REFRESH_EVERY: Duration = Duration::from_secs(10);
/// Longest a stop request goes unnoticed by the dispatcher.
const STOP_SLICE: Duration = Duration::from_millis(100);
const JOIN_BUDGET: Duration = Duration::from_secs(5);
const NAME_MAX: usize = 40;
const BLOCKED: &str = "Outside DNS is blocked on this network";

const VERBS: [&str; 13] = [
    "dns_refresh",
    "dns_apply",
    "dns_auto",
    "dns_previous",
    "dns_add",
    "dns_remove",
    "dns_bench",
    "dns_site",
    "dns_diagnose",
    "dns_rule_add",
    "dns_rule_remove",
    "dns_profile_set",
    "dns_encrypt",
];

// ---------------------------------------------------------------- effects

/// Everything read-only the engine needs from outside; faked in tests.
trait Probes: Send + Sync {
    fn presets(&self) -> Vec<Resolver>;
    fn valid_domain(&self, s: &str) -> Option<String>;
    fn parse_servers(&self, s: &str) -> Result<Vec<IpAddr>, String>;
    fn bench(&self, rs: &[Resolver], each: &(dyn Fn(BenchRow) + Sync));
    fn site_test(&self, host: &str, rs: &[Resolver], each: &(dyn Fn(SiteRow) + Sync));
    fn diagnose(&self, host: Option<&str>, system: &[IpAddr], gateway: Option<IpAddr>)
    -> Diagnosis;
    fn link(&self) -> LinkState;
    /// Cheap summary of network and DNS. The costly backend read (PowerShell on
    /// Windows) only runs when it changes.
    fn fingerprint(&self) -> String {
        format!("{:?}", self.link().key())
    }
}

struct Real;

impl Probes for Real {
    fn presets(&self) -> Vec<Resolver> {
        nw_dns::presets()
    }
    fn valid_domain(&self, s: &str) -> Option<String> {
        nw_dns::valid_domain(s)
    }
    fn parse_servers(&self, s: &str) -> Result<Vec<IpAddr>, String> {
        nw_dns::parse_servers(s)
    }
    fn bench(&self, rs: &[Resolver], each: &(dyn Fn(BenchRow) + Sync)) {
        nw_dns::bench(rs, each);
    }
    fn site_test(&self, host: &str, rs: &[Resolver], each: &(dyn Fn(SiteRow) + Sync)) {
        nw_dns::site_test(host, rs, each);
    }
    fn diagnose(
        &self,
        host: Option<&str>,
        system: &[IpAddr],
        gateway: Option<IpAddr>,
    ) -> Diagnosis {
        nw_dns::diagnose(host, system, gateway)
    }
    fn link(&self) -> LinkState {
        nw_netprobe::link_state()
    }
    fn fingerprint(&self) -> String {
        format!("{:?} {:?}", self.link().key(), nw_netprobe::dns_servers())
    }
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy, PartialEq)]
enum Busy {
    Apply,
    Bench,
    Site,
    Diagnose,
    Rules,
}

impl Busy {
    fn label(self) -> &'static str {
        match self {
            Busy::Apply => "apply",
            Busy::Bench => "bench",
            Busy::Site => "site",
            Busy::Diagnose => "diagnose",
            Busy::Rules => "rules",
        }
    }
}

/// Longer than an administrator prompt and its script can take.
const LATE: Duration = Duration::from_secs(300);

struct Site {
    host: String,
    rows: Vec<SiteRow>,
    done: bool,
}

struct State {
    store: Store,
    /// DNS from before a change whose end was not seen (crash or timeout).
    crashed: Option<Snapshot>,
    /// Until then a leftover administrator step may still change the DNS.
    late_until: Instant,
    current: Snapshot,
    link: LinkState,
    busy: Option<Busy>,
    notice: Option<(&'static str, String)>,
    bench: BTreeMap<String, BenchRow>,
    site: Option<Site>,
    /// Identifies the newest site check; older ones are ignored.
    site_run: u64,
    /// With the site it was about, if any.
    diagnosis: Option<(Option<String>, Diagnosis)>,
    /// Bumped by every DNS change so a slower refresh cannot undo it.
    changes: u64,
}

impl State {
    fn recover(&mut self, live: &Snapshot) {
        let Some(before) = self.crashed.take() else {
            return;
        };
        if !view::same(&before, live) {
            self.keep(before);
        } else if Instant::now() < self.late_until {
            self.crashed = Some(before);
            return;
        }
        self.store.data.pending = None;
        if let Err(e) = self.store.save() {
            log::warn!("dns: {e}");
        }
    }

    fn keep(&mut self, before: Snapshot) {
        let old = self.store.data.previous.take();
        self.store.data.previous = Some(view::remember(old, before));
    }

    fn finish(&mut self, notice: Option<(&'static str, String)>) {
        self.busy = None;
        self.notice = notice;
    }
}

struct Inner {
    probes: Arc<dyn Probes>,
    backend: Arc<dyn DnsBackend>,
    presets: Vec<Resolver>,
    state: Mutex<State>,
    /// Fingerprint of the last successful read.
    seen: Mutex<String>,
    /// Fingerprint the AI gate was last closed for.
    gated: Mutex<String>,
    jobs: Mutex<Vec<JoinHandle<()>>>,
    bus: EngineSide,
    shared: Arc<Shared>,
}

// ---------------------------------------------------------------- engine

pub struct DnsEngine {
    commands: Sender<Value>,
    dispatcher: Option<JoinHandle<()>>,
    inner: Option<Arc<Inner>>,
}

impl DnsEngine {
    /// Join threads (call after `shared.stop.set()`), bounded wait.
    pub fn join(self) {
        drop(self.commands);
        let deadline = Instant::now() + JOIN_BUDGET;
        let mut handles: Vec<_> = self.dispatcher.into_iter().collect();
        wait_for(&handles, deadline);
        if let Some(inner) = self.inner {
            handles.append(&mut inner.jobs.lock());
        }
        wait_for(&handles, deadline);
        // Unfinished threads are detached: they end when their call returns.
        for handle in handles.into_iter().filter(JoinHandle::is_finished) {
            let _ = handle.join();
        }
    }
}

fn wait_for(handles: &[JoinHandle<()>], deadline: Instant) {
    while !handles.iter().all(JoinHandle::is_finished) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl nw_bus::CmdHandler for DnsEngine {
    fn handle(&self, cmd: &Value) -> bool {
        let ours = VERBS.contains(&text(cmd, "cmd"));
        if ours && self.commands.send(cmd.clone()).is_err() {
            log::warn!("dns: engine is stopped");
        }
        ours
    }
}

/// Start the engine with the real OS backend.
pub fn spawn_real(cfg: &nw_core::Config, bus: EngineSide, shared: Arc<Shared>) -> DnsEngine {
    start(
        Arc::new(Real),
        Arc::from(nw_dnsctl::system(cfg)),
        nw_core::app_data_dir(cfg).join("dns.json"),
        bus,
        shared,
    )
}

fn start(
    probes: Arc<dyn Probes>,
    backend: Arc<dyn DnsBackend>,
    path: PathBuf,
    bus: EngineSide,
    shared: Arc<Shared>,
) -> DnsEngine {
    let (store, warning) = Store::load(path);
    let state = State {
        crashed: store.data.pending.clone(),
        late_until: Instant::now() + LATE,
        store,
        current: Snapshot::default(),
        link: LinkState::default(),
        busy: None,
        notice: warning.map(|w| ("warn", w.into())),
        bench: BTreeMap::new(),
        site: None,
        site_run: 0,
        diagnosis: None,
        changes: 0,
    };
    let inner = Arc::new(Inner {
        presets: probes.presets(),
        probes,
        backend,
        state: Mutex::new(state),
        seen: Mutex::default(),
        gated: Mutex::default(),
        jobs: Mutex::default(),
        bus,
        shared,
    });
    let (commands, queue) = channel();
    let worker = inner.clone();
    let dispatcher = std::thread::Builder::new()
        .name("dns".into())
        .spawn(move || worker.dispatch(&queue))
        .map_err(|e| log::error!("dns: cannot start: {e}"))
        .ok();
    DnsEngine {
        commands,
        dispatcher,
        inner: Some(inner),
    }
}

fn text<'a>(cmd: &'a Value, key: &str) -> &'a str {
    cmd.get(key).and_then(Value::as_str).unwrap_or("")
}

fn change_notice(result: &Change, done: &str) -> (&'static str, String) {
    match result {
        Change::Applied => ("ok", done.into()),
        Change::RolledBack => (
            "warn",
            "The new DNS did not answer, so your old DNS was put back".into(),
        ),
        Change::NeedsAdmin => (
            "warn",
            "Administrator approval is needed. Nothing was changed".into(),
        ),
        Change::Unsupported(why) => ("warn", (*why).into()),
        Change::Failed(why) => ("error", format!("The change failed: {why}")),
    }
}

/// What a DNS change asks the backend to do.
enum Action {
    /// `plain`: the user turned encryption off for these servers.
    Use {
        target: Target,
        plain: bool,
    },
    Auto,
    Previous(Snapshot),
}

// ---------------------------------------------------------------- commands

impl Inner {
    fn dispatch(self: &Arc<Self>, queue: &Receiver<Value>) {
        let mut next_refresh = Instant::now();
        while !self.shared.stop.is_set() {
            if Instant::now() >= next_refresh {
                if self.probes.fingerprint() != *self.seen.lock() {
                    self.spawn(|inner| inner.refresh(false));
                }
                next_refresh = Instant::now() + REFRESH_EVERY;
            }
            match queue.recv_timeout(STOP_SLICE) {
                Ok(cmd) => self.command(&cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn spawn(self: &Arc<Self>, job: impl FnOnce(&Inner) + Send + 'static) {
        let inner = self.clone();
        let spawned = std::thread::Builder::new()
            .name("dns-job".into())
            .spawn(move || job(&inner));
        let mut jobs = self.jobs.lock();
        jobs.retain(|j| !j.is_finished());
        match spawned {
            Ok(handle) => jobs.push(handle),
            Err(e) => {
                log::error!("dns: cannot start a job: {e}");
                self.state.lock().busy = None;
            }
        }
    }

    fn command(self: &Arc<Self>, cmd: &Value) {
        let verb = text(cmd, "cmd");
        if verb == "dns_refresh" {
            return self.spawn(|inner| inner.refresh(true));
        }
        {
            let mut st = self.state.lock();
            // A new site check replaces a running one.
            let replaces = verb == "dns_site" && st.busy == Some(Busy::Site);
            if st.busy.is_some() && !replaces {
                st.notice = Some(("warn", "Still working on the last request".into()));
                return self.publish(&st);
            }
            st.notice = None;
        }
        let outcome = match verb {
            "dns_apply" => self.apply(cmd),
            "dns_auto" => self.change(Action::Auto, "DNS is automatic again"),
            "dns_previous" => self.previous(),
            "dns_encrypt" => self.encrypt(cmd),
            "dns_add" => self.add(cmd),
            "dns_remove" => self.remove(text(cmd, "id")),
            "dns_bench" => self.bench(),
            "dns_site" => self.site(text(cmd, "host")),
            "dns_diagnose" => self.diagnose(cmd),
            "dns_rule_add" => self.rule_add(cmd),
            "dns_rule_remove" => self.rule_remove(text(cmd, "domain")),
            "dns_profile_set" => self.profile_set(cmd),
            _ => Ok(()),
        };
        if let Err(why) = outcome {
            let mut st = self.state.lock();
            st.notice = Some(("error", why));
            self.publish(&st);
        }
    }

    // ------------------------------------------------------------ resolvers

    fn resolvers(&self, st: &State) -> Vec<Resolver> {
        let custom = st.store.data.custom.iter().map(|c| Resolver {
            id: c.id.clone(),
            name: c.name.clone(),
            servers: c.servers.clone(),
            doh: None,
            kind: nw_dns::Kind::Public,
            custom: true,
        });
        self.presets.iter().cloned().chain(custom).collect()
    }

    fn resolver(&self, id: &str) -> Result<Resolver, String> {
        self.resolvers(&self.state.lock())
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| "Unknown DNS service".into())
    }

    fn domain(&self, raw: &str) -> Result<String, String> {
        self.probes
            .valid_domain(raw)
            .ok_or_else(|| "Enter a site name such as example.com".into())
    }

    /// Edit the store and keep the edit only if it reaches the disk.
    fn edit(&self, edit: impl FnOnce(&mut store::Data), done: &str) -> Result<(), String> {
        let mut st = self.state.lock();
        let before = serde_json::to_value(&st.store.data).map_err(|e| e.to_string())?;
        edit(&mut st.store.data);
        if let Err(why) = st.store.save() {
            st.store.data = serde_json::from_value(before).map_err(|e| e.to_string())?;
            return Err(why);
        }
        st.notice = Some(("ok", done.into()));
        self.publish(&st);
        Ok(())
    }

    fn add(&self, cmd: &Value) -> Result<(), String> {
        let name = text(cmd, "name").trim().to_string();
        let length = name.chars().count();
        if length == 0 || length > NAME_MAX || name.chars().any(char::is_control) {
            return Err(format!("The name needs 1 to {NAME_MAX} characters"));
        }
        let servers = self.probes.parse_servers(text(cmd, "servers"))?;
        let unusable =
            |ip: &IpAddr| ip.is_unspecified() || ip.is_multicast() || *ip == IpAddr::from([255; 4]);
        if servers.is_empty() || servers.len() > 2 || servers.iter().any(unusable) {
            return Err("Enter one or two usable server addresses".into());
        }
        let taken = self
            .resolvers(&self.state.lock())
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(&name));
        if taken {
            return Err("That name is already used".into());
        }
        self.edit(
            |data| {
                data.next_id += 1;
                let id = format!("custom-{}", data.next_id);
                data.custom.push(Custom { id, name, servers });
            },
            "DNS service added",
        )
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        {
            let st = self.state.lock();
            let data = &st.store.data;
            if !data.custom.iter().any(|c| c.id == id) {
                return Err("Only your own DNS services can be removed".into());
            }
            if data.rules.iter().any(|r| r.id == id) || data.profiles.values().any(|p| p == id) {
                return Err("Remove the site rules and network profiles that use it first".into());
            }
        }
        self.edit(
            |data| data.custom.retain(|c| c.id != id),
            "DNS service removed",
        )
    }

    fn profile_set(&self, cmd: &Value) -> Result<(), String> {
        let id = match cmd.get("id") {
            None | Some(Value::Null) => None,
            Some(_) => Some(self.resolver(text(cmd, "id"))?.id),
        };
        // The dispatcher may be ahead of the first refresh.
        let key = view::network_key(&self.probes.link());
        if key.is_empty() {
            return Err("No network to save a profile for".into());
        }
        self.edit(
            |data| {
                match id {
                    Some(id) => data.profiles.insert(key, id),
                    None => data.profiles.remove(&key),
                };
            },
            "Network profile saved",
        )
    }

    // ------------------------------------------------------------ DNS changes

    fn apply(self: &Arc<Self>, cmd: &Value) -> Result<(), String> {
        let resolver = self.resolver(text(cmd, "id"))?;
        let encrypt = self.state.lock().store.data.encrypt && self.backend.caps().doh;
        let target = Target {
            servers: resolver.servers,
            doh: resolver.doh.filter(|_| encrypt),
        };
        let plain = false;
        self.change(Action::Use { target, plain }, "DNS changed")
    }

    fn previous(self: &Arc<Self>) -> Result<(), String> {
        let previous = self.state.lock().store.data.previous.clone();
        match previous {
            Some(snapshot) => self.change(Action::Previous(snapshot), "Previous DNS restored"),
            None => Err("There is no previous DNS yet".into()),
        }
    }

    fn encrypt(self: &Arc<Self>, cmd: &Value) -> Result<(), String> {
        let on = cmd
            .get("on")
            .and_then(Value::as_bool)
            .ok_or("Choose encryption on or off")?;
        if on && !self.backend.caps().doh {
            return Err("This system cannot encrypt DNS".into());
        }
        let live = self.backend.read()?;
        let resolvers = self.resolvers(&self.state.lock());
        let current = view::describe(&live, &resolvers).id;
        match resolvers.into_iter().find(|r| r.id == current) {
            Some(r) if !on || r.doh.is_some() => {
                let target = Target {
                    servers: r.servers,
                    doh: r.doh.filter(|_| on),
                };
                let done = if on {
                    "Encryption is on"
                } else {
                    "Encryption is off"
                };
                self.change(Action::Use { target, plain: !on }, done)
            }
            _ if on => Err("Choose a DNS service that supports encryption first".into()),
            _ => self.edit(|data| data.encrypt = false, "Encryption is off"),
        }
    }

    fn change(self: &Arc<Self>, action: Action, done: &'static str) -> Result<(), String> {
        {
            let mut st = self.state.lock();
            st.busy = Some(Busy::Apply);
            self.publish(&st);
        }
        self.spawn(move |inner| {
            let outcome = inner.run_change(action);
            let mut st = inner.state.lock();
            st.finish(Some(match outcome {
                Ok(result) => change_notice(&result, done),
                Err(why) => ("error", why),
            }));
            inner.publish(&st);
        });
        Ok(())
    }

    /// No AI request until the route is checked again under the new DNS.
    fn close_ai_gate(&self) {
        self.shared.geo.reset();
        self.shared.refresh_now.set();
    }

    /// Save the old DNS, change, then keep it as `previous` if anything changed.
    fn run_change(&self, mut action: Action) -> Result<Change, String> {
        let before = self.backend.read()?;
        if before.links.is_empty() {
            return Err("No connected network adapter".into());
        }
        if let Action::Previous(saved) = &mut action {
            *saved = view::connected(saved, &before);
            if saved.links.is_empty() {
                return Err("There is no previous DNS for this network yet".into());
            }
        }
        let action = &action;
        let (doh, undo, old_undo);
        {
            let mut st = self.state.lock();
            st.recover(&before);
            st.crashed = None;
            old_undo = st.store.data.doh_undo.clone();
            (doh, undo) = doh::plan(action, &before, &old_undo)?;
            // On disk before the change: a crash must not lose the user's entries.
            for (server, own) in &undo {
                let known = st.store.data.doh_undo.entry(*server);
                known.or_insert_with(|| own.clone());
            }
            st.store.data.pending = Some(before.clone());
            if let Err(why) = st.store.save() {
                st.store.data.pending = None;
                st.store.data.doh_undo = old_undo;
                return Err(why);
            }
        }
        self.close_ai_gate();
        let result = match action {
            Action::Use { target, .. } => self.backend.apply(target, &before, &doh),
            Action::Auto => self.backend.auto(&before, &doh),
            Action::Previous(snapshot) => self.backend.restore(snapshot, &doh),
        };
        // Again: a check made during the change may have seen the old DNS.
        self.close_ai_gate();
        let after = self.backend.read();

        let mut st = self.state.lock();
        st.changes += 1;
        let changed = !matches!(&after, Ok(after) if view::same(&before, after));
        st.store.data.pending = None;
        match &result {
            Change::Applied => {
                st.store.data.doh_undo = undo;
                st.store.data.encrypt = match action {
                    Action::Use { target, .. } => target.doh.is_some(),
                    Action::Auto => false,
                    Action::Previous(s) => doh::encrypted(s),
                };
                if changed {
                    st.keep(before);
                }
            }
            // `previous` is still the way back.
            Change::Failed(_) if matches!(action, Action::Previous(_)) => {}
            Change::Failed(_) if changed => st.keep(before),
            Change::Failed(_) => {
                // A script that timed out may still finish; the next read decides.
                st.store.data.pending = Some(before.clone());
                st.crashed = Some(before);
                st.late_until = Instant::now() + LATE;
            }
            _ => st.store.data.doh_undo = old_undo,
        }
        if let Err(e) = st.store.save() {
            // `pending` is still on disk, so the next start recovers it.
            log::warn!("dns: {e}");
        }
        if let Ok(after) = after {
            st.current = after;
        }
        Ok(result)
    }

    // ------------------------------------------------------------ site rules

    fn rule_add(self: &Arc<Self>, cmd: &Value) -> Result<(), String> {
        let domain = self.domain(text(cmd, "domain"))?;
        let id = self.resolver(text(cmd, "id"))?.id;
        let mut rules = self.state.lock().store.data.rules.clone();
        rules.retain(|r| r.domain != domain);
        rules.push(Rule { domain, id });
        self.set_rules(rules, "Site rule saved")
    }

    fn rule_remove(self: &Arc<Self>, raw: &str) -> Result<(), String> {
        let domain = self.domain(raw)?;
        let mut rules = self.state.lock().store.data.rules.clone();
        let count = rules.len();
        rules.retain(|r| r.domain != domain);
        if rules.len() == count {
            return Err("There is no rule for that site".into());
        }
        self.set_rules(rules, "Site rule removed")
    }

    fn set_rules(self: &Arc<Self>, rules: Vec<Rule>, done: &'static str) -> Result<(), String> {
        let system: Vec<SiteRule> = {
            let mut st = self.state.lock();
            // Do not touch the system if the result cannot be stored.
            st.store.save()?;
            let resolvers = self.resolvers(&st);
            let system = rules
                .iter()
                .filter_map(|rule| {
                    let resolver = resolvers.iter().find(|r| r.id == rule.id)?;
                    Some(SiteRule {
                        domain: rule.domain.clone(),
                        servers: resolver.servers.clone(),
                    })
                })
                .collect();
            st.busy = Some(Busy::Rules);
            self.publish(&st);
            system
        };
        self.spawn(move |inner| {
            let result = inner.backend.set_rules(&system);
            let mut st = inner.state.lock();
            let mut notice = change_notice(&result, done);
            if result == Change::Applied {
                st.store.data.rules = rules;
                if let Err(why) = st.store.save() {
                    notice = ("error", why);
                }
            }
            st.finish(Some(notice));
            inner.publish(&st);
        });
        Ok(())
    }

    // ------------------------------------------------------------ probes

    /// A speed test that gets no answer at all from anyone.
    fn all_silent(&self, resolvers: &[Resolver]) -> bool {
        let answered = std::sync::atomic::AtomicBool::new(false);
        self.probes.bench(resolvers, &|row| {
            if row.ms.is_some() {
                answered.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        !answered.into_inner()
    }

    fn bench(self: &Arc<Self>) -> Result<(), String> {
        let resolvers = {
            let mut st = self.state.lock();
            st.busy = Some(Busy::Bench);
            st.bench.clear();
            self.publish(&st);
            self.resolvers(&st)
        };
        self.spawn(move |inner| {
            inner.probes.bench(&resolvers, &|row| {
                let mut st = inner.state.lock();
                st.bench.insert(row.id.clone(), row);
                inner.publish(&st);
            });
            let mut st = inner.state.lock();
            let silent = !st.bench.is_empty() && st.bench.values().all(|r| r.ms.is_none());
            st.finish(silent.then(|| ("warn", BLOCKED.into())));
            inner.publish(&st);
        });
        Ok(())
    }

    fn site(self: &Arc<Self>, raw: &str) -> Result<(), String> {
        let host = self.domain(raw)?;
        let (run, resolvers) = {
            let mut st = self.state.lock();
            st.busy = Some(Busy::Site);
            st.site_run += 1;
            st.site = Some(Site {
                host: host.clone(),
                rows: Vec::new(),
                done: false,
            });
            self.publish(&st);
            (st.site_run, self.resolvers(&st))
        };
        self.spawn(move |inner| inner.run_site(run, &host, &resolvers));
        Ok(())
    }

    fn run_site(&self, run: u64, host: &str, resolvers: &[Resolver]) {
        self.probes.site_test(host, resolvers, &|row| {
            let mut st = self.state.lock();
            if st.site_run != run {
                return;
            }
            if let Some(site) = st.site.as_mut() {
                site.rows.push(row);
            }
            self.publish(&st);
        });
        let failed = self.state.lock().site.as_ref().is_some_and(|s| {
            !s.rows.is_empty() && s.rows.iter().all(|r| r.verdict == Verdict::DnsFailed)
        });
        // A name that does not exist also fails everywhere, so confirm.
        let blocked = failed && self.all_silent(resolvers);
        let mut st = self.state.lock();
        if st.site_run != run {
            return;
        }
        if let Some(site) = st.site.as_mut() {
            site.done = true;
        }
        st.finish(blocked.then(|| ("warn", BLOCKED.into())));
        self.publish(&st);
    }

    fn diagnose(self: &Arc<Self>, cmd: &Value) -> Result<(), String> {
        let host = match cmd.get("host") {
            None | Some(Value::Null) => None,
            Some(_) => Some(self.domain(text(cmd, "host"))?),
        };
        let resolvers = {
            let mut st = self.state.lock();
            st.busy = Some(Busy::Diagnose);
            st.diagnosis = None;
            self.publish(&st);
            self.resolvers(&st)
        };
        self.spawn(move |inner| {
            let system = match inner.backend.read() {
                Ok(s) => view::describe(&s, &resolvers).servers,
                Err(_) => Vec::new(),
            };
            let gateway = inner.probes.link().gateway.and_then(|g| g.parse().ok());
            let diagnosis = inner.probes.diagnose(host.as_deref(), &system, gateway);
            let blocked = diagnosis.cause == Cause::DnsBroken && inner.all_silent(&resolvers);
            let mut st = inner.state.lock();
            st.diagnosis = Some((host, diagnosis));
            st.finish(blocked.then(|| ("warn", BLOCKED.into())));
            inner.publish(&st);
        });
        Ok(())
    }

    // ------------------------------------------------------------ refresh

    /// Read the live DNS and network. `announce` publishes even if unchanged.
    fn refresh(&self, announce: bool) {
        let changes = self.state.lock().changes;
        let link = self.probes.link();
        let print = self.probes.fingerprint();
        let live = self.backend.read();
        // Also catches a change made outside this app, even if the read failed.
        let old = std::mem::replace(&mut *self.gated.lock(), print.clone());
        if old != print {
            self.close_ai_gate();
        }
        if live.is_ok() {
            *self.seen.lock() = print;
        }
        let mut st = self.state.lock();
        let before = self.message(&st);
        st.link = link;
        match live {
            Ok(live) if st.changes == changes && st.busy != Some(Busy::Apply) => {
                st.recover(&live);
                st.current = live;
            }
            Ok(_) => {}
            Err(e) => log::warn!("dns: cannot read DNS: {e}"),
        }
        // The first refresh always differs: the network appears.
        if announce || self.message(&st) != before {
            self.publish(&st);
        }
    }

    // ------------------------------------------------------------ message

    /// Sent while the state is locked, so messages stay in order.
    fn publish(&self, st: &State) {
        self.bus.emit("dns", self.message(st));
    }

    fn message(&self, st: &State) -> Value {
        let data = &st.store.data;
        let resolvers = self.resolvers(st);
        let current = view::describe(&st.current, &resolvers);
        let key = view::network_key(&st.link);
        let profile = data.profiles.get(&key);
        let suggest = profile
            .filter(|id| **id != current.id)
            .and_then(|id| resolvers.iter().find(|r| r.id == *id));
        let encrypt = data.encrypt
            && doh::encrypted(&st.current)
            && resolvers
                .iter()
                .any(|r| r.id == current.id && r.doh.is_some());
        let previous = data.previous.as_ref();
        let previous = previous
            .map(|p| view::connected(p, &st.current))
            .filter(|p| !p.links.is_empty())
            .map(|p| {
                let p = view::describe(&p, &resolvers);
                json!({"name": p.name, "servers": p.servers})
            });
        let caps = self.backend.caps();
        let rows: Vec<Value> = resolvers
            .iter()
            .map(|r| {
                let speed = st.bench.get(&r.id);
                json!({
                    "id": r.id, "name": r.name, "servers": r.servers, "kind": r.kind,
                    "custom": r.custom, "doh": r.doh.is_some(),
                    "ms": speed.and_then(|b| b.ms), "loss": speed.map(|b| b.loss),
                })
            })
            .collect();
        json!({
            "current": {"id": current.id, "name": current.name,
                        "servers": current.servers, "auto": current.auto},
            "previous": previous,
            "resolvers": rows,
            "busy": st.busy.map(Busy::label),
            "notice": st.notice.as_ref().map(|(kind, text)| json!({"kind": kind, "text": text})),
            "site": st.site.as_ref().map(|s|
                json!({"host": s.host, "rows": s.rows, "done": s.done})),
            "diagnosis": st.diagnosis.as_ref().map(|(host, d)|
                json!({"host": host, "cause": d.cause, "steps": d.steps})),
            "rules": data.rules,
            "network": {"key": key,
                        "name": st.link.adapter.as_deref().unwrap_or("Network"),
                        "profile": profile},
            "suggest": suggest.map(|r| json!({"id": r.id, "name": r.name})),
            "encrypt": encrypt,
            "caps": {"doh": caps.doh, "rules": caps.rules, "note": caps.note},
            "vpn": view::is_vpn(&st.link, &st.current),
        })
    }
}

#[cfg(test)]
mod tests;
