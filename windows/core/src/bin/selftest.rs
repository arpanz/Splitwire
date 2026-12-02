//! `splitwire-selftest <path-to-ciadpi>`: end-to-end check of splitwire-core on a real
//! Windows or Linux machine, no UI. CI runs it on windows-latest and on Ubuntu (inside
//! `dbus-run-session`, so GNOME's settings are real dconf ones) after `cargo build --release`.
//! On Linux "LAN" is the desktop's own proxy setting (see `proxy.rs`).
//!
//! It changes the current user's proxy settings, so it snapshots every connection first and
//! a guard puts them back however the run ends (success, failed check, or panic).
//! Each check prints PASS / FAIL (hard: the run stops) or INFO / WARN (reported only).
//! Exit code: 0 all hard checks passed, 1 a hard check failed or something panicked,
//! 2 bad usage or not Windows.
//!
//! Steps, which also document the contract the app relies on:
//!   a) the default flags start ciadpi, it listens on 127.0.0.1, stop() frees the port
//!   b) snapshot of every connection (LAN + RAS/VPN entries)
//!   c) PAC server up, LAN pointed at it, read back
//!   d) a site opens through ciadpi; the PAC is served with the SOCKS port and a DIRECT fallback
//!   e) fail-open: ciadpi stopped, then the PAC URL dead, apps that use the system proxy still work
//!   f) restore every snapshot, read back, compare
//!   g) the Controller turns on and off, and leaves every connection as it was, ciadpi's port
//!      free and no owned.json
//!   h) crash: a Splitwire killed while on (a child run of this binary, killed with
//!      TerminateProcess) leaves its PAC set but dead and ciadpi gone; the next start puts
//!      every connection back and removes owned.json
//!   i) Linux: the same crash, then `Splitwire --recover` (the login entry a crash or logout
//!      leaves) puts every connection back and removes owned.json and that entry
//!
//! "Put back" means every per-connection option (flags incl. auto-detect, manual proxy
//! server, bypass list, setup script URL) reads back equal to the snapshot, in the form
//! `proxy::restore` promises (see `expected_after_restore`).

use std::fmt::Display;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use splitwire_core::controller::{Command, Controller, Phase, State};
use splitwire_core::engine::{self, Engine};
use splitwire_core::pac::PacServer;
use splitwire_core::probe::{self, Verdict};
use splitwire_core::proxy::{self, ConnSettings};
use splitwire_core::{run_hidden, settings};

/// PROXY_TYPE_* bits in `ConnSettings::flags`.
const PROXY_TYPE_DIRECT: u32 = 1;
const PROXY_TYPE_PROXY: u32 = 2;
const PROXY_TYPE_AUTO_PROXY_URL: u32 = 4;
const PROXY_TYPE_AUTO_DETECT: u32 = 8;

/// `splitwire-selftest --crash-child <ciadpi>`: step h's child run (turns on, then waits to be killed).
const CRASH_CHILD: &str = "--crash-child";

const TEST_HOST: &str = "example.com";
const TEST_URL: &str = "https://example.com/";

type Step = Result<(), String>;

const SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == CRASH_CHILD && SUPPORTED {
        // Uses the parent's scratch %APPDATA% / %LOCALAPPDATA% (inherited).
        std::process::exit(crash_child(Path::new(&args[2])));
    }
    if args.len() != 2 {
        eprintln!("usage: splitwire-selftest <path-to-ciadpi.exe>");
        std::process::exit(2);
    }
    if !SUPPORTED {
        eprintln!("splitwire-selftest changes the system proxy settings; it only runs on Windows and Linux");
        std::process::exit(2);
    }
    let ciadpi = PathBuf::from(&args[1]);
    let ciadpi = std::fs::canonicalize(&ciadpi).unwrap_or(ciadpi);
    if !ciadpi.is_file() {
        eprintln!("not a file: {}", ciadpi.display());
        std::process::exit(2);
    }

    // Settings, owned.json and the log go to a scratch dir, never the real profile. Set before
    // any splitwire-core call, so nothing has read (or cached) the real paths yet.
    let scratch = std::env::temp_dir().join(format!("splitwire-selftest-{}", std::process::id()));
    let vars = if cfg!(windows) {
        vec![("APPDATA", scratch.join("Roaming")), ("LOCALAPPDATA", scratch.join("Local"))]
    } else {
        vec![("SPLITWIRE_TEST_HOME", scratch.join("home"))]
    };
    for (var, dir) in vars {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("cannot create {}: {e}", dir.display());
            std::process::exit(2);
        }
        std::env::set_var(var, &dir);
    }
    splitwire_core::log::init();
    println!("splitwire-selftest");
    println!("  ciadpi   {}", ciadpi.display());
    println!("  scratch  {}", scratch.display());

    let outcome = std::panic::catch_unwind(|| run(&ciadpi, &scratch));
    let code = match outcome {
        Ok(Ok(())) => {
            println!("\nALL HARD CHECKS PASSED");
            0
        }
        Ok(Err(e)) => {
            println!("\nFAILED: {e}");
            1
        }
        Err(_) => {
            println!("\nFAILED: panicked (message above)");
            1
        }
    };
    if code != 0 {
        print_log_tail(40);
    }
    std::process::exit(code);
}

fn run(ciadpi: &Path, scratch: &Path) -> Step {
    step_a_default_flags(ciadpi)?;
    let snapshots = step_b_snapshot()?;

    // From here on proxy settings change. Declared before everything that changes them, so it
    // is dropped last: on return, on `?` and while unwinding from a panic.
    let _restore = RestoreGuard(snapshots.clone());
    let lan_before = snapshots
        .iter()
        .find(|s| s.connection.is_none())
        .cloned()
        .ok_or("proxy::connections() has no LAN entry (None)")?;

    let mut engine = Engine::new(ciadpi.to_path_buf());
    let result = steps_c_to_e(&mut engine, &lan_before);
    engine.stop();
    result?;

    step_f_restore(&snapshots)?;
    // Our ciadpi must be gone first: Controller::start kills ciadpi processes with this path.
    step_g_controller(ciadpi, scratch, &snapshots)?;
    step_h_crash(ciadpi, &snapshots)?;
    #[cfg(target_os = "linux")]
    step_i_recover_at_login(ciadpi, &snapshots)?;
    Ok(())
}

fn steps_c_to_e(engine: &mut Engine, lan_before: &ConnSettings) -> Step {
    let port = engine::free_port(settings::SOCKS_PORT, &[]);
    let started = engine.start(settings::DEFAULT_FLAGS, port);
    check(started.is_ok(), "ciadpi started for steps c-e", started.err().unwrap_or(format!("port {port}")))?;
    check(wait_until(Duration::from_secs(5), || engine::port_listening(port)), "ciadpi listening for steps c-e", port)?;

    let pac = step_c_pac(port, lan_before)?;
    step_d_through_ciadpi(port, &pac)?;
    step_e_fail_open(engine, port, &pac)
}

// a) ----------------------------------------------------------------------------------------

fn step_a_default_flags(ciadpi: &Path) -> Step {
    section("a) default flags: ciadpi starts, listens on 127.0.0.1, stops");
    check(
        engine::forbidden_flag(settings::DEFAULT_FLAGS).is_none(),
        "DEFAULT_FLAGS contain no forbidden flag",
        settings::DEFAULT_FLAGS,
    )?;
    let port = engine::free_port(settings::SOCKS_PORT, &[]);
    let mut argv: Vec<String> = settings::FIXED_ARGS.iter().map(|s| s.to_string()).collect();
    argv.extend(["-p".to_string(), port.to_string()]);
    argv.extend(engine::tokenize(settings::DEFAULT_FLAGS));
    info("argv", argv.join(" "));

    let mut engine = Engine::new(ciadpi.to_path_buf());
    let result = (|| {
        let t = Instant::now();
        let started = engine.start(settings::DEFAULT_FLAGS, port);
        let ms = t.elapsed().as_millis();
        check(started.is_ok(), "Engine::start(DEFAULT_FLAGS)", started.err().unwrap_or(format!("port {port}, {ms} ms")))?;
        check(engine.is_running(), "is_running()", "true")?;
        // start() returns after 1.5 s even if a cold first launch hasn't bound yet.
        check(wait_until(Duration::from_secs(5), || engine::port_listening(port)), "port listening", format!("127.0.0.1:{port}"))?;
        check(engine.port() == port && engine.flags() == settings::DEFAULT_FLAGS, "port() and flags() report the start args", port)?;
        engine.stop();
        check(!engine.is_running(), "stop(): not running", "false")?;
        check(wait_until(Duration::from_secs(3), || !engine::port_listening(port)), "stop(): port released", port)?;
        check(engine.take_unexpected_exit().is_none(), "stop() is not reported as an unexpected exit", "None")
    })();
    engine.stop();
    result
}

// b) ----------------------------------------------------------------------------------------

fn step_b_snapshot() -> Result<Vec<ConnSettings>, String> {
    section("b) snapshot every connection");
    let connections = proxy::connections();
    check(connections.contains(&None), "connections() includes LAN", format!("{} connection(s)", connections.len()))?;
    let mut snapshots = Vec::new();
    for c in &connections {
        let s = proxy::get(c.as_deref());
        check(s.is_ok(), "proxy::get", format!("{}: {}", conn_name(c.as_deref()), s.as_ref().err().map_or("ok", |e| e)))?;
        let s = s.unwrap_or_else(|_| unreachable!());
        info("snapshot", describe(&s));
        if let Some(url) = s.autoconfig_url.as_deref().filter(|u| proxy::is_ours(Some(u))) {
            // A live one means Splitwire is running: the final restore would switch it off
            // under it. A dead one is a crash leftover, which restore treats as none.
            let live = !probe::fetch(url).is_empty();
            check(!live, "no Splitwire running (quit it first)", format!("{} uses {url}", conn_name(c.as_deref())))?;
            warn("snapshot", "points at a dead Splitwire PAC (crash leftover); restore treats it as none");
        }
        snapshots.push(s);
    }
    info("active VPN", format!("{:?}", proxy::active_vpn()));
    Ok(snapshots)
}

// c) ----------------------------------------------------------------------------------------

fn step_c_pac(socks: u16, lan_before: &ConnSettings) -> Result<PacServer, String> {
    section("c) PAC server, LAN pointed at it");
    let pac = PacServer::start(settings::PAC_PORT)?;
    pass("PacServer::start", format!("127.0.0.1:{} (preferred {})", pac.port(), settings::PAC_PORT));
    check(pac.failure().is_none(), "PAC listener alive", "failure() is None")?;

    let url_before = pac.url();
    let changed = pac.update(Some(socks), &[]);
    let url = pac.url();
    check(changed && url != url_before, "update(Some(port)) changes the script and the URL", format!("{url_before} -> {url}"))?;
    check(proxy::is_ours(Some(&url)), "is_ours(url)", &url)?;

    let set = proxy::set_pac(None, &url);
    check(set.is_ok(), "set_pac(LAN)", set.err().unwrap_or_else(|| url.clone()))?;
    let now = proxy::get(None)?;
    info("LAN now", describe(&now));
    check(now.flags & PROXY_TYPE_AUTO_PROXY_URL != 0, "flags has AUTO_PROXY_URL", now.flags)?;
    check(now.autoconfig_url.as_deref() == Some(url.as_str()), "autoconfig URL matches", format!("{:?}", now.autoconfig_url))?;
    check(now.flags & PROXY_TYPE_AUTO_DETECT == 0, "auto-detect off (WPAD can't win)", now.flags)?;
    check(now.flags & PROXY_TYPE_PROXY == 0, "manual proxy off while the PAC is set", now.flags)?;
    check(
        now.proxy_server == lan_before.proxy_server && now.proxy_bypass == lan_before.proxy_bypass,
        "manual proxy server and bypass kept",
        format!("{:?} / {:?}", now.proxy_server, now.proxy_bypass),
    )?;

    // What .NET Framework apps (WinHTTP's PAC engine) make of the script. Informational: the
    // PAC offers SOCKS first, which WinINet understands and WinHTTP does not.
    if !cfg!(windows) {
        return Ok(pac);
    }
    let (code, out, ms) = powershell(
        "powershell.exe",
        &format!("[System.Net.WebRequest]::GetSystemWebProxy().GetProxy([Uri]'{TEST_URL}').AbsoluteUri"),
    );
    info("GetSystemWebProxy().GetProxy", format!("exit {code}, {ms} ms: {out}"));
    if out.contains(&format!("127.0.0.1:{socks}")) {
        warn("GetSystemWebProxy", "returns the SOCKS port as an HTTP proxy: .NET Framework apps may fail while on");
    }
    Ok(pac)
}

// d) ----------------------------------------------------------------------------------------

fn step_d_through_ciadpi(socks: u16, pac: &PacServer) -> Step {
    section("d) through ciadpi, and the PAC as served");
    let direct = probe::probe(TEST_HOST, None);
    info("probe direct (baseline)", format!("{TEST_HOST}: {:?}, {}", direct.verdict, direct.detail));
    let r = probe::probe(TEST_HOST, Some(socks));
    let detail = format!("{TEST_HOST}: {:?}, {}", r.verdict, r.detail);
    if direct.verdict == Verdict::Pass {
        check(r.verdict == Verdict::Pass, "probe via SOCKS", detail)?;
    } else {
        warn("probe via SOCKS (not checked: no direct network)", detail);
    }

    let body = probe::fetch(&pac.url());
    let summary = format!("{} bytes from {}", body.len(), pac.url());
    check(body.contains(&format!("127.0.0.1:{socks}")), "PAC served with the SOCKS port", &summary)?;
    check(body.contains("DIRECT"), "PAC has a DIRECT fallback (fails open)", &summary)
}

// e) ----------------------------------------------------------------------------------------

fn step_e_fail_open(engine: &mut Engine, socks: u16, pac: &PacServer) -> Step {
    section("e) fail-open (informational, except the last case on Windows)");
    if cfg!(windows) {
        note("curl.exe ignores the system proxy: it is the direct-network baseline.");
        note("PowerShell 5.1 Invoke-WebRequest uses the system proxy through .NET Framework (WinHTTP's PAC engine).");
        note("MSXML2.XMLHTTP uses WinINet, the stack browsers' proxy settings come from.");
    } else {
        note("curl ignores the system proxy: it is the direct-network baseline.");
        note("Headless Chrome reads GNOME's proxy settings (XDG_CURRENT_DESKTOP=GNOME), as Chrome on the desktop does.");
    }

    request_scenario("PAC set, ciadpi running");

    engine.stop();
    let released = wait_until(Duration::from_secs(3), || !engine::port_listening(socks));
    info("ciadpi stopped", format!("port {socks} released: {released}"));
    request_scenario("PAC set, ciadpi stopped (PAC's DIRECT fallback)");

    let dead = engine::free_port(settings::PAC_PORT + 300, &[pac.port(), socks]);
    let dead_url = format!("http://127.0.0.1:{dead}/splitwire.pac?v=selftest");
    let set = proxy::set_pac(None, &dead_url);
    check(set.is_ok(), "set_pac(LAN, dead URL)", set.err().unwrap_or_else(|| dead_url.clone()))?;
    let (curl_ok, mut ps_ok) = request_scenario("PAC URL not answering, ciadpi stopped (app crashed)");
    if curl_ok && !ps_ok {
        note("retrying once");
        ps_ok = request_scenario("PAC URL not answering, retry").1;
    }
    // Nothing of ours is answering now. If the network works but a system-proxy app can't get
    // out, Splitwire would not fail open: that is a real failure. (On Linux reported only until
    // headless Chrome's reading of the desktop settings is proven on CI.)
    if !cfg!(windows) {
        if curl_ok && !ps_ok {
            warn("fail-open", "headless Chrome didn't load the page with nothing of ours running (see above)");
        }
        return Ok(());
    }
    check(
        !curl_ok || ps_ok,
        "system-proxy app (.NET/WinHTTP) works with nothing of ours running",
        if curl_ok { "PowerShell 5.1 request result above" } else { "skipped: no direct network (curl failed)" },
    )
}

/// One fail-open case on Linux: a direct curl, and a browser that follows the desktop's proxy
/// settings. Returns (curl ok, Chrome ok); Chrome missing counts as ok.
#[cfg(not(windows))]
fn request_scenario(title: &str) -> (bool, bool) {
    println!("  -- {title}");
    let t = Instant::now();
    let (code, out) = run_hidden(probe::curl(), &["-sS", "-o", "/dev/null", "-w", "HTTP %{http_code}", "--max-time", "15", TEST_URL]);
    let curl_ok = code == 0;
    timing("curl (direct)", curl_ok, t.elapsed().as_millis(), out.trim());

    let Some(chrome) = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"]
        .iter()
        .flat_map(|n| ["/usr/bin", "/usr/local/bin", "/snap/bin"].iter().map(move |d| Path::new(d).join(n)))
        .find(|p| p.is_file())
    else {
        info("headless Chrome", "not installed");
        return (curl_ok, true);
    };
    let profile = std::env::temp_dir().join(format!("splitwire-selftest-chrome-{}", std::process::id()));
    let t = Instant::now();
    let out = std::process::Command::new("timeout")
        .arg("40")
        .arg(&chrome)
        .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--timeout=20000"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--dump-dom", TEST_URL])
        .env("XDG_CURRENT_DESKTOP", "GNOME")
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_dir_all(&profile);
    let (ok, detail) = match out {
        Ok(o) => {
            let body = String::from_utf8_lossy(&o.stdout);
            let ok = body.contains("Example Domain");
            (ok, if ok { "page loaded".to_string() } else { format!("{} bytes, exit {:?}", body.len(), o.status.code()) })
        }
        Err(e) => (false, format!("could not run: {e}")),
    };
    timing("headless Chrome (desktop proxy settings)", ok, t.elapsed().as_millis(), &detail);
    (curl_ok, ok)
}

/// One fail-open case: a direct curl and system-proxy requests. Returns (curl ok, PowerShell 5.1 ok).
#[cfg(windows)]
fn request_scenario(title: &str) -> (bool, bool) {
    println!("  -- {title}");
    let t = Instant::now();
    let (code, out) = run_hidden(
        probe::curl(),
        // --ssl-no-revoke: Schannel's revocation check would otherwise use the system proxy.
        &["-sS", "--ssl-no-revoke", "-o", "NUL", "-w", "HTTP %{http_code}", "--max-time", "15", TEST_URL],
    );
    let curl_ok = code == 0;
    timing("curl.exe (direct)", curl_ok, t.elapsed().as_millis(), out.trim());

    let iwr = format!(
        "$ProgressPreference = 'SilentlyContinue'; \
         try {{ $r = Invoke-WebRequest -UseBasicParsing -TimeoutSec 20 -Uri '{TEST_URL}'; \"HTTP $($r.StatusCode)\" }} \
         catch {{ \"ERROR $($_.Exception.Message)\"; exit 1 }}"
    );
    let (code, out, ms) = powershell("powershell.exe", &iwr);
    let ps_ok = code == 0;
    timing("PowerShell 5.1 Invoke-WebRequest", ps_ok, ms, &out);

    // WinINet, like browsers that follow the Windows settings. Informational.
    let xhr = format!(
        "$j = Start-Job {{ try {{ $x = New-Object -ComObject MSXML2.XMLHTTP; $x.open('GET', '{TEST_URL}', $false); $x.send(); \"HTTP $($x.status)\" }} \
         catch {{ \"ERROR $($_.Exception.Message)\" }} }}; \
         if (Wait-Job $j -Timeout 30) {{ $r = Receive-Job $j; $r; if ($r -notlike 'HTTP*') {{ exit 1 }} }} \
         else {{ Stop-Job $j; \"ERROR no answer in 30 s\"; exit 1 }}"
    );
    let (code, out, ms) = powershell("powershell.exe", &xhr);
    timing("MSXML2.XMLHTTP (WinINet)", code == 0, ms, &out);

    // PowerShell 7 (.NET HttpClient) if the machine has it.
    let (code, out, ms) = powershell("pwsh", &iwr);
    if code == -1 {
        info("pwsh Invoke-WebRequest", "pwsh not available");
    } else {
        timing("pwsh Invoke-WebRequest", code == 0, ms, &out);
    }
    (curl_ok, ps_ok)
}

// f) ----------------------------------------------------------------------------------------

fn step_f_restore(snapshots: &[ConnSettings]) -> Step {
    section("f) restore every snapshot");
    for s in snapshots {
        let name = conn_name(s.connection.as_deref());
        let r = proxy::restore(s);
        check(r.is_ok(), "proxy::restore", format!("{name}: {}", r.err().unwrap_or_else(|| "ok".into())))?;
        let now = proxy::get(s.connection.as_deref())?;
        let want = expected_after_restore(s);
        check(now == want, "read back equals the snapshot", format!("{}  (want {})", describe(&now), describe(&want)))?;
    }
    Ok(())
}

// g) ----------------------------------------------------------------------------------------

fn step_g_controller(ciadpi: &Path, scratch: &Path, snapshots: &[ConnSettings]) -> Step {
    section("g) Controller: on, off, shutdown");
    // Otherwise the controller would read and write the real settings and owned.json.
    let data = settings::data_dir();
    check(data.starts_with(scratch), "settings::data_dir() is in the scratch dir", data.display())?;

    // Prints each phase change as it happens.
    let t0 = Instant::now();
    let last_phase: Mutex<Option<Phase>> = Mutex::new(None);
    let on_change = move |s: &State| {
        if let Ok(mut last) = last_phase.lock() {
            if last.as_ref() != Some(&s.phase) {
                println!("        [{:>5} ms] phase {:?}, busy {}, port {:?}", t0.elapsed().as_millis(), s.phase, s.busy, s.active_port);
                *last = Some(s.phase.clone());
            }
        }
    };
    let ctl = Controller::start(ciadpi.to_path_buf(), Box::new(on_change));
    let result = controller_on_off(&ctl, snapshots);
    let t = Instant::now();
    ctl.shutdown();
    info("shutdown()", format!("{} ms", t.elapsed().as_millis()));
    result?;

    check(settings::load_owned().is_empty(), "no snapshot left in owned.json", settings::data_dir().display())?;
    all_restored(snapshots, "after shutdown")
}

fn controller_on_off(ctl: &Controller, snapshots: &[ConnSettings]) -> Step {
    let limit = Duration::from_secs(15);

    ctl.send(Command::SetOn(true));
    let (s, ms) = wait_for(ctl, limit, |s| !s.busy && matches!(s.phase, Phase::On | Phase::Failed(_)));
    check(s.phase == Phase::On, "SetOn(true) -> On", format!("{:?} after {ms} ms, port {:?}, note {:?}", s.phase, s.active_port, s.note))?;
    let port = s.active_port.ok_or("On without an active_port")?;
    check(wait_until(Duration::from_secs(5), || engine::port_listening(port)), "ciadpi listening", port)?;

    let lan = proxy::get(None)?;
    let ours = lan.flags & PROXY_TYPE_AUTO_PROXY_URL != 0 && proxy::is_ours(lan.autoconfig_url.as_deref());
    check(ours, "LAN points at our PAC", describe(&lan))?;
    let body = lan.autoconfig_url.as_deref().map(probe::fetch).unwrap_or_default();
    check(body.contains(&format!("127.0.0.1:{port}")), "its PAC sends traffic to the active port", format!("{} bytes", body.len()))?;

    ctl.send(Command::SetOn(false));
    let (s, ms) = wait_for(ctl, limit, |s| !s.busy && matches!(s.phase, Phase::Off | Phase::Failed(_)));
    check(s.phase == Phase::Off, "SetOn(false) -> Off", format!("{:?} after {ms} ms", s.phase))?;
    check(!s.want_on, "want_on false", s.want_on)?;
    check(wait_until(Duration::from_secs(5), || !engine::port_listening(port)), "ciadpi stopped, port released", port)?;
    check(settings::load_owned().is_empty(), "no snapshot left in owned.json after off", settings::data_dir().display())?;
    all_restored(snapshots, "after off")
}

/// Every connection reads back as its snapshot (all four per-connection options).
fn all_restored(snapshots: &[ConnSettings], when: &str) -> Step {
    for snap in snapshots {
        let now = proxy::get(snap.connection.as_deref())?;
        let want = expected_after_restore(snap);
        check(now == want, &format!("{} {when} equals the snapshot", conn_name(snap.connection.as_deref())), format!("{}  (want {})", describe(&now), describe(&want)))?;
    }
    Ok(())
}

// h) ----------------------------------------------------------------------------------------

fn step_h_crash(ciadpi: &Path, snapshots: &[ConnSettings]) -> Step {
    section("h) crash while on, then the next start");
    crash(ciadpi)?;

    // The next start, with the bypass left off so the recovery alone is tested.
    let mut s = settings::Settings::load();
    info("want_on saved by the child", s.want_on);
    s.want_on = false;
    s.save().map_err(|e| format!("could not save the settings: {e}"))?;
    let ctl = Controller::start(ciadpi.to_path_buf(), Box::new(|_s: &State| {}));
    let result = (|| {
        let cleaned = wait_until(Duration::from_secs(15), || settings::load_owned().is_empty());
        check(cleaned, "next start: owned.json removed", settings::data_dir().display())?;
        all_restored(snapshots, "after recovery")
    })();
    ctl.shutdown();
    result?;
    all_restored(snapshots, "after the recovering run quit")
}

// i) ----------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn step_i_recover_at_login(ciadpi: &Path, snapshots: &[ConnSettings]) -> Step {
    section("i) crash while on, then `Splitwire --recover` at the next login");
    let entry = settings::test_dir().ok_or("SPLITWIRE_TEST_HOME is not set")?.join("autostart/io.github.arpanz.splitwire-recover.desktop");
    crash(ciadpi)?;
    let text = std::fs::read_to_string(&entry).unwrap_or_default();
    check(text.contains(" --recover"), "the crashed run left the --recover login entry", entry.display())?;
    splitwire_core::controller::recover_at_login();
    check(settings::load_owned().is_empty(), "--recover: owned.json removed", settings::data_dir().display())?;
    check(!entry.exists(), "--recover: the login entry removed", entry.display())?;
    all_restored(snapshots, "after --recover")
}

/// Runs a child of this binary that turns the bypass on, kills it (as a crash), and checks
/// what that leaves behind: the snapshot, the PAC set but dead, ciadpi gone.
fn crash(ciadpi: &Path) -> Step {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut child = std::process::Command::new(exe)
        .arg(CRASH_CHILD)
        .arg(ciadpi)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("could not start the crash child: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                println!("        child: {line}");
                if let Some(port) = line.strip_prefix("READY ").and_then(|p| p.trim().parse::<u16>().ok()) {
                    let _ = tx.send(port);
                }
            }
        });
    }
    let ready = rx.recv_timeout(Duration::from_secs(40));
    // TerminateProcess / SIGKILL: no shutdown, no destructors, as in a crash or `kill -9`.
    let _ = child.kill();
    let _ = child.wait();
    let port = ready.map_err(|_| "the crash child did not turn on within 40 s".to_string())?;
    pass("child on, then killed", format!("its ciadpi was on port {port}"));

    // What a crash leaves behind.
    check(!settings::load_owned().is_empty(), "owned.json left with the snapshot", settings::data_dir().display())?;
    let lan = proxy::get(None)?;
    let url = lan.autoconfig_url.clone().filter(|u| proxy::is_ours(Some(u)));
    check(url.is_some(), "LAN still points at the crashed Splitwire's PAC", describe(&lan))?;
    check(probe::fetch(url.as_deref().unwrap_or_default()).is_empty(), "that PAC URL is dead (apps go direct)", url.unwrap_or_default())?;
    let how = if cfg!(windows) { "kill-on-close job" } else { "PR_SET_PDEATHSIG" };
    check(wait_until(Duration::from_secs(5), || !engine::port_listening(port)), &format!("ciadpi died with it ({how})"), port)
}

/// Step h's child: on, prints `READY <port>`, then waits to be killed. Exit 1 if it can't.
fn crash_child(ciadpi: &Path) -> i32 {
    splitwire_core::log::init();
    let ctl = Controller::start(ciadpi.to_path_buf(), Box::new(|_s: &State| {}));
    ctl.send(Command::SetOn(true));
    let (s, ms) = wait_for(&ctl, Duration::from_secs(20), |s| !s.busy && matches!(s.phase, Phase::On | Phase::Failed(_)));
    match (s.phase, s.active_port) {
        (Phase::On, Some(port)) => {
            println!("READY {port}");
            let _ = std::io::stdout().flush();
            // Never returns: Controller's Drop would put everything back.
            loop {
                sleep(Duration::from_secs(60));
            }
        }
        (phase, _) => {
            println!("did not turn on after {ms} ms: {phase:?}");
            ctl.shutdown();
            1
        }
    }
}

fn wait_for(ctl: &Controller, limit: Duration, done: impl Fn(&State) -> bool) -> (State, u128) {
    let t = Instant::now();
    loop {
        let s = ctl.state();
        if done(&s) || t.elapsed() >= limit {
            return (s, t.elapsed().as_millis());
        }
        sleep(Duration::from_millis(100));
    }
}

// Restore guard --------------------------------------------------------------------------

/// Puts every snapshot back when dropped. Restoring twice is harmless.
struct RestoreGuard(Vec<ConnSettings>);

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        println!("\n== cleanup: restoring the proxy snapshot");
        for s in &self.0 {
            let name = conn_name(s.connection.as_deref());
            match proxy::restore(s) {
                Ok(()) => println!("  restored {name}"),
                Err(e) => println!("  COULD NOT RESTORE {name}: {e}\n  wanted: {}", describe(s)),
            }
        }
    }
}

/// What `proxy::restore(prev)` promises to leave: `prev`, except that an autoconfig URL of our
/// own (left by a crash) or an empty one counts as none, AUTO_PROXY_URL goes when there is no
/// URL, and DIRECT is always set (WinINet's own normal form).
fn expected_after_restore(prev: &ConnSettings) -> ConnSettings {
    let mut want = prev.clone();
    if proxy::is_ours(want.autoconfig_url.as_deref()) || want.autoconfig_url.as_deref() == Some("") {
        want.autoconfig_url = None;
    }
    if want.autoconfig_url.is_none() {
        want.flags &= !PROXY_TYPE_AUTO_PROXY_URL;
    }
    want.flags |= PROXY_TYPE_DIRECT;
    want
}

// Helpers --------------------------------------------------------------------------------

fn section(title: &str) {
    println!("\n== {title}");
}

fn pass(what: &str, detail: impl Display) {
    println!("  PASS  {what}: {detail}");
}

fn info(what: &str, detail: impl Display) {
    println!("  INFO  {what}: {detail}");
}

fn warn(what: &str, detail: impl Display) {
    println!("  WARN  {what}: {detail}");
}

fn note(text: &str) {
    println!("        {text}");
}

fn timing(what: &str, ok: bool, ms: u128, out: &str) {
    let verdict = if ok { "ok" } else { "failed" };
    println!("  INFO  {what}: {verdict} in {ms} ms: {out}");
}

/// PASS and Ok, or FAIL and Err (which ends the run).
fn check(ok: bool, what: &str, detail: impl Display) -> Step {
    if ok {
        pass(what, detail);
        Ok(())
    } else {
        println!("  FAIL  {what}: {detail}");
        Err(format!("{what}: {detail}"))
    }
}

fn wait_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while !done() {
        if t.elapsed() >= limit {
            return false;
        }
        sleep(Duration::from_millis(100));
    }
    true
}

fn conn_name(connection: Option<&str>) -> &str {
    connection.unwrap_or("LAN")
}

fn describe(s: &ConnSettings) -> String {
    let bits = [
        (PROXY_TYPE_DIRECT, "DIRECT"),
        (PROXY_TYPE_PROXY, "PROXY"),
        (PROXY_TYPE_AUTO_PROXY_URL, "AUTO_PROXY_URL"),
        (PROXY_TYPE_AUTO_DETECT, "AUTO_DETECT"),
        (proxy::PROXY_TYPE_ENV, "ENV"),
    ];
    let names: Vec<&str> = bits.iter().filter(|(bit, _)| s.flags & bit != 0).map(|(_, name)| *name).collect();
    format!(
        "{}: flags {} ({}), server {:?}, bypass {:?}, url {:?}",
        conn_name(s.connection.as_deref()),
        s.flags,
        names.join("|"),
        s.proxy_server,
        s.proxy_bypass,
        s.autoconfig_url
    )
}

/// Runs a PowerShell script as -EncodedCommand (so no quoting can go wrong) with a hidden
/// window. Returns (exit code, trimmed output, ms); exit code -1 if `exe` could not start.
#[cfg_attr(not(windows), allow(dead_code))]
fn powershell(exe: &str, script: &str) -> (i32, String, u128) {
    let utf16le: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64(&utf16le);
    let t = Instant::now();
    let args = ["-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded];
    let (code, out) = run_hidden(exe, &args);
    (code, out.trim().replace(['\r', '\n'], " "), t.elapsed().as_millis())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn print_log_tail(lines: usize) {
    let path = splitwire_core::log::path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        println!("(no log at {})", path.display());
        return;
    };
    let all: Vec<&str> = text.lines().collect();
    println!("\n== last {lines} lines of {}", path.display());
    for line in &all[all.len().saturating_sub(lines)..] {
        println!("  {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
