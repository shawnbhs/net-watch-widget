use super::*;
use std::sync::{Arc, Mutex};

fn offer() -> Offer {
    Offer {
        version: "1.2.0".into(),
        notes: "- faster ping".into(),
    }
}

fn all_states() -> Vec<UpdaterState> {
    use UpdaterState as S;
    vec![
        S::Idle,
        S::Checking,
        S::UpToDate,
        S::Available {
            version: "1.2.0".into(),
            notes: "n".into(),
        },
        S::Downloading { pct: 40 },
        S::ReadyToApply,
        S::Error { msg: "boom".into() },
    ]
}

fn all_events() -> Vec<Event> {
    let t = || Failure::Transient("offline".into());
    let f = || Failure::Fatal("bad".into());
    let n = || Failure::NotInstalled(String::new());
    vec![
        Event::CheckDue,
        Event::NoUpdate,
        Event::Found(offer()),
        Event::CheckFailed(t()),
        Event::CheckFailed(f()),
        Event::CheckFailed(n()),
        Event::Accept,
        Event::Later,
        Event::Progress(55),
        Event::Downloaded,
        Event::DownloadFailed(t()),
        Event::DownloadFailed(f()),
        Event::DownloadFailed(n()),
        Event::ApplyFailed("x".into()),
    ]
}

fn at(state: UpdaterState) -> Machine {
    Machine {
        state,
        offer: Some(offer()),
        ..Machine::default()
    }
}

/// Every (state, event) pair: consent invariants hold and the expected table matches.
#[test]
fn exhaustive_table() {
    use UpdaterState as S;
    let mut pairs = 0;
    for s in all_states() {
        for ev in all_events() {
            pairs += 1;
            let (m, step) = at(s.clone()).transition(&ev);
            // Consent: Download only from Available+Accept, Apply only after Downloaded.
            if step.cmd == Some(Cmd::Download) {
                assert!(
                    matches!(s, S::Available { .. }) && ev == Event::Accept,
                    "{s:?} {ev:?}"
                );
            }
            if step.cmd == Some(Cmd::Apply) {
                assert!(
                    matches!(s, S::Downloading { .. }) && ev == Event::Downloaded,
                    "{s:?} {ev:?}"
                );
            }
            // Check only from a resting state.
            if step.cmd == Some(Cmd::Check) {
                assert!(
                    matches!(
                        s,
                        S::Idle | S::UpToDate | S::Error { .. } | S::Available { .. }
                    ) && ev == Event::CheckDue
                );
            }
            // Offline/blocked never surfaces a new error state.
            if matches!(
                ev,
                Event::CheckFailed(Failure::Transient(_))
                    | Event::DownloadFailed(Failure::Transient(_))
            ) {
                assert!(
                    !matches!(m.state, S::Error { .. }) || m.state == s,
                    "{s:?} {ev:?}"
                );
            }
            // Not installed always parks in Idle with a note, from anywhere.
            if matches!(
                ev,
                Event::CheckFailed(Failure::NotInstalled(_))
                    | Event::DownloadFailed(Failure::NotInstalled(_))
            ) {
                assert_eq!(m.state, S::Idle);
                assert!(
                    m.note
                        .as_deref()
                        .is_some_and(|n| n.starts_with(NOT_INSTALLED_NOTE))
                );
                assert_eq!(step, Step::default());
            }
            // Progress is a pure display update, never a command.
            if matches!(ev, Event::Progress(_)) {
                assert_eq!(step.cmd, None);
            }
        }
    }
    assert_eq!(pairs, 7 * 14);
}

#[test]
fn happy_path_requires_accept() {
    let m = Machine::default();
    let (m, s) = m.transition(&Event::CheckDue);
    assert_eq!(
        (m.state.clone(), s.cmd),
        (UpdaterState::Checking, Some(Cmd::Check))
    );
    let (m, s) = m.transition(&Event::Found(offer()));
    assert_eq!(
        m.state,
        UpdaterState::Available {
            version: "1.2.0".into(),
            notes: "- faster ping".into()
        }
    );
    assert_eq!(
        s,
        Step {
            cmd: None,
            next_check: Some(CHECK_INTERVAL)
        }
    );
    // Timer or Refresh while an offer is open re-checks, never downloads.
    let (m, s) = m.transition(&Event::CheckDue);
    assert!(matches!(m.state, UpdaterState::Available { .. }));
    assert_eq!(s.cmd, Some(Cmd::Check));
    let (m, s) = m.transition(&Event::Accept);
    assert_eq!(
        (m.state.clone(), s.cmd),
        (UpdaterState::Downloading { pct: 0 }, Some(Cmd::Download))
    );
    let (m, _) = m.transition(&Event::Progress(30));
    let (m, _) = m.transition(&Event::Progress(10)); // never goes backwards
    let (m, _) = m.transition(&Event::Progress(250)); // clamped
    assert_eq!(m.state, UpdaterState::Downloading { pct: 100 });
    let (m, s) = m.transition(&Event::Downloaded);
    assert_eq!(
        (m.state, s.cmd),
        (UpdaterState::ReadyToApply, Some(Cmd::Apply))
    );
}

#[test]
fn refresh_replaces_an_open_offer() {
    let open = at(UpdaterState::Available {
        version: "1.2.0".into(),
        notes: String::new(),
    });
    let (m, _) = open.transition(&Event::CheckDue);
    assert_eq!(m.note.as_deref(), Some(CHECKING_NOTE));
    // same version: the card says so
    let (same, _) = m.transition(&Event::Found(offer()));
    assert_eq!(same.note.as_deref(), Some(NEWEST_NOTE));
    // newer version: replaced in place
    let newer = Offer {
        version: "1.3.0".into(),
        notes: String::new(),
    };
    let (new, _) = m.transition(&Event::Found(newer));
    assert!(matches!(&new.state, UpdaterState::Available { version, .. } if version == "1.3.0"));
    assert_eq!(new.note, None);
    // a failed check keeps the offer usable
    for f in [Failure::Transient("x".into()), Failure::Fatal("x".into())] {
        let (bad, s) = m.transition(&Event::CheckFailed(f));
        assert_eq!(bad.state, open.state);
        assert_eq!(bad.note.as_deref(), Some(CHECK_FAILED_NOTE));
        assert_eq!(s.next_check, Some(RETRY_BASE));
        assert_eq!(bad.transition(&Event::Accept).1.cmd, Some(Cmd::Download));
    }
    // withdrawn release: the card goes away
    let (gone, _) = m.transition(&Event::NoUpdate);
    assert_eq!((gone.state, gone.note), (UpdaterState::UpToDate, None));
}

/// Feed that publishes a newer release after the first check.
struct Moving {
    checks: u32,
    pending: String,
    got: Arc<Mutex<Vec<String>>>,
}

impl UpdateBackend for Moving {
    fn check(&mut self) -> Result<Option<Offer>, Failure> {
        self.checks += 1;
        self.pending = format!("1.{}.0", self.checks);
        Ok(Some(Offer {
            version: self.pending.clone(),
            notes: String::new(),
        }))
    }
    fn download(&mut self, _: &mut dyn FnMut(u8)) -> Result<(), Failure> {
        self.got.lock().unwrap().push(self.pending.clone());
        Ok(())
    }
    fn apply_and_restart(&mut self) -> Result<(), Failure> {
        Err(Failure::Fatal("fake".into()))
    }
}

#[test]
fn worker_refresh_shows_newer_and_accept_installs_newest() {
    let got = Arc::new(Mutex::new(vec![]));
    let b = Moving {
        checks: 0,
        pending: String::new(),
        got: got.clone(),
    };
    let h = spawn(b, || true, || {}).unwrap();
    let shows = |want: &'static str| move |v: &View| matches!(&v.state, UpdaterState::Available { version, .. } if version == want);
    wait_for(&h, shows("1.1.0"));
    h.check_now();
    wait_for(&h, shows("1.2.0"));
    h.accept();
    wait_for(&h, |v| matches!(v.state, UpdaterState::Error { .. }));
    assert_eq!(*got.lock().unwrap(), ["1.3.0"]);
}

#[test]
fn later_drops_offer_until_next_check() {
    let (m, s) = at(UpdaterState::Available {
        version: "1.2.0".into(),
        notes: String::new(),
    })
    .transition(&Event::Later);
    assert_eq!(s.next_check, Some(LATER_INTERVAL));
    assert_eq!(m.state, UpdaterState::Idle);
    let (m, s) = m.transition(&Event::Accept);
    assert_eq!((m.state, s.cmd), (UpdaterState::Idle, None));
}

#[test]
fn offline_check_retries_quietly_with_backoff() {
    let mut m = Machine::default();
    let mut delays = vec![];
    for _ in 0..10 {
        let (n, s) = m.transition(&Event::CheckDue);
        assert_eq!(s.cmd, Some(Cmd::Check));
        let (n, s) = n.transition(&Event::CheckFailed(Failure::Transient("timeout".into())));
        assert_eq!(n.state, UpdaterState::Idle);
        assert_eq!(n.note, None);
        delays.push(s.next_check.unwrap().as_secs());
        m = n;
    }
    assert_eq!(&delays[..4], &[120, 240, 480, 960]);
    assert_eq!(*delays.last().unwrap(), CHECK_INTERVAL.as_secs());
    // success resets the backoff
    let (m, _) = m.transition(&Event::CheckDue);
    let (m, _) = m.transition(&Event::NoUpdate);
    let (m, _) = m.transition(&Event::CheckDue);
    let (_, s) = m.transition(&Event::CheckFailed(Failure::Transient("x".into())));
    assert_eq!(s.next_check, Some(RETRY_BASE));
}

#[test]
fn backoff_saturates() {
    assert_eq!(backoff(0), RETRY_BASE);
    assert_eq!(backoff(1), RETRY_BASE);
    assert_eq!(backoff(40), CHECK_INTERVAL);
    assert_eq!(backoff(u32::MAX), CHECK_INTERVAL);
}

#[test]
fn download_offline_keeps_offer_with_note() {
    let (m, s) = at(UpdaterState::Downloading { pct: 70 })
        .transition(&Event::DownloadFailed(Failure::Transient("reset".into())));
    assert!(matches!(m.state, UpdaterState::Available { .. }));
    assert_eq!(m.note.as_deref(), Some(DOWNLOAD_RETRY_NOTE));
    assert_eq!(s.cmd, None);
    let (m, s) = m.transition(&Event::Accept);
    assert_eq!(
        (m.state, m.note, s.cmd),
        (
            UpdaterState::Downloading { pct: 0 },
            None,
            Some(Cmd::Download)
        )
    );
}

#[test]
fn not_installed_is_permanent() {
    let (m, _) = at(UpdaterState::Checking)
        .transition(&Event::CheckFailed(Failure::NotInstalled("dev".into())));
    assert_eq!(
        m.note.as_deref(),
        Some(&*format!("{NOT_INSTALLED_NOTE} (dev)"))
    );
    let (m, s) = m.transition(&Event::CheckDue);
    assert_eq!((m.state, s), (UpdaterState::Idle, Step::default()));
}

#[test]
fn fatal_errors_show_and_recheck() {
    let (m, s) =
        at(UpdaterState::ReadyToApply).transition(&Event::ApplyFailed("Update.exe missing".into()));
    assert_eq!(
        m.state,
        UpdaterState::Error {
            msg: "Update.exe missing".into()
        }
    );
    assert_eq!(s.next_check, Some(CHECK_INTERVAL));
    let (m, s) = m.transition(&Event::CheckDue);
    assert_eq!((m.state, s.cmd), (UpdaterState::Checking, Some(Cmd::Check)));
}

// ------------------------------------------------------------ worker with a fake backend

#[derive(Default)]
struct Log {
    checks: u32,
    downloads: u32,
    applies: u32,
    flushed: u32,
}

struct Fake {
    log: Arc<Mutex<Log>>,
    check: Result<Option<Offer>, Failure>,
}

impl UpdateBackend for Fake {
    fn check(&mut self) -> Result<Option<Offer>, Failure> {
        self.log.lock().unwrap().checks += 1;
        self.check.clone()
    }
    fn download(&mut self, progress: &mut dyn FnMut(u8)) -> Result<(), Failure> {
        self.log.lock().unwrap().downloads += 1;
        for p in [0, 50, 100] {
            progress(p);
        }
        Ok(())
    }
    fn apply_and_restart(&mut self) -> Result<(), Failure> {
        self.log.lock().unwrap().applies += 1;
        Err(Failure::Fatal("fake cannot restart".into()))
    }
}

fn wait_for(h: &UpdaterHandle, want: impl Fn(&View) -> bool) -> Vec<View> {
    let mut seen = vec![];
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        while let Ok(v) = h.views.try_recv() {
            let done = want(&v);
            seen.push(v);
            if done {
                return seen;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out; saw {seen:?}");
}

#[test]
fn worker_checks_on_start_and_waits_for_accept() {
    let log = Arc::new(Mutex::new(Log::default()));
    let fake = Fake {
        log: log.clone(),
        check: Ok(Some(offer())),
    };
    let log2 = log.clone();
    let h = spawn(fake, || true, move || log2.lock().unwrap().flushed += 1).unwrap();
    wait_for(&h, |v| matches!(v.state, UpdaterState::Available { .. }));
    thread::sleep(Duration::from_millis(50));
    {
        let l = log.lock().unwrap();
        assert_eq!(
            (l.checks, l.downloads, l.applies),
            (1, 0, 0),
            "nothing downloads before Accept"
        );
    }
    h.accept();
    let seen = wait_for(&h, |v| matches!(v.state, UpdaterState::Error { .. }));
    assert!(seen.contains(&View {
        state: UpdaterState::Downloading { pct: 50 },
        note: None
    }));
    assert!(seen.iter().any(|v| v.state == UpdaterState::ReadyToApply));
    let l = log.lock().unwrap();
    assert_eq!((l.downloads, l.applies, l.flushed), (1, 1, 1));
}

#[test]
fn worker_offline_is_quiet_and_check_now_retries() {
    let log = Arc::new(Mutex::new(Log::default()));
    let fake = Fake {
        log: log.clone(),
        check: Err(Failure::Transient("dns".into())),
    };
    let h = spawn(fake, || true, || {}).unwrap();
    let seen = wait_for(&h, |v| v.state == UpdaterState::Idle);
    assert!(
        seen.iter()
            .all(|v| !matches!(v.state, UpdaterState::Error { .. }) && v.note.is_none())
    );
    h.check_now();
    wait_for(&h, |v| v.state == UpdaterState::Checking);
    wait_for(&h, |v| v.state == UpdaterState::Idle);
    assert_eq!(log.lock().unwrap().checks, 2);
}

/// Real velopack crate, dev run: the test exe has no Update.exe next to it, so
/// UpdateManager::new returns NotInstalled before any network IO (locator.rs:422-462).
#[test]
fn real_velopack_dev_run_reports_not_installed_offline() {
    let mut b = VelopackBackend::with_feed("http://127.0.0.1:9/");
    let r = b.check();
    assert!(matches!(r, Err(Failure::NotInstalled(_))), "{r:?}");
    let h = spawn(b, || true, || {}).unwrap();
    let seen = wait_for(&h, |v| v.note.is_some());
    let last = seen.last().unwrap();
    assert_eq!(last.state, UpdaterState::Idle);
    assert!(
        last.note
            .as_deref()
            .unwrap()
            .starts_with(NOT_INSTALLED_NOTE)
    );
}

#[test]
fn feed_url_points_at_latest_release() {
    assert_eq!(
        feed_url(),
        "https://github.com/shawnbhs/net-watch-widget/releases/latest/download/"
    );
}

#[test]
fn github_only_and_channel() {
    assert!(["win", "linux", "osx"].contains(&CHANNEL));
    for u in [
        feed_url(),
        DOWNLOAD_PAGE_URL.to_string(),
        REPO_URL.to_string(),
    ] {
        assert!(
            u.starts_with("https://github.com/shawnbhs/net-watch-widget"),
            "{u}"
        );
    }
    let v = View {
        state: UpdaterState::Idle,
        note: None,
    };
    assert_eq!(
        v.download_page_url(),
        "https://github.com/shawnbhs/net-watch-widget/releases/latest"
    );
}

#[test]
fn feed_file_name_must_be_plain() {
    for ok in [
        "NetWatch-1.0.0-full.nupkg",
        "releases.win.json",
        "a_b-c.1.nupkg",
    ] {
        assert!(is_plain_file_name(ok), "{ok}");
    }
    for bad in [
        "",
        ".",
        "..",
        "https://evil.example/x.nupkg",
        "//evil.example/x.nupkg",
        "a/b.nupkg",
        "a\\b.nupkg",
        "../x.nupkg",
        "C:x.nupkg",
        "x\n.nupkg",
    ] {
        assert!(!is_plain_file_name(bad), "{bad:?}");
    }
}

#[test]
fn closed_egress_sends_no_request() {
    let log = Arc::new(Mutex::new(Log::default()));
    let fake = Fake {
        log: log.clone(),
        check: Ok(Some(offer())),
    };
    let h = spawn(fake, || false, || {}).unwrap();
    h.check_now();
    thread::sleep(Duration::from_millis(200));
    let l = log.lock().unwrap();
    assert_eq!((l.checks, l.downloads, l.applies), (0, 0, 0));
    drop(l);
    drop(h);
}
