//! Plain-text log at %LOCALAPPDATA%\Splitwire\Splitwire.log ("yyyy-mm-dd hh:mm:ss  line"),
//! on Linux at $XDG_STATE_HOME/Splitwire/Splitwire.log (~/.local/state), deleted at start if
//! over 1 MB. Thread-safe; never panics. On macOS (demo/tests): a file in the system temp dir.
//!
//! Timestamps: local time on Windows (GetLocalTime) and Linux (localtime_r). Elsewhere UTC,
//! marked with a trailing "Z" ("yyyy-mm-dd hh:mm:ssZ"), computed from the Unix clock without
//! extra crates.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_SIZE: u64 = 1_000_000;

static LOG: Mutex<Option<File>> = Mutex::new(None);

/// Opens (creating, trimming) the log. Safe to call more than once.
pub fn init() {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        return;
    }
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(meta) = std::fs::metadata(&p) {
        if meta.len() > MAX_SIZE {
            let _ = std::fs::remove_file(&p);
        }
    }
    *guard = OpenOptions::new().create(true).append(true).open(&p).ok();
}

/// Appends one timestamped line. Before `init`, does nothing.
pub fn write(line: &str) {
    let text = format!("{}  {}\n", timestamp(), line);
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = guard.as_mut() {
        let _ = f.write_all(text.as_bytes());
    }
}

pub fn path() -> PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join("AppData").join("Local"))
            })
            .unwrap_or_else(std::env::temp_dir);
        base.join("Splitwire").join("Splitwire.log")
    }
    #[cfg(target_os = "linux")]
    {
        crate::settings::test_dir()
            .unwrap_or_else(|| crate::settings::xdg_dir("XDG_STATE_HOME", ".local/state"))
            .join("Splitwire")
            .join("Splitwire.log")
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        std::env::temp_dir().join("Splitwire.log")
    }
}

#[cfg(windows)]
fn timestamp() -> String {
    // SAFETY: GetLocalTime only fills a SYSTEMTIME it returns by value.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[cfg(target_os = "linux")]
fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let t = now as libc::time_t;
    // SAFETY: localtime_r only writes the tm it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return format_utc(now);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec
    )
}

#[cfg(not(any(windows, target_os = "linux")))]
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

/// "yyyy-mm-dd hh:mm:ssZ" for Unix seconds (UTC).
#[cfg_attr(windows, allow(dead_code))]
fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// Howard Hinnant's civil_from_days: days since 1970-01-01 -> (year, month, day).
#[cfg_attr(windows, allow(dead_code))]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `log!("ciadpi started on {}", port)`
#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::log::write(&format!($($t)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_format() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z");
        assert_eq!(format_utc(1_764_460_800 + 3_723), "2025-11-30 01:02:03Z");
    }

    #[test]
    fn write_before_and_after_init_never_panics() {
        write("before init");
        init();
        init();
        write("after init");
    }
}
