//! Pure-logic tests. `Fake` stands in for PowerShell: nothing spawns,
//! nothing elevates, no real adapter is touched.

use super::*;
use std::sync::Mutex as StdMutex;

struct Fake {
    list: String,
    elevated: Elevated,
    calls: StdMutex<Vec<String>>,
}

impl Fake {
    fn new(list: &str, elevated: Elevated) -> Self {
        Self {
            list: list.to_string(),
            elevated,
            calls: StdMutex::new(Vec::new()),
        }
    }
    fn elevated_scripts(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Powershell for Fake {
    fn run(&self, script: &str, _t: Duration) -> (i32, String) {
        assert_eq!(script, LIST_SCRIPT);
        (0, self.list.clone())
    }
    fn run_elevated(&self, script: &str, _t: Duration) -> Elevated {
        self.calls.lock().unwrap().push(script.to_string());
        self.elevated
    }
}

fn row(n: &str, s: &str, d: &str) -> serde_json::Value {
    serde_json::json!({ "n": n, "s": s, "d": d })
}

fn list(rows: &[serde_json::Value]) -> String {
    serde_json::Value::Array(rows.to_vec()).to_string()
}

fn skip() -> Vec<String> {
    NET_SKIP_DEFAULT.split(';').map(str::to_string).collect()
}

fn nc(fake: Fake, dir: &tempfile::TempDir) -> NetCut<Fake> {
    NetCut {
        ps: fake,
        state_file: dir.path().join(NET_STATE_FILE_NAME),
        skip: skip(),
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

// ------------------------------------------------------------ quoting

#[test]
fn name_literal_plain_and_spaces() {
    assert_eq!(ps_name_literal("Wi-Fi"), "'Wi-Fi'");
    assert_eq!(ps_name_literal("Ethernet 2"), "'Ethernet 2'");
}

#[test]
fn name_literal_doubles_every_ps_quote_char() {
    assert_eq!(ps_name_literal("O'Brien"), "'O''Brien'");
    assert_eq!(
        ps_name_literal("Shawn\u{2019}s Wi-Fi"),
        "'Shawn\u{2019}\u{2019}s Wi-Fi'"
    );
    assert_eq!(
        ps_name_literal("\u{2018}a\u{201A}b\u{201B}"),
        "'\u{2018}\u{2018}a\u{201A}\u{201A}b\u{201B}\u{201B}'"
    );
    // Double quotes and `$` are inert inside a single-quoted literal.
    assert_eq!(ps_name_literal("say \"hi\" $env:X"), "'say \"hi\" $env:X'");
}

#[test]
fn name_literal_escapes_wildcards() {
    assert_eq!(ps_name_literal("Ethernet*"), "'Ethernet`*'");
    assert_eq!(ps_name_literal("Wi-Fi [2]?"), "'Wi-Fi `[2`]`?'");
    assert_eq!(ps_name_literal("a`b"), "'a``b'");
}

#[test]
fn name_literal_keeps_non_ascii_verbatim() {
    let fa = "\u{0648}\u{0627}\u{06CC}\u{200C}\u{0641}\u{0627}\u{06CC}"; // وای‌فای (with ZWNJ)
    assert_eq!(ps_name_literal(fa), format!("'{fa}'"));
    assert_eq!(ps_name_literal("Wi\u{2011}Fi"), "'Wi\u{2011}Fi'");
}

#[test]
fn cut_script_matches_python_shape() {
    let s = cut_script(&names(&["Wi-Fi", "Ethernet 2"]));
    assert_eq!(
        s,
        "$ErrorActionPreference='Stop'; Disable-NetAdapter -Name 'Wi-Fi' -Confirm:$false; \
Disable-NetAdapter -Name 'Ethernet 2' -Confirm:$false"
    );
}

#[test]
fn restore_script_enables_names_then_wlan_autoconfig_for_all_present() {
    let s = restore_script(&names(&["O'Brien Wi-Fi"]));
    assert!(s.starts_with("$ErrorActionPreference='Continue'; Enable-NetAdapter -Name 'O''Brien Wi-Fi' -Confirm:$false; "));
    assert!(s.ends_with(
        "Get-NetAdapter | Where-Object { $_.Status -ne 'Not Present' } | \
ForEach-Object { netsh wlan set autoconfig enabled=yes interface=\"$($_.Name)\" 2>$null | Out-Null }"
    ));
}

#[test]
fn encoded_command_is_utf16le_base64() {
    // "a’" = 61 00 19 20
    assert_eq!(encode_command("a\u{2019}"), "YQAZIA==");
    let fa = "\u{0648}\u{0627}\u{06CC}\u{200C}\u{0641}\u{0627}\u{06CC}";
    let b = base64::engine::general_purpose::STANDARD
        .decode(encode_command(fa))
        .unwrap();
    let u: Vec<u16> = b
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(String::from_utf16(&u).unwrap(), fa);
    let args = powershell_args(&cut_script(&names(&[fa, "a b", "x\"y"])));
    assert!(args.starts_with("-NoProfile -NonInteractive -EncodedCommand "));
    assert!(
        args.chars()
            .all(|c| c.is_ascii_alphanumeric() || " -+/=".contains(c)),
        "{args}"
    );
}

// ------------------------------------------------------------ listing

#[test]
fn parse_filters_not_present_skip_list_and_junk() {
    let out = list(&[
        row(
            "Ethernet",
            "Disconnected",
            "Realtek PCIe 2.5GbE Family Controller",
        ),
        row("Wi-Fi 2", "Not Present", "Intel(R) Wi-Fi 7 BE200 320MHz"),
        row("vEthernet (WSL)", "Up", "Hyper-V Virtual Ethernet Adapter"),
        row("OpenVPN", "Disconnected", "TAP-Windows Adapter V9"),
        row("wg0", "Up", "WireGuard Tunnel / Wintun Userspace"),
        row("Wi-Fi", "Disabled", "Intel(R) Wi-Fi 7 BE200 320MHz"),
        row("  ", "Up", "Nameless"),
        serde_json::json!({ "n": "partial" }),
    ]);
    let got = parse_adapters(&out, &skip());
    assert_eq!(
        got,
        vec![
            Adapter {
                name: "Ethernet".into(),
                status: "Disconnected".into()
            },
            Adapter {
                name: "Wi-Fi".into(),
                status: "Disabled".into()
            },
        ]
    );
}

#[test]
fn parse_handles_single_object_empty_and_garbage() {
    let one = row("Ethernet 2", "Up", "DL-Dock").to_string();
    assert_eq!(parse_adapters(&one, &skip()).len(), 1);
    assert!(parse_adapters("[]", &skip()).is_empty());
    assert!(parse_adapters("", &skip()).is_empty());
    assert!(parse_adapters("Get-NetAdapter : Access denied", &skip()).is_empty());
}

#[test]
fn net_skip_reads_config_and_drops_empties() {
    let mut f = std::collections::HashMap::new();
    f.insert("NET_SKIP".to_string(), " Foo ;; BAR;".to_string());
    let cfg = Config::from_maps(f, std::collections::HashMap::new());
    assert_eq!(net_skip(&cfg), vec!["foo", "bar"]);
    let cfg = Config::from_maps(Default::default(), Default::default());
    assert_eq!(net_skip(&cfg).len(), 18);
}

#[test]
fn state_file_default_is_home_ipbar_net_state() {
    let mut env = std::collections::HashMap::new();
    env.insert("USERPROFILE".to_string(), r"C:\Users\x".to_string());
    let cfg = Config::from_maps(Default::default(), env);
    assert_eq!(
        state_file(&cfg),
        PathBuf::from(r"C:\Users\x").join(".ipbar_net_state.json")
    );
}

// ------------------------------------------------------------ state file

#[test]
fn state_round_trip_and_python_format() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("s.json");
    save_state(&p, &names(&["Wi-Fi", "\u{0648}\u{0627}\u{06CC}"]), 12.5);
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["at"], 12.5);
    assert_eq!(
        load_state(&p),
        names(&["Wi-Fi", "\u{0648}\u{0627}\u{06CC}"])
    );
    // A file the Python build wrote reads the same.
    std::fs::write(&p, r#"{"cut": ["Ethernet 2", 7, null], "at": 1.0}"#).unwrap();
    assert_eq!(load_state(&p), names(&["Ethernet 2"]));
    std::fs::write(&p, "not json").unwrap();
    assert!(load_state(&p).is_empty());
    assert!(load_state(&d.path().join("missing.json")).is_empty());
}

// ------------------------------------------------------------ cut / restore

#[test]
fn cut_disables_live_only_and_records_them() {
    let d = tempfile::tempdir().unwrap();
    let l = list(&[
        row("Wi-Fi", "Up", "Intel"),
        row("Ethernet", "Disabled", "Realtek"),
        row("Eth 2", "Disconnected", "Dock"),
    ]);
    let n = nc(Fake::new(&l, Elevated::Exit(0)), &d);
    assert_eq!(
        n.cut(),
        Outcome {
            ok: true,
            msg: "down"
        }
    );
    assert_eq!(
        n.ps.elevated_scripts(),
        vec![cut_script(&names(&["Wi-Fi", "Eth 2"]))]
    );
    assert_eq!(load_state(&n.state_file), names(&["Wi-Fi", "Eth 2"]));
}

#[test]
fn cut_outcomes() {
    let d = tempfile::tempdir().unwrap();
    let l = list(&[row("Wi-Fi", "Up", "Intel")]);
    assert_eq!(
        nc(Fake::new(&l, Elevated::Cancelled), &d).cut(),
        Outcome {
            ok: false,
            msg: "needs admin"
        }
    );
    assert_eq!(
        nc(Fake::new(&l, Elevated::LaunchFailed(2)), &d).cut(),
        Outcome {
            ok: false,
            msg: "needs admin"
        }
    );
    assert_eq!(
        nc(Fake::new(&l, Elevated::Exit(1)), &d).cut(),
        Outcome {
            ok: false,
            msg: "cut failed"
        }
    );
    assert_eq!(
        nc(Fake::new(&l, Elevated::Exit(-1)), &d).cut(),
        Outcome {
            ok: false,
            msg: "cut failed"
        }
    );
    assert!(
        !d.path().join(NET_STATE_FILE_NAME).exists(),
        "failed cut must not write state"
    );
    let down = list(&[row("Wi-Fi", "Disabled", "Intel")]);
    let n = nc(Fake::new(&down, Elevated::Exit(0)), &d);
    assert_eq!(
        n.cut(),
        Outcome {
            ok: true,
            msg: "already down"
        }
    );
    assert!(
        n.ps.elevated_scripts().is_empty(),
        "no UAC prompt when nothing to cut"
    );
}

#[test]
fn restore_merges_saved_and_disabled_then_clears_state() {
    let d = tempfile::tempdir().unwrap();
    let l = list(&[
        row("Wi-Fi", "Disabled", "Intel"),
        row("Ethernet", "Disabled", "Realtek"),
        row("Dock", "Up", "DL"),
    ]);
    let n = nc(Fake::new(&l, Elevated::Exit(5)), &d);
    save_state(&n.state_file, &names(&["Ethernet", "Gone"]), 1.0);
    assert_eq!(
        n.restore(),
        Outcome {
            ok: true,
            msg: "up"
        }
    );
    assert_eq!(
        n.ps.elevated_scripts(),
        vec![restore_script(&names(&["Ethernet", "Gone", "Wi-Fi"]))]
    );
    assert!(load_state(&n.state_file).is_empty());
}

#[test]
fn restore_falls_back_to_all_adapters_then_no_adapters() {
    let d = tempfile::tempdir().unwrap();
    let n = nc(
        Fake::new(&list(&[row("Dock", "Up", "DL")]), Elevated::Exit(0)),
        &d,
    );
    assert_eq!(n.restore().msg, "up");
    assert_eq!(
        n.ps.elevated_scripts(),
        vec![restore_script(&names(&["Dock"]))]
    );
    let n = nc(Fake::new("[]", Elevated::Exit(0)), &d);
    assert_eq!(
        n.restore(),
        Outcome {
            ok: false,
            msg: "no adapters"
        }
    );
    assert!(n.ps.elevated_scripts().is_empty());
}

#[test]
fn restore_cancelled_keeps_state() {
    let d = tempfile::tempdir().unwrap();
    let n = nc(
        Fake::new(
            &list(&[row("Wi-Fi", "Disabled", "Intel")]),
            Elevated::Cancelled,
        ),
        &d,
    );
    save_state(&n.state_file, &names(&["Wi-Fi"]), 1.0);
    assert_eq!(
        n.restore(),
        Outcome {
            ok: false,
            msg: "needs admin"
        }
    );
    assert_eq!(load_state(&n.state_file), names(&["Wi-Fi"]));
}

#[test]
fn is_down_requires_at_least_one_and_all_disabled() {
    let d = tempfile::tempdir().unwrap();
    assert!(!nc(Fake::new("[]", Elevated::Exit(0)), &d).is_down());
    assert!(
        nc(
            Fake::new(
                &list(&[row("A", "Disabled", "x"), row("B", "disabled", "y")]),
                Elevated::Exit(0)
            ),
            &d
        )
        .is_down()
    );
    assert!(
        !nc(
            Fake::new(
                &list(&[row("A", "Disabled", "x"), row("B", "Up", "y")]),
                Elevated::Exit(0)
            ),
            &d
        )
        .is_down()
    );
    // A skipped virtual adapter that is Up does not keep the net "up".
    assert!(
        nc(
            Fake::new(
                &list(&[
                    row("A", "Disabled", "x"),
                    row("vE", "Up", "Hyper-V Virtual")
                ]),
                Elevated::Exit(0)
            ),
            &d
        )
        .is_down()
    );
}

// ------------------------------------------------------------ netstate / toggle

#[test]
fn netstate_message_shape() {
    let m = NetState {
        up: false,
        busy: true,
    }
    .message();
    assert_eq!(m.to_string(), r#"{"up":false,"busy":true,"t":"netstate"}"#);
}

#[test]
fn adopt_reflects_all_disabled() {
    let d = tempfile::tempdir().unwrap();
    let sw = NetSwitch::default();
    assert_eq!(
        sw.state(),
        NetState {
            up: true,
            busy: false
        }
    );
    let n = nc(
        Fake::new(&list(&[row("A", "Disabled", "x")]), Elevated::Exit(0)),
        &d,
    );
    assert_eq!(
        sw.adopt(&n),
        NetState {
            up: false,
            busy: false
        }
    );
    let n = nc(Fake::new("garbage", Elevated::Exit(0)), &d);
    assert_eq!(
        sw.adopt(&n),
        NetState {
            up: true,
            busy: false
        },
        "listing failure reads as up"
    );
}

#[test]
fn toggle_flips_only_on_real_success() {
    let d = tempfile::tempdir().unwrap();
    let up_list = list(&[row("Wi-Fi", "Up", "Intel")]);
    let sw = NetSwitch::default();
    let mut seen = Vec::new();
    // sidecar.py:834 bug: a refused UAC prompt used to flip the switch.
    let r = sw.toggle(&nc(Fake::new(&up_list, Elevated::Cancelled), &d), |s| {
        seen.push(s)
    });
    assert_eq!(
        r,
        Some(Outcome {
            ok: false,
            msg: "needs admin"
        })
    );
    assert_eq!(
        seen,
        vec![
            NetState {
                up: true,
                busy: true
            },
            NetState {
                up: true,
                busy: false
            }
        ]
    );
    // Script ran and failed: still up.
    sw.toggle(&nc(Fake::new(&up_list, Elevated::Exit(1)), &d), |_| {});
    assert!(sw.state().up);
    // Success: down.
    seen.clear();
    sw.toggle(&nc(Fake::new(&up_list, Elevated::Exit(0)), &d), |s| {
        seen.push(s)
    });
    assert_eq!(
        seen,
        vec![
            NetState {
                up: true,
                busy: true
            },
            NetState {
                up: false,
                busy: false
            }
        ]
    );
    // Restore refused: stays down.
    let down_list = list(&[row("Wi-Fi", "Disabled", "Intel")]);
    sw.toggle(&nc(Fake::new(&down_list, Elevated::Cancelled), &d), |_| {});
    assert_eq!(
        sw.state(),
        NetState {
            up: false,
            busy: false
        }
    );
    // Restore ok: up.
    let n = nc(Fake::new(&down_list, Elevated::Exit(0)), &d);
    sw.toggle(&n, |_| {});
    assert!(sw.state().up);
    assert!(n.ps.elevated_scripts()[0].contains("Enable-NetAdapter -Name 'Wi-Fi'"));
}

#[test]
fn toggle_ignored_while_busy() {
    let d = tempfile::tempdir().unwrap();
    let sw = NetSwitch::default();
    sw.state.lock().busy = true;
    let n = nc(
        Fake::new(&list(&[row("Wi-Fi", "Up", "Intel")]), Elevated::Exit(0)),
        &d,
    );
    let mut emitted = 0;
    assert_eq!(sw.toggle(&n, |_| emitted += 1), None);
    assert_eq!(emitted, 0);
    assert!(n.ps.elevated_scripts().is_empty());
}
