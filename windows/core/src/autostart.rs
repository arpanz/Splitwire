//! Open at Login: HKCU\Software\Microsoft\Windows\CurrentVersion\Run, value "Splitwire" =
//! "\"<exe>\" --autostart". On Linux, an XDG autostart entry,
//! `~/.config/autostart/io.github.arpanz.splitwire.desktop`. Stubs elsewhere (disabled, set
//! returns Err).
//!
//! Task Manager's Startup tab can disable a Run entry without removing it (a value under
//! ...\Explorer\StartupApproved\Run). Such an entry counts as off, and turning the option on
//! removes that mark so the entry runs again.

/// True if the Run value exists and points at the current exe (and Task Manager hasn't
/// disabled it).
pub fn is_enabled() -> bool {
    #[cfg(windows)]
    {
        win::is_enabled()
    }
    #[cfg(target_os = "linux")]
    {
        linux::is_enabled()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

pub fn set(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::set(enabled)
    }
    #[cfg(target_os = "linux")]
    {
        linux::set(enabled)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = enabled;
        Err("Open at Login is only available on Windows and Linux".into())
    }
}

/// The exe path from a Run command line: the quoted part, or everything before " --".
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn exe_of_command(cmd: &str) -> &str {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        cmd.split(" --").next().unwrap_or("").trim()
    }
}

/// Windows paths compare case-insensitively, either slash.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

#[cfg(windows)]
mod win {
    use super::{exe_of_command, same_path};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
    };

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
    const NAME: PCWSTR = w!("Splitwire");

    /// An open HKCU subkey, closed on drop.
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the key was opened by RegOpenKeyExW/RegCreateKeyExW and is closed once.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(path: PCWSTR, access: REG_SAM_FLAGS) -> Result<Key, WIN32_ERROR> {
        let mut h = HKEY::default();
        // SAFETY: `path` is a static NUL-terminated string; `h` receives the key.
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path, Some(0), access, &mut h) };
        if r == ERROR_SUCCESS { Ok(Key(h)) } else { Err(r) }
    }

    /// Raw value data and type, None if the value (or key) doesn't exist.
    fn query(key: &Key) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let mut len = 0u32;
        let mut ty = REG_VALUE_TYPE::default();
        // SAFETY: size query: no data buffer, `len` receives the size.
        let r = unsafe { RegQueryValueExW(key.0, NAME, None, Some(&mut ty), None, Some(&mut len)) };
        if r != ERROR_SUCCESS {
            return None;
        }
        for _ in 0..3 {
            let mut data = vec![0u8; len as usize + 2];
            let mut got = data.len() as u32;
            // SAFETY: `data` holds `got` bytes.
            let r = unsafe { RegQueryValueExW(key.0, NAME, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut got)) };
            if r == ERROR_MORE_DATA {
                len = got;
                continue;
            }
            if r != ERROR_SUCCESS {
                return None;
            }
            data.truncate(got as usize);
            return Some((ty, data));
        }
        None
    }

    fn utf16_bytes_to_string(data: &[u8]) -> String {
        let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let n = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..n])
    }

    fn current_exe() -> Result<String, String> {
        std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| format!("could not find the app's own path: {}", e))
    }

    fn disabled_in_task_manager() -> bool {
        let Ok(key) = open(APPROVED, KEY_QUERY_VALUE) else { return false };
        match query(&key) {
            // First byte 2 (or 6) = enabled, 3 (or 7) = disabled by the user.
            Some((ty, data)) if ty == REG_BINARY => data.first().is_some_and(|b| b & 1 == 1),
            _ => false,
        }
    }

    pub(super) fn is_enabled() -> bool {
        let Ok(exe) = current_exe() else { return false };
        let Ok(key) = open(RUN, KEY_QUERY_VALUE) else { return false };
        let Some((ty, data)) = query(&key) else { return false };
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            return false;
        }
        let cmd = utf16_bytes_to_string(&data);
        same_path(exe_of_command(&cmd), &exe) && !disabled_in_task_manager()
    }

    pub(super) fn set(enabled: bool) -> Result<(), String> {
        if enabled {
            let exe = current_exe()?;
            let cmd = format!("\"{}\" --autostart", exe);
            let bytes: Vec<u8> = cmd.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect();
            let mut h = HKEY::default();
            // SAFETY: static NUL-terminated path; `h` receives the key (the Run key normally
            // exists; created if not).
            let r = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN,
                    Some(0),
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut h,
                    None,
                )
            };
            if r != ERROR_SUCCESS {
                return Err(format!("could not open the Run key: {}", r.to_hresult().message()));
            }
            let key = Key(h);
            // SAFETY: `bytes` is REG_SZ data (UTF-16LE with its NUL).
            let r = unsafe { RegSetValueExW(key.0, NAME, Some(0), REG_SZ, Some(&bytes)) };
            if r != ERROR_SUCCESS {
                return Err(format!("could not add the startup entry: {}", r.to_hresult().message()));
            }
            // Clear a "disabled in Task Manager" mark so the entry runs again.
            if let Ok(k) = open(APPROVED, KEY_SET_VALUE) {
                // SAFETY: open key, static value name.
                let r = unsafe { RegDeleteValueW(k.0, NAME) };
                if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
                    crate::log!("could not clear the Task Manager startup mark: {}", r.to_hresult().message());
                }
            }
            Ok(())
        } else {
            let key = match open(RUN, KEY_SET_VALUE) {
                Ok(k) => k,
                Err(e) if e == ERROR_FILE_NOT_FOUND => return Ok(()),
                Err(e) => return Err(format!("could not open the Run key: {}", e.to_hresult().message())),
            };
            // SAFETY: open key, static value name.
            let r = unsafe { RegDeleteValueW(key.0, NAME) };
            if r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("could not remove the startup entry: {}", r.to_hresult().message()))
            }
        }
    }
}

/// The autostart entry's text for `exe`. Exec quotes the path as the Desktop Entry spec says
/// (inside double quotes, `"`, `` ` ``, `$` and `\` are escaped with a backslash).
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn desktop_entry(exe: &str) -> String {
    let mut q = String::new();
    for c in exe.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            q.push('\\');
        }
        q.push(c);
    }
    // In a .desktop file a backslash in a string value is itself escaped once more.
    let exec = format!("\"{}\" --autostart", q).replace('\\', "\\\\");
    format!(
        "[Desktop Entry]\nType=Application\nName=Splitwire\nComment=Cloudflare WARP that connects on networks that block it\nExec={exec}\nIcon=io.github.arpanz.splitwire\nTerminal=false\nX-GNOME-Autostart-enabled=true\nX-GNOME-Autostart-Delay=3\n"
    )
}

/// Whether an autostart entry's text runs `exe`: its Exec names it, and it isn't switched off
/// (Hidden=true, or GNOME's X-GNOME-Autostart-enabled=false).
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn entry_runs(text: &str, exe: &str) -> bool {
    let mut exec_ok = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Exec=") {
            exec_ok = v == desktop_entry(exe).lines().find_map(|l| l.strip_prefix("Exec=")).unwrap_or("");
        } else if line.eq_ignore_ascii_case("Hidden=true") || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false") {
            return false;
        }
    }
    exec_ok
}

/// Linux: the login entry that runs `Splitwire --recover`, which puts back proxy settings a
/// session left changed. Needed while Splitwire has changed them (`needed`) and Open at Login is
/// off: a logout can end Splitwire before it puts them back, and with Open at Login on, the
/// next start does that anyway. Errors are only logged. Does nothing on other systems.
pub fn set_recovery(needed: bool) {
    #[cfg(target_os = "linux")]
    if let Err(e) = linux::set_recovery(needed && !linux::is_enabled()) {
        crate::log!("{e}");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = needed;
}

/// The text of the `--recover` login entry for `exe`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn recovery_entry(exe: &str) -> String {
    let exec = desktop_entry(exe).lines().find_map(|l| l.strip_prefix("Exec=")).unwrap_or("").replace(" --autostart", " --recover");
    format!(
        "[Desktop Entry]\nType=Application\nName=Splitwire (put back proxy settings)\nComment=Puts back the proxy settings Splitwire changed, if the last session ended before it could\nExec={exec}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::PathBuf;

    /// ~/.config/autostart (under SPLITWIRE_TEST_HOME in the self-test).
    fn autostart_dir() -> Option<PathBuf> {
        if let Some(t) = crate::settings::test_dir() {
            return Some(t.join("autostart"));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("autostart"))
    }

    fn entry_path() -> Option<PathBuf> {
        Some(autostart_dir()?.join("io.github.arpanz.splitwire.desktop"))
    }

    fn recovery_path() -> Option<PathBuf> {
        Some(autostart_dir()?.join("io.github.arpanz.splitwire-recover.desktop"))
    }

    pub(super) fn set_recovery(on: bool) -> Result<(), String> {
        let p = recovery_path().ok_or("no home folder")?;
        if on {
            let text = super::recovery_entry(&exe()?);
            if std::fs::read_to_string(&p).is_ok_and(|t| t == text) {
                return Ok(());
            }
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
            }
            std::fs::write(&p, text).map_err(|e| format!("could not write {}: {e}", p.display()))
        } else {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("could not remove {}: {e}", p.display())),
                _ => Ok(()),
            }
        }
    }

    fn exe() -> Result<String, String> {
        // An AppImage runs from a temporary mount: its own path is the one to start.
        if let Some(a) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
            return Ok(a.to_string_lossy().into_owned());
        }
        std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| format!("could not find the app's own path: {e}"))
    }

    pub(super) fn is_enabled() -> bool {
        let (Some(p), Ok(exe)) = (entry_path(), exe()) else { return false };
        std::fs::read_to_string(p).is_ok_and(|t| super::entry_runs(&t, &exe))
    }

    pub(super) fn set(enabled: bool) -> Result<(), String> {
        let p = entry_path().ok_or("no home folder")?;
        if enabled {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
            }
            std::fs::write(&p, super::desktop_entry(&exe()?)).map_err(|e| format!("could not write {}: {e}", p.display()))
        } else {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("could not remove {}: {e}", p.display())),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_run_command() {
        assert_eq!(exe_of_command("\"C:\\Program Files\\Splitwire\\Splitwire.exe\" --autostart"), "C:\\Program Files\\Splitwire\\Splitwire.exe");
        assert_eq!(exe_of_command("C:\\Apps\\Splitwire.exe --autostart"), "C:\\Apps\\Splitwire.exe");
        assert_eq!(exe_of_command("C:\\Apps\\Splitwire.exe"), "C:\\Apps\\Splitwire.exe");
        assert!(same_path("c:/apps/SPLITWIRE.exe", "C:\\Apps\\Splitwire.exe"));
        assert!(!same_path("C:\\Other\\Splitwire.exe", "C:\\Apps\\Splitwire.exe"));
    }

    #[test]
    fn xdg_entry() {
        let exe = "/home/a b/.local/share/splitwire/Splitwire";
        let text = desktop_entry(exe);
        assert!(text.contains("Exec=\"/home/a b/.local/share/splitwire/Splitwire\" --autostart\n"), "{text}");
        assert!(entry_runs(&text, exe));
        assert!(!entry_runs(&text, "/opt/other/Splitwire"));
        assert!(!entry_runs(&format!("{text}Hidden=true\n"), exe));
        assert!(!entry_runs(&text.replace("enabled=true", "enabled=false"), exe));
        let odd = desktop_entry("/tmp/$x\\y");
        assert!(odd.contains("Exec=\"/tmp/\\\\$x\\\\\\\\y\" --autostart"), "{odd}");
        assert!(entry_runs(&odd, "/tmp/$x\\y"));
        let rec = recovery_entry(exe);
        assert!(rec.contains("Exec=\"/home/a b/.local/share/splitwire/Splitwire\" --recover\n"), "{rec}");
        assert!(rec.contains("NoDisplay=true"));
        assert!(!entry_runs(&rec, exe), "the recovery entry is not Open at Login");
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn stubs() {
        assert!(!is_enabled());
        assert!(set(true).is_err());
    }
}
