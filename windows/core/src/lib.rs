//! Splitwire for Windows, minus the UI.
//!
//! Same design as the macOS app (see `../../Sources/Controller.swift`): ByeDPI's ciadpi runs
//! as a SOCKS proxy on 127.0.0.1, Windows is pointed at it with a PAC served on 127.0.0.1
//! that fails open, the user's previous proxy settings are saved *before* any change and
//! restored on off, quit, ciadpi death, session end and the next launch after a crash.
//!
//! Module owners (parallel build): `log`, `settings`, `proxy`, `autostart`, `engine` are the
//! Win32 system layer; `pac`, `probe`, `warp`, `controller` are the logic layer. Public
//! signatures in these files are the contract between them and the Tauri shell in `../app`:
//! change a signature only if unavoidable, and say so.
//!
//! Everything compiles on macOS too (stubs where Win32 is needed) so the UI can be run there
//! in demo mode and the logic can be unit-tested.

pub mod autostart;
pub mod controller;
pub mod engine;
pub mod log;
pub mod pac;
pub mod probe;
pub mod proxy;
pub mod settings;
pub mod update;
pub mod warp;

/// Opens a file (or an http(s) URL) with its default app.
pub fn open_path(path: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer.exe opens a file with its default app, a URL in the default browser; no
        // console window.
        let _ = std::process::Command::new("explorer.exe").arg(path).creation_flags(0x0800_0000).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(child) = std::process::Command::new("xdg-open").arg(path).spawn() {
            reap(child);
        }
    }
}

/// Waits for a started program on a thread of its own, so it leaves no zombie behind (a tray
/// app runs for days).
#[cfg(all(unix, not(target_os = "macos")))]
pub fn reap(mut child: std::process::Child) {
    let _ = std::thread::Builder::new().name("reap".into()).spawn(move || {
        let _ = child.wait();
    });
}

/// Runs `program` with no console window (CREATE_NO_WINDOW on Windows) and returns
/// (exit code, stdout+stderr). Exit code -1 if it could not be started.
pub fn run_hidden(program: &str, args: &[&str]) -> (i32, String) {
    let mut cmd = std::process::Command::new(program);
    // No stdin: a tool that asks a question (warp-cli wants its terms accepted) gets EOF and
    // fails at once, instead of waiting on, or reading, the terminal Splitwire was started from.
    cmd.args(args).stdin(std::process::Stdio::null());
    // Linux: a session of its own, with no controlling terminal, so nothing it runs can open
    // /dev/tty and ask there either.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid(2) is async-signal-safe; nothing else runs between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(-1), s)
        }
        Err(e) => (-1, e.to_string()),
    }
}
