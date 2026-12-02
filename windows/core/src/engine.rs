//! One ciadpi.exe child bound to 127.0.0.1 only. Spawned suspended with CREATE_NO_WINDOW,
//! assigned to a Job Object with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (so it dies with the app,
//! even on a crash), then resumed. Stopped with TerminateProcess. stdout/stderr are read on
//! a thread and the last ~20 lines kept, for error messages.
//!
//! Not thread-safe; owned by the controller's worker thread. On Linux the child gets
//! PR_SET_PDEATHSIG(SIGKILL), so it dies with the app too: that signal follows the *thread*
//! that spawned it, so `start` must only ever be called from a long-lived thread (the
//! controller's worker, which lives as long as the app). Elsewhere (macOS tests) plain
//! std::process.
//!
//! Implementation: std::process::Command spawns the child (it quotes the arguments and sets up
//! the pipe); on Windows with CREATE_SUSPENDED | CREATE_NO_WINDOW, after which the child is put
//! in the Engine's job and its one thread (found with a Toolhelp snapshot) is resumed. A child
//! that can't be put in the job is killed, never resumed. stdout and stderr share one pipe.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Lines of output kept.
const KEEP_LINES: usize = 20;
/// How long start() waits for the port to answer.
const START_WAIT: Duration = Duration::from_millis(1500);
const POLL: Duration = Duration::from_millis(25);
/// How long stop() waits for the child to die.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// How long to let the reader catch the last output of a child that exited.
const DRAIN_WAIT: Duration = Duration::from_millis(200);

type Recent = Arc<Mutex<VecDeque<String>>>;

pub struct Engine {
    binary: PathBuf,
    port: u16,
    flags: String,
    /// The running child; None once stopped, or once its exit was reported.
    child: Option<Child>,
    /// Output of the current child (a fresh buffer per start).
    recent: Recent,
    reader: Option<JoinHandle<()>>,
    /// Kill-on-close job every child is put in; open for the Engine's lifetime.
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

// The controller moves the Engine to its worker thread.
const _: fn() = || {
    fn is_send<T: Send>() {}
    is_send::<Engine>();
};

impl Engine {
    pub fn new(binary: PathBuf) -> Engine {
        Engine {
            binary,
            port: 0,
            flags: String::new(),
            child: None,
            recent: Recent::default(),
            reader: None,
            #[cfg(windows)]
            job: None,
        }
    }

    /// Stops any running child, then starts ciadpi with FIXED_ARGS, `-p port`, tokenize(flags),
    /// and `-i 127.0.0.1 -p port` again (last, so it wins over anything in the flags).
    /// Refuses forbidden flags. Waits until the port answers (up to ~1.5 s; ciadpi calls
    /// StartServiceCtrlDispatcher first) or the child exits; on exit, Err with its output.
    /// Still running but not answering after 1.5 s counts as started (as on macOS).
    pub fn start(&mut self, flags: &str, port: u16) -> Result<(), String> {
        self.stop();
        if let Some(bad) = forbidden_flag(flags) {
            return Err(format!("{} is not allowed: the app sets the listen address and port itself", bad));
        }
        self.port = port;
        self.flags = flags.to_string();
        let recent = Recent::default();
        self.recent = recent.clone();

        let mut args: Vec<String> = crate::settings::FIXED_ARGS.iter().map(|s| s.to_string()).collect();
        args.push("-p".into());
        args.push(port.to_string());
        args.extend(tokenize(flags));
        // Again after the user's flags: for ciadpi the last -i/-p wins, so nothing in them can
        // move the listener off 127.0.0.1:<port> even if forbidden_flag missed a spelling.
        args.extend(["-i".to_string(), "127.0.0.1".to_string(), "-p".to_string(), port.to_string()]);

        let (out_r, out_w) = std::io::pipe().map_err(|e| format!("could not start ciadpi: {}", e))?;
        let err_w = out_w.try_clone().map_err(|e| format!("could not start ciadpi: {}", e))?;
        let mut cmd = Command::new(&self.binary);
        cmd.args(&args).stdin(Stdio::null()).stdout(out_w).stderr(err_w);
        // ciadpi reads these (shadowsocks plugin mode) and would change its listener.
        cmd.env_remove("SS_LOCAL_PORT").env_remove("SS_PLUGIN_OPTIONS");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            cmd.creation_flags(CREATE_SUSPENDED.0 | CREATE_NO_WINDOW.0);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: only async-signal-safe calls (prctl, getppid, _exit) run in the child
            // between fork and exec.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0, 0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // The app died before prctl took effect: don't outlive it.
                    if libc::getppid() != parent {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }
        let spawned = cmd.spawn();
        // Drops our copies of the pipe's write end, so the reader sees EOF when the child exits.
        drop(cmd);
        let mut child = spawned.map_err(|e| format!("could not start ciadpi ({}): {}", self.binary.display(), e))?;

        #[cfg(windows)]
        if let Err(e) = self.contain_and_resume(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("could not start ciadpi: {}", e));
        }

        let sink = recent.clone();
        let reader = std::thread::Builder::new().name("ciadpi-output".into()).spawn(move || read_output(out_r, sink));
        let reader = match reader {
            Ok(h) => h,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("could not start ciadpi: {}", e));
            }
        };
        crate::log!("ciadpi started on 127.0.0.1:{} (PID {}) with: {}", port, child.id(), args.join(" "));
        self.reader = Some(reader);
        self.child = Some(child);

        // It parses its flags before it binds, so once the port answers the flags were accepted.
        let deadline = Instant::now() + START_WAIT;
        loop {
            std::thread::sleep(POLL);
            let exited = match self.child.as_mut().map(|c| c.try_wait()) {
                Some(Ok(Some(status))) => Some(status),
                Some(Ok(None)) => None,
                Some(Err(e)) => {
                    crate::log!("could not poll ciadpi: {}", e);
                    None
                }
                None => return Err("ciadpi refused to start".into()),
            };
            if let Some(status) = exited {
                self.child = None;
                self.drain_reader();
                let msg = self.tail(5).join(" ").trim().to_string();
                crate::log!("ciadpi refused to start ({})", describe(status));
                return Err(if msg.is_empty() {
                    format!("ciadpi refused to start ({})", describe(status))
                } else {
                    format!("ciadpi refused to start: {}", msg)
                });
            }
            if port_listening(port) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                crate::log!("ciadpi is running but not answering on port {} yet", port);
                return Ok(());
            }
        }
    }

    /// Kills the child (TerminateProcess) and waits for it. Never reports that as unexpected.
    pub fn stop(&mut self) {
        // Taking the child is what keeps take_unexpected_exit() from reporting it.
        let Some(mut child) = self.child.take() else { return };
        self.reader = None; // detached; it ends at EOF
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        if let Err(e) = child.kill() {
            crate::log!("could not stop ciadpi (PID {}): {}", child.id(), e);
        }
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    crate::log!("ciadpi stopped");
                    return;
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
                Ok(None) => {
                    crate::log!("ciadpi (PID {}) did not exit within 3 s", child.id());
                    return;
                }
                Err(e) => {
                    crate::log!("could not wait for ciadpi: {}", e);
                    return;
                }
            }
        }
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.as_mut().map(|c| c.try_wait()), Some(Ok(None)))
    }
    pub fn port(&self) -> u16 { self.port }
    pub fn flags(&self) -> &str { &self.flags }

    /// Non-blocking. Some(message) once if the child exited without stop() being called since
    /// the last start, e.g. "ciadpi exited (code 1): <last lines>". Then None.
    pub fn take_unexpected_exit(&mut self) -> Option<String> {
        let status = match self.child.as_mut()?.try_wait() {
            Ok(Some(status)) => status,
            _ => return None,
        };
        self.child = None;
        self.drain_reader();
        let tail = self.tail(3).join(" | ");
        let msg = format!("ciadpi exited ({}){}", describe(status), if tail.is_empty() { String::new() } else { format!(": {}", tail) });
        crate::log!("{}", msg);
        Some(msg)
    }

    /// Kills ciadpi processes with this exact image path left by an earlier crash.
    pub fn kill_orphans(binary: &Path) {
        #[cfg(windows)]
        win::kill_orphans(binary);
        // /proc/<pid>/exe is the full real path: compare with that, not with the path as given.
        #[cfg(target_os = "linux")]
        for pid in orphans_in_proc(std::path::Path::new("/proc"), &std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf())) {
            // SAFETY: plain kill(2) on a PID read from /proc.
            if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } == 0 {
                crate::log!("killed leftover ciadpi (PID {})", pid);
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let pattern = binary.to_string_lossy();
            let (_, out) = crate::run_hidden("/usr/bin/pgrep", &["-f", &pattern]);
            let own = std::process::id();
            for pid in out.lines().filter_map(|l| l.trim().parse::<u32>().ok()).filter(|&p| p != own) {
                let (code, _) = crate::run_hidden("/bin/kill", &["-9", &pid.to_string()]);
                if code == 0 {
                    crate::log!("killed leftover ciadpi (PID {})", pid);
                }
            }
        }
    }

    /// Gives the reader a moment to reach EOF, so the child's last words are in `recent`.
    fn drain_reader(&mut self) {
        if let Some(h) = self.reader.take() {
            let deadline = Instant::now() + DRAIN_WAIT;
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn tail(&self, n: usize) -> Vec<String> {
        let r = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        r.iter().skip(r.len().saturating_sub(n)).cloned().collect()
    }

    /// Puts the (suspended) child in the job, then resumes it.
    #[cfg(windows)]
    fn contain_and_resume(&mut self, child: &Child) -> Result<(), String> {
        if self.job.is_none() {
            self.job = Some(win::create_job()?);
        }
        match &self.job {
            Some(job) => win::assign(job, child)?,
            None => return Err("no job object".into()),
        }
        win::resume(child.id())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
        // The job handle closes after this, which kills anything still in it.
    }
}

/// Other processes running `binary` (Linux; this app's own exe: is another Splitwire running?).
#[cfg(target_os = "linux")]
pub fn others_running(binary: &Path) -> bool {
    let full = std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    !orphans_in_proc(Path::new("/proc"), &full).is_empty()
}

/// PIDs under `proc` (a /proc) whose executable is `binary`, other than this process. A binary
/// replaced since (an update) reads as "<path> (deleted)", which counts too.
#[cfg_attr(not(any(target_os = "linux", all(unix, test))), allow(dead_code))]
fn orphans_in_proc(proc: &Path, binary: &Path) -> Vec<u32> {
    let own = std::process::id();
    let want = binary.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir(proc) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()))
        .filter(|&pid| pid != own)
        .filter(|&pid| {
            std::fs::read_link(proc.join(pid.to_string()).join("exe")).is_ok_and(|exe| {
                let exe = exe.to_string_lossy();
                exe == want || exe.strip_suffix(" (deleted)") == Some(want.as_str())
            })
        })
        .collect()
}

fn read_output(pipe: std::io::PipeReader, recent: Recent) {
    let mut r = BufReader::new(pipe);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                if line.trim().is_empty() {
                    continue;
                }
                crate::log!("ciadpi: {}", line);
                let mut q = recent.lock().unwrap_or_else(|e| e.into_inner());
                q.push_back(line);
                while q.len() > KEEP_LINES {
                    q.pop_front();
                }
            }
        }
    }
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(c) => format!("code {}", c),
        None => format!("{}", status),
    }
}

/// Flags that would move ciadpi off 127.0.0.1:<our port> or detach it.
pub const FORBIDDEN_FLAGS: &[&str] = &["-i", "--ip", "-p", "--port", "-D", "--daemon", "-w", "--pidfile"];

/// ciadpi's long options (vendor/byedpi/main.c, `options[]`). getopt_long accepts any
/// unambiguous prefix, so "--po 9000" is "--port 9000".
const LONG_OPTIONS: &[&str] = &[
    "daemon", "pidfile", "no-domain", "no-udp", "help", "version", "ip", "port", "transparent",
    "conn-ip", "buf-size", "max-conn", "debug", "tfo", "auto", "auto-mode", "cache-ttl",
    "tcp-timeout", "tls-timeout", "copy", "cache-file", "proto", "hosts", "pf", "round", "split",
    "disorder", "oob", "disoob", "fake", "fake-sni", "ttl", "fake-data", "fake-offset",
    "fake-tls-mod", "oob-data", "mod-http", "tlsrec", "tlsminor", "udp-fake", "def-ttl",
    "wait-send", "await-int", "drop-sack", "protect-path", "ipset", "connect-to", "rst",
    "comment", "cache-merge", "md5sig",
];
const FORBIDDEN_LONG: &[&str] = &["ip", "port", "daemon", "pidfile"];
/// Short options that would move or detach the listener.
const FORBIDDEN_SHORT: &[char] = &['i', 'p', 'D', 'w'];
/// Short options that take no value, so another option letter can follow them ("-Ui...").
const SHORT_NO_ARG: &[char] = &['D', 'N', 'X', 'U', 'h', 'v', 'E', 'F', 'S', 'Z', 'Y', '0'];

/// The first token that would set the listen address or port, or daemonise, the way
/// ciadpi's getopt_long would read it: "-p 1", "-p1", "-Up1" (short options grouped),
/// "--port=1", "--po 1" (unambiguous prefixes). Defence in depth: the app also repeats
/// "-i 127.0.0.1 -p <port>" after the user's flags, and the last one wins.
pub fn forbidden_flag(flags: &str) -> Option<String> {
    tokenize(flags).into_iter().find(|tok| is_forbidden(tok))
}

fn is_forbidden(tok: &str) -> bool {
    if let Some(long) = tok.strip_prefix("--") {
        let name = long.split('=').next().unwrap_or("");
        if name.is_empty() {
            return false;
        }
        if LONG_OPTIONS.contains(&name) {
            return FORBIDDEN_LONG.contains(&name);
        }
        let matches: Vec<&&str> = LONG_OPTIONS.iter().filter(|o| o.starts_with(name)).collect();
        return matches.len() == 1 && FORBIDDEN_LONG.contains(matches[0]);
    }
    if let Some(cluster) = tok.strip_prefix('-') {
        for c in cluster.chars() {
            if FORBIDDEN_SHORT.contains(&c) {
                return true;
            }
            if !SHORT_NO_ARG.contains(&c) {
                break; // this option takes a value: the rest of the token is that value
            }
        }
    }
    false
}

/// Splits on whitespace, honouring double quotes.
pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut has = false;
    for c in s.chars() {
        if c == '"' {
            in_quote = !in_quote;
            has = true;
        } else if c.is_whitespace() && !in_quote {
            if has {
                out.push(std::mem::take(&mut cur));
                has = false;
            }
        } else {
            cur.push(c);
            has = true;
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// One line, single spaces; empty means the default flags.
pub fn normalize_flags(text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { crate::settings::DEFAULT_FLAGS.to_string() } else { t }
}

/// True if nothing listens on 127.0.0.1:port.
///
/// A plain bind of 127.0.0.1:port: std sets no SO_REUSEADDR on Windows, so the bind fails
/// if anything holds that address. (A wildcard listener on the same port doesn't block it,
/// and doesn't stop ciadpi either: connections to 127.0.0.1 then reach the specific bind.)
pub fn port_is_free(port: u16) -> bool {
    port != 0 && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// First free port in start..start+200 not in `excluding` (start if none).
pub fn free_port(start: u16, excluding: &[u16]) -> u16 {
    let end = (start as u32 + 200).min(u16::MAX as u32 + 1);
    (start as u32..end)
        .map(|p| p as u16)
        .find(|p| !excluding.contains(p) && port_is_free(*p))
        .unwrap_or(start)
}

/// True if something accepts TCP connections on 127.0.0.1:port.
pub fn port_listening(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

#[cfg(windows)]
mod win {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::process::Child;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread, TerminateProcess, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        THREAD_SUSPEND_RESUME,
    };

    /// Takes ownership of a handle a Win32 call just returned (closed on drop).
    fn owned(h: HANDLE) -> OwnedHandle {
        // SAFETY: `h` is a valid handle nobody else owns.
        unsafe { OwnedHandle::from_raw_handle(h.0) }
    }

    fn raw(h: &impl AsRawHandle) -> HANDLE {
        HANDLE(h.as_raw_handle())
    }

    pub(super) fn create_job() -> Result<OwnedHandle, String> {
        // SAFETY: anonymous job, default security.
        let job = unsafe { CreateJobObjectW(None, None) }.map_err(|e| format!("CreateJobObject failed: {}", e))?;
        let job = owned(job);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is a JOBOBJECT_EXTENDED_LIMIT_INFORMATION of the size passed.
        unsafe {
            SetInformationJobObject(
                raw(&job),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(|e| format!("SetInformationJobObject failed: {}", e))?;
        Ok(job)
    }

    pub(super) fn assign(job: &OwnedHandle, child: &Child) -> Result<(), String> {
        // SAFETY: both handles are open and owned by the caller.
        unsafe { AssignProcessToJobObject(raw(job), raw(child)) }.map_err(|e| format!("AssignProcessToJobObject failed: {}", e))
    }

    /// Resumes the threads of a process created suspended (it has exactly one).
    pub(super) fn resume(pid: u32) -> Result<(), String> {
        // SAFETY: plain snapshot call; the handle is owned below.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }
            .map_err(|e| format!("CreateToolhelp32Snapshot failed: {}", e))?;
        let snap = owned(snap);
        let mut entry = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut resumed = 0;
        let mut last_error = String::from("no thread found");
        // SAFETY: `entry` has dwSize set; the snapshot handle is open.
        let mut ok = unsafe { Thread32First(raw(&snap), &mut entry) }.is_ok();
        while ok {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: opening a thread by id; the handle is owned below.
                match unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) } {
                    Ok(h) => {
                        let h = owned(h);
                        // SAFETY: open thread handle with THREAD_SUSPEND_RESUME.
                        if unsafe { ResumeThread(raw(&h)) } == u32::MAX {
                            last_error = format!("ResumeThread failed: {}", windows::core::Error::from_win32());
                        } else {
                            resumed += 1;
                        }
                    }
                    Err(e) => last_error = format!("OpenThread failed: {}", e),
                }
            }
            // SAFETY: as above.
            ok = unsafe { Thread32Next(raw(&snap), &mut entry) }.is_ok();
        }
        if resumed > 0 { Ok(()) } else { Err(format!("could not resume ciadpi ({})", last_error)) }
    }

    /// Text of a NUL-terminated fixed-size UTF-16 buffer.
    fn from_wide_buf(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    /// Lowercase, backslashes, no \\?\ prefix.
    fn normalize(p: &str) -> String {
        let s = p.replace('/', "\\");
        let s = if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
            format!("\\\\{}", rest)
        } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
            rest.to_string()
        } else {
            s
        };
        s.to_lowercase()
    }

    fn image_path(process: &OwnedHandle) -> Option<String> {
        let mut buf = vec![0u16; 32_768];
        let mut size = buf.len() as u32;
        // SAFETY: `buf` holds `size` UTF-16 units; the handle has QUERY_LIMITED_INFORMATION.
        unsafe { QueryFullProcessImageNameW(raw(process), PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size) }.ok()?;
        Some(String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())]))
    }

    pub(super) fn kill_orphans(binary: &Path) {
        // The path as given and its canonical form (they differ on subst/mapped drives).
        let full = std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
        let targets = [normalize(&full.to_string_lossy()), normalize(&binary.to_string_lossy())];
        let Some(name) = binary.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { return };
        let own = std::process::id();

        // SAFETY: plain snapshot call; the handle is owned below.
        let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
            Ok(h) => owned(h),
            Err(e) => {
                crate::log!("could not list processes to find a leftover ciadpi: {}", e);
                return;
            }
        };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        // SAFETY: `entry` has dwSize set; the snapshot handle is open.
        let mut ok = unsafe { Process32FirstW(raw(&snap), &mut entry) }.is_ok();
        while ok {
            let pid = entry.th32ProcessID;
            let exe = from_wide_buf(&entry.szExeFile).to_lowercase();
            if pid != 0 && pid != own && exe == name {
                // SAFETY: opening a process by id; the handle is owned below.
                match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) } {
                    Ok(h) => {
                        let h = owned(h);
                        if image_path(&h).is_some_and(|p| targets.contains(&normalize(&p))) {
                            // SAFETY: open process handle with PROCESS_TERMINATE.
                            match unsafe { TerminateProcess(raw(&h), 1) } {
                                Ok(()) => {
                                    // SAFETY: open process handle with SYNCHRONIZE.
                                    let _ = unsafe { WaitForSingleObject(raw(&h), 1000) };
                                    crate::log!("killed leftover ciadpi (PID {})", pid);
                                }
                                Err(e) => crate::log!("could not kill leftover ciadpi (PID {}): {}", pid, e),
                            }
                        }
                    }
                    Err(e) => crate::log!("could not open process {} ({}): {}", pid, exe, e),
                }
            }
            // SAFETY: as above.
            ok = unsafe { Process32NextW(raw(&snap), &mut entry) }.is_ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_like_macos() {
        assert_eq!(tokenize("  --split 1+s   --fake -1 "), vec!["--split", "1+s", "--fake", "-1"]);
        assert_eq!(tokenize(r#"--a "x y" "" b"#), vec!["--a", "x y", "", "b"]);
        assert!(tokenize("   ").is_empty());
    }

    #[test]
    fn forbids_address_flags() {
        assert_eq!(forbidden_flag(crate::settings::DEFAULT_FLAGS), None);
        assert_eq!(forbidden_flag("--split 1 -p 9000").as_deref(), Some("-p"));
        assert_eq!(forbidden_flag("--port=9000").as_deref(), Some("--port=9000"));
        assert_eq!(forbidden_flag("--ip=0.0.0.0").as_deref(), Some("--ip=0.0.0.0"));
        assert_eq!(forbidden_flag("-i0.0.0.0").as_deref(), Some("-i0.0.0.0"));
        assert_eq!(forbidden_flag("--daemon").as_deref(), Some("--daemon"));
        assert_eq!(forbidden_flag("--ipx 1"), None);
        assert_eq!(forbidden_flag("--disorder 1 -A torst"), None);
        // Grouped short options and long-option prefixes, as getopt_long reads them.
        assert_eq!(forbidden_flag("-Ui0.0.0.0").as_deref(), Some("-Ui0.0.0.0"));
        assert_eq!(forbidden_flag("-Np 9000").as_deref(), Some("-Np"));
        assert_eq!(forbidden_flag("--po 9000").as_deref(), Some("--po"));
        assert_eq!(forbidden_flag("--por=9000").as_deref(), Some("--por=9000"));
        assert_eq!(forbidden_flag("--da").as_deref(), Some("--da"));
        assert_eq!(forbidden_flag("--ipset x").as_deref(), None);
        assert_eq!(forbidden_flag("--p 1"), None); // ambiguous: ciadpi rejects it itself
        assert_eq!(forbidden_flag("-s1 -d1+s --fake -1 -t 8"), None);
        assert_eq!(forbidden_flag("-sp"), None); // "p" is -s's value here
    }

    #[test]
    fn ports() {
        // Let the OS pick: a "free" port can be taken by a parallel test before we bind it.
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let busy = l.local_addr().unwrap().port();
        assert!(!port_is_free(busy));
        assert!(port_listening(busy));
        assert_ne!(free_port(busy, &[]), busy);
        let next = busy.wrapping_add(1);
        let p = free_port(busy, &[next]);
        assert!(p != busy && p != next);
        drop(l);
        assert!(!port_is_free(0));
    }

    #[test]
    fn missing_binary_is_an_error() {
        let mut e = Engine::new(PathBuf::from("/nonexistent/ciadpi"));
        let err = e.start("", free_port(23_000, &[])).unwrap_err();
        assert!(err.contains("could not start ciadpi"), "{}", err);
        assert!(!e.is_running());
        assert_eq!(e.take_unexpected_exit(), None);
    }

    #[test]
    fn forbidden_flags_are_refused_before_spawning() {
        let mut e = Engine::new(PathBuf::from("/nonexistent/ciadpi"));
        let err = e.start("--port=1", 23_001).unwrap_err();
        assert!(err.contains("--port=1 is not allowed"), "{}", err);
    }

    #[cfg(unix)]
    #[test]
    fn orphans_from_a_fake_proc() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("splitwire-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (pid, exe) in [("101", "/opt/sw/ciadpi"), ("102", "/opt/sw/ciadpi (deleted)"), ("103", "/usr/bin/ciadpi"), ("self", "/opt/sw/ciadpi")] {
            std::fs::create_dir_all(root.join(pid)).unwrap();
            symlink(exe, root.join(pid).join("exe")).unwrap();
        }
        std::fs::create_dir_all(root.join("104")).unwrap(); // no exe link: a kernel thread
        let mut found = orphans_in_proc(&root, Path::new("/opt/sw/ciadpi"));
        found.sort();
        assert_eq!(found, vec![101, 102]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::os::unix::fs::PermissionsExt;

        /// An executable shell script standing in for ciadpi.
        fn script(tag: &str, body: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("splitwire-engine-{}-{}", std::process::id(), tag));
            std::fs::create_dir_all(&dir).unwrap();
            let p = dir.join("ciadpi");
            std::fs::write(&p, format!("#!/bin/sh\n{}\n", body)).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        }

        #[test]
        fn refused_start_reports_output() {
            let bin = script("refused", "echo \"error: bad flag $6\" >&2\nexit 1");
            let mut e = Engine::new(bin);
            let port = free_port(23_100, &[]);
            let err = e.start("--bogus", port).unwrap_err();
            assert_eq!(err, "ciadpi refused to start: error: bad flag --bogus");
            assert_eq!(e.take_unexpected_exit(), None);
        }

        #[test]
        fn refused_start_without_output_reports_code() {
            let mut e = Engine::new(PathBuf::from("/usr/bin/false"));
            let err = e.start("", free_port(23_200, &[])).unwrap_err();
            assert_eq!(err, "ciadpi refused to start (code 1)");
        }

        #[test]
        fn passes_fixed_args_and_port() {
            let out = std::env::temp_dir().join(format!("splitwire-engine-{}-args.txt", std::process::id()));
            let bin = script("args", &format!("echo \"$@\" > '{}'\nexec sleep 30", out.display()));
            let mut e = Engine::new(bin);
            let port = free_port(23_300, &[]);
            e.start("--split 1+s \"a b\"", port).unwrap();
            assert!(e.is_running());
            assert_eq!(e.port(), port);
            assert_eq!(e.flags(), "--split 1+s \"a b\"");
            let args = std::fs::read_to_string(&out).unwrap();
            assert_eq!(args.trim(), format!("-i 127.0.0.1 -U -p {port} --split 1+s a b -i 127.0.0.1 -p {port}"));
            e.stop();
            assert!(!e.is_running());
            assert_eq!(e.take_unexpected_exit(), None);
            let _ = std::fs::remove_file(out);
        }

        #[test]
        fn unexpected_exit_reported_once() {
            // A listener of our own on the port, so start() returns at once.
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = l.local_addr().unwrap().port();
            let bin = script("dies", "sleep 0.5\necho 'boom' >&2\nexit 3");
            let mut e = Engine::new(bin);
            e.start("", port).unwrap();
            assert_eq!(e.take_unexpected_exit(), None);
            let deadline = Instant::now() + Duration::from_secs(5);
            let msg = loop {
                if let Some(m) = e.take_unexpected_exit() {
                    break m;
                }
                assert!(Instant::now() < deadline, "no exit reported");
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(msg, "ciadpi exited (code 3): boom");
            assert_eq!(e.take_unexpected_exit(), None);
            assert!(!e.is_running());
        }

        #[test]
        fn start_succeeds_once_port_answers() {
            // Stands in for ciadpi with a listener of our own on the port.
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = l.local_addr().unwrap().port();
            let bin = script("listens", "exec sleep 30");
            let mut e = Engine::new(bin);
            let t = Instant::now();
            e.start("", port).unwrap();
            assert!(t.elapsed() < Duration::from_millis(1000));
            drop(e); // Drop stops the child
        }
    }
}
