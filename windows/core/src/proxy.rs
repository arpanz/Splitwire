//! Per-user WinINet proxy settings, through InternetQueryOptionW / InternetSetOptionW with
//! INTERNET_OPTION_PER_CONNECTION_OPTION (never raw registry writes, which leave the
//! DefaultConnectionSettings blob out of sync). Then INTERNET_OPTION_SETTINGS_CHANGED and
//! INTERNET_OPTION_REFRESH so running apps pick it up.
//!
//! Connections: `None` is the LAN (default) connection; `Some(name)` is a RAS/VPN/dial-up
//! phonebook entry (WinINet uses that entry's settings while it is connected).
//!
//! Linux (`linux` below): `None` is the desktop's own proxy setting, GNOME's
//! (`gsettings org.gnome.system.proxy`, also used by Cinnamon, MATE, Budgie, XFCE and by
//! Firefox and Chrome there) or, in a KDE Plasma session, KDE's (`kioslaverc`). In a KDE
//! session GNOME's setting is changed too, as `Some("GNOME")`, for GTK apps and Firefox. The
//! desktop's modes map onto the same PROXY_TYPE_* flags, so the snapshot, restore and
//! read-back rules below are shared with Windows.
//!
//! Elsewhere (macOS demo and tests) everything is a stub: `connections()` is empty, set/restore
//! return Err.

use serde::{Deserialize, Serialize};

/// One connection's full proxy state: all four per-connection options.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConnSettings {
    /// None = LAN.
    pub connection: Option<String>,
    /// PROXY_TYPE_* bit flags (DIRECT=1, PROXY=2, AUTO_PROXY_URL=4, AUTO_DETECT=8).
    pub flags: u32,
    pub proxy_server: Option<String>,
    pub proxy_bypass: Option<String>,
    pub autoconfig_url: Option<String>,
}

/// The LAN connection plus every RAS phonebook entry.
pub fn connections() -> Vec<Option<String>> {
    #[cfg(windows)]
    {
        let mut out = vec![None];
        for name in win::ras_entries() {
            if !out.iter().any(|c| c.as_deref() == Some(name.as_str())) {
                out.push(Some(name));
            }
        }
        out
    }
    #[cfg(target_os = "linux")]
    {
        linux::connections()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

pub fn get(connection: Option<&str>) -> Result<ConnSettings, String> {
    #[cfg(windows)]
    {
        win::get(connection)
    }
    #[cfg(target_os = "linux")]
    {
        linux::get(connection)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = connection;
        Err(UNSUPPORTED.into())
    }
}

/// Points `connection` at the PAC `url`: flags = DIRECT | AUTO_PROXY_URL (auto-detect off, so
/// WPAD can't win), keeps proxy_server/bypass as they were. Reads back and returns Err if it
/// did not stick (policy-forced or machine-wide proxy settings).
pub fn set_pac(connection: Option<&str>, url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::set_pac(connection, url)
    }
    #[cfg(target_os = "linux")]
    {
        linux::set_pac(connection, url)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (connection, url);
        Err(UNSUPPORTED.into())
    }
}

/// Puts a connection back exactly as `prev` (a snapshot from `get`). A previous autoconfig
/// URL that is our own (left by a crash) counts as none, and AUTO_PROXY_URL is dropped with it.
pub fn restore(prev: &ConnSettings) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::restore(prev)
    }
    #[cfg(target_os = "linux")]
    {
        linux::restore(prev)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = prev;
        Err(UNSUPPORTED.into())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
const UNSUPPORTED: &str = "proxy settings can only be changed on Windows and Linux";

pub const PROXY_TYPE_DIRECT: u32 = 1;
pub const PROXY_TYPE_PROXY: u32 = 2;
pub const PROXY_TYPE_AUTO_PROXY_URL: u32 = 4;
pub const PROXY_TYPE_AUTO_DETECT: u32 = 8;
/// Linux only, KDE's "Use system proxy configuration" (environment variables). No WinINet bit.
pub const PROXY_TYPE_ENV: u32 = 0x100;
/// Linux only, a marker, not a setting: the snapshot was read from KDE's proxy setting. With
/// connection None (the desktop's own setting, which depends on the session), it makes
/// `restore` put the snapshot back where it came from, even in a session of another desktop.
pub const PROXY_FROM_KDE: u32 = 0x200;

/// The flags and autoconfig URL `restore` writes for `prev`: our own PAC URL counts as none,
/// AUTO_PROXY_URL goes with it, and DIRECT is always set.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn restored_flags_and_url(prev: &ConnSettings) -> (u32, Option<String>) {
    let url = if is_ours(prev.autoconfig_url.as_deref()) { None } else { prev.autoconfig_url.clone() };
    let url = url.filter(|u| !u.is_empty());
    let mut flags = prev.flags | PROXY_TYPE_DIRECT;
    if url.is_none() {
        flags &= !PROXY_TYPE_AUTO_PROXY_URL;
    }
    (flags, url)
}

/// The flags `set_pac` writes: auto-detect and the manual proxy off, PAC on.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn pac_flags() -> u32 {
    PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL
}

/// True if `now` (read back) shows the PAC `url` in effect.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn pac_applied(now: &ConnSettings, url: &str) -> bool {
    now.autoconfig_url.as_deref() == Some(url)
        && now.flags & PROXY_TYPE_AUTO_PROXY_URL != 0
        && now.flags & (PROXY_TYPE_AUTO_DETECT | PROXY_TYPE_PROXY) == 0
}

/// True for any URL this app ever set: http://127.0.0.1:<any port>/splitwire.pac...
pub fn is_ours(url: Option<&str>) -> bool {
    matches!(url, Some(u) if u.starts_with("http://127.0.0.1:") && u.contains("/splitwire.pac"))
}

/// Name of an active RAS/VPN connection, if any (for the "a VPN carries traffic" note).
pub fn active_vpn() -> Option<String> {
    #[cfg(windows)]
    {
        win::active_vpn()
    }
    #[cfg(target_os = "linux")]
    {
        linux::active_vpn()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Set when the app quits: from then on a settings tool gets little time (Linux), since a
/// logout allows about 5 s in all.
static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_quitting(quitting: bool) {
    QUITTING.store(quitting, std::sync::atomic::Ordering::SeqCst);
}

/// Linux: puts back only the setup-script address of `prev`, leaving the mode as it is now
/// (the desktop's settings app switched it while our address stayed). Elsewhere unsupported.
pub fn restore_url_only(prev: &ConnSettings) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        linux::restore_url_only(prev)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = prev;
        Err("not supported here".into())
    }
}

/// Whether snapshot `snap` is of `connection` as it is now. On Linux the desktop's own setting
/// (None) is KDE's or GNOME's depending on the session, so a snapshot taken in another
/// session's desktop is of another setting.
pub fn same_setting(snap: &ConnSettings, connection: &Option<String>) -> bool {
    if snap.connection != *connection {
        return false;
    }
    #[cfg(target_os = "linux")]
    if connection.is_none() {
        return linux::primary_is_kde() == (snap.flags & PROXY_FROM_KDE != 0);
    }
    true
}

/// Reads the setting `prev` was taken from, now (for "is it still ours?"). Unlike
/// `get(prev.connection)`, on Linux this is the same desktop's setting even when the session's
/// desktop has changed since.
pub fn current(prev: &ConnSettings) -> Result<ConnSettings, String> {
    #[cfg(target_os = "linux")]
    {
        linux::current(prev)
    }
    #[cfg(not(target_os = "linux"))]
    {
        get(prev.connection.as_deref())
    }
}

/// A connection's name for the log and messages.
pub fn label(connection: Option<&str>) -> String {
    match connection {
        #[cfg(target_os = "linux")]
        None => linux::primary_label(),
        #[cfg(not(target_os = "linux"))]
        None => "LAN".into(),
        Some(n) => n.to_string(),
    }
}

#[cfg(windows)]
mod win {
    use super::{pac_applied, pac_flags, restored_flags_and_url, ConnSettings};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::NetworkManagement::Rras::{
        RasEnumConnectionsW, RasEnumEntriesW, RasGetConnectStatusW, ERROR_BUFFER_TOO_SMALL, RASCONNSTATUSW, RASCONNW,
        RASCS_Connected, RASENTRYNAMEW,
    };
    use windows::Win32::Networking::WinInet::{
        InternetQueryOptionW, InternetSetOptionW, INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
        INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN, INTERNET_PER_CONN_AUTOCONFIG_URL, INTERNET_PER_CONN_FLAGS,
        INTERNET_PER_CONN_FLAGS_UI, INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_OPTIONW_0,
        INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_PROXY_BYPASS, INTERNET_PER_CONN_PROXY_SERVER,
    };

    /// NUL-terminated UTF-16.
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Text of a NUL-terminated (or full) fixed-size UTF-16 buffer.
    pub(super) fn from_wide_buf(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    fn query(connection: Option<&str>, flags_option: u32) -> Result<ConnSettings, String> {
        let mut conn_name = connection.map(wide);
        let mut options = [
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN(flags_option), ..Default::default() },
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_PROXY_SERVER, ..Default::default() },
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_PROXY_BYPASS, ..Default::default() },
            INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_AUTOCONFIG_URL, ..Default::default() },
        ];
        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            pszConnection: conn_name.as_mut().map_or(PWSTR::null(), |v| PWSTR(v.as_mut_ptr())),
            dwOptionCount: options.len() as u32,
            dwOptionError: 0,
            pOptions: options.as_mut_ptr(),
        };
        let mut size = std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32;
        // SAFETY: `list` points at `options` and `conn_name`, which outlive the call; `size`
        // is the size of `list`.
        let r = unsafe {
            InternetQueryOptionW(
                None,
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                Some(&mut list as *mut _ as *mut core::ffi::c_void),
                &mut size,
            )
        };
        // Take ownership of every returned string first, so they are freed even on error.
        // SAFETY: on success WinINet filled pszValue for the string options (or left them NULL).
        let strings: Vec<Option<String>> = if r.is_ok() {
            options[1..].iter().map(|o| unsafe { take_string(o.Value.pszValue) }).collect()
        } else {
            Vec::new()
        };
        r.map_err(|e| format!("could not read the proxy settings of {}: {}", label(connection), e))?;
        // SAFETY: the first option is a DWORD option.
        let flags = unsafe { options[0].Value.dwValue };
        let mut it = strings.into_iter();
        Ok(ConnSettings {
            connection: connection.map(str::to_string),
            flags,
            proxy_server: it.next().flatten(),
            proxy_bypass: it.next().flatten(),
            autoconfig_url: it.next().flatten(),
        })
    }

    /// Copies and frees a string WinINet allocated with GlobalAlloc. Empty counts as none.
    unsafe fn take_string(p: PWSTR) -> Option<String> {
        if p.is_null() {
            return None;
        }
        // SAFETY: WinINet returns a NUL-terminated string.
        let s = String::from_utf16_lossy(unsafe { p.as_wide() });
        // The 0.61 wrapper reports GlobalFree's success value (NULL) as an Err, so the result
        // is deliberately ignored; there is nothing to do if freeing failed anyway.
        // SAFETY: the pointer came from WinINet's GlobalAlloc and is freed exactly once.
        let _ = unsafe { GlobalFree(Some(HGLOBAL(p.0 as *mut core::ffi::c_void))) };
        if s.is_empty() { None } else { Some(s) }
    }

    pub(super) fn get(connection: Option<&str>) -> Result<ConnSettings, String> {
        // FLAGS_UI (Windows 7+) is what the user configured; plain FLAGS can lack AUTO_DETECT
        // after WinINet's own detection gave up, and restoring that would turn it off.
        // Flags 0 would mean FLAGS_UI isn't really supported (DIRECT is always set).
        match query(connection, INTERNET_PER_CONN_FLAGS_UI) {
            Ok(s) if s.flags != 0 => Ok(s),
            _ => query(connection, INTERNET_PER_CONN_FLAGS.0),
        }
    }

    /// Value of one option to set: a DWORD or a string (None = NULL).
    enum Val {
        Dword(u32),
        Str(Option<Vec<u16>>),
    }

    fn set(connection: Option<&str>, values: &mut [(INTERNET_PER_CONN, Val)]) -> Result<(), String> {
        let mut conn_name = connection.map(wide);
        let mut options: Vec<INTERNET_PER_CONN_OPTIONW> = values
            .iter_mut()
            .map(|(opt, v)| INTERNET_PER_CONN_OPTIONW {
                dwOption: *opt,
                Value: match v {
                    Val::Dword(d) => INTERNET_PER_CONN_OPTIONW_0 { dwValue: *d },
                    Val::Str(s) => INTERNET_PER_CONN_OPTIONW_0 {
                        pszValue: s.as_mut().map_or(PWSTR::null(), |w| PWSTR(w.as_mut_ptr())),
                    },
                },
            })
            .collect();
        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            pszConnection: conn_name.as_mut().map_or(PWSTR::null(), |v| PWSTR(v.as_mut_ptr())),
            dwOptionCount: options.len() as u32,
            dwOptionError: 0,
            pOptions: options.as_mut_ptr(),
        };
        // SAFETY: `list` points at `options`, whose strings live in `values`, and at
        // `conn_name`; all outlive the call.
        unsafe {
            InternetSetOptionW(
                None,
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                Some(&mut list as *mut _ as *const core::ffi::c_void),
                std::mem::size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            )
        }
        .map_err(|e| format!("could not change the proxy settings of {}: {}", label(connection), e))?;
        notify();
        Ok(())
    }

    /// Tells running apps (and WinINet itself) that the settings changed.
    fn notify() {
        // SAFETY: both options take no buffer.
        unsafe {
            if let Err(e) = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0) {
                crate::log!("INTERNET_OPTION_SETTINGS_CHANGED failed: {}", e);
            }
            if let Err(e) = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0) {
                crate::log!("INTERNET_OPTION_REFRESH failed: {}", e);
            }
        }
    }

    pub(super) fn set_pac(connection: Option<&str>, url: &str) -> Result<(), String> {
        set(
            connection,
            &mut [
                (INTERNET_PER_CONN_FLAGS, Val::Dword(pac_flags())),
                (INTERNET_PER_CONN_AUTOCONFIG_URL, Val::Str(Some(wide(url)))),
            ],
        )?;
        let now = query(connection, INTERNET_PER_CONN_FLAGS.0)?;
        if pac_applied(&now, url) {
            Ok(())
        } else {
            Err(format!(
                "Windows did not apply the proxy setting for {} (flags {}, URL {}); it may be set by policy",
                label(connection),
                now.flags,
                now.autoconfig_url.as_deref().unwrap_or("none")
            ))
        }
    }

    pub(super) fn restore(prev: &ConnSettings) -> Result<(), String> {
        let (flags, url) = restored_flags_and_url(prev);
        let conn = prev.connection.as_deref();
        let attempt = |empty_for_none: bool| {
            let s = |v: Option<&str>| match v {
                Some(t) => Val::Str(Some(wide(t))),
                None if empty_for_none => Val::Str(Some(wide(""))),
                None => Val::Str(None),
            };
            set(
                conn,
                &mut [
                    (INTERNET_PER_CONN_FLAGS, Val::Dword(flags)),
                    (INTERNET_PER_CONN_PROXY_SERVER, s(prev.proxy_server.as_deref())),
                    (INTERNET_PER_CONN_PROXY_BYPASS, s(prev.proxy_bypass.as_deref())),
                    (INTERNET_PER_CONN_AUTOCONFIG_URL, s(url.as_deref())),
                ],
            )
        };
        // The strings must read back as written (flags are not compared: a FLAGS read-back
        // can differ from a FLAGS_UI snapshot).
        let strings_match = || -> Result<(), String> {
            let now = query(conn, INTERNET_PER_CONN_FLAGS.0)?;
            if now.proxy_server == prev.proxy_server && now.proxy_bypass == prev.proxy_bypass && now.autoconfig_url == url {
                Ok(())
            } else {
                Err(format!("the proxy settings of {} did not go back as they were", label(conn)))
            }
        };
        // NULL clears a string option; should WinINet reject or ignore that, an empty string
        // does the same (get() reads it back as None).
        attempt(false).and_then(|_| strings_match()).or_else(|e| {
            crate::log!("{}; retrying with empty strings", e);
            attempt(true).and_then(|_| strings_match())
        })
    }

    fn label(connection: Option<&str>) -> String {
        match connection {
            None => "the LAN connection".into(),
            Some(n) => format!("\"{}\"", n),
        }
    }

    /// Names of the RAS phonebook entries (VPN, dial-up). Empty if RAS fails.
    pub(super) fn ras_entries() -> Vec<String> {
        let entry_size = std::mem::size_of::<RASENTRYNAMEW>();
        let mut buf: Vec<RASENTRYNAMEW> = vec![RASENTRYNAMEW::default()];
        for _ in 0..4 {
            buf[0].dwSize = entry_size as u32;
            let mut cb = (buf.len() * entry_size) as u32;
            let mut count = 0u32;
            // SAFETY: `buf` holds `cb` bytes of RASENTRYNAMEW with dwSize set on the first.
            let r = unsafe { RasEnumEntriesW(PCWSTR::null(), PCWSTR::null(), Some(buf.as_mut_ptr()), &mut cb, &mut count) };
            if r == ERROR_BUFFER_TOO_SMALL {
                let n = (cb as usize).div_ceil(entry_size).max(buf.len() + 1);
                buf = vec![RASENTRYNAMEW::default(); n];
                continue;
            }
            if r != 0 {
                crate::log!("RasEnumEntriesW failed ({})", r);
                return Vec::new();
            }
            let count = (count as usize).min(buf.len());
            return buf[..count].iter().map(|e| from_wide_buf(&e.szEntryName)).filter(|n| !n.is_empty()).collect();
        }
        Vec::new()
    }

    pub(super) fn active_vpn() -> Option<String> {
        let entry_size = std::mem::size_of::<RASCONNW>();
        let mut buf: Vec<RASCONNW> = vec![RASCONNW::default()];
        for _ in 0..4 {
            buf[0].dwSize = entry_size as u32;
            let mut cb = (buf.len() * entry_size) as u32;
            let mut count = 0u32;
            // SAFETY: `buf` holds `cb` bytes of RASCONNW with dwSize set on the first.
            let r = unsafe { RasEnumConnectionsW(Some(buf.as_mut_ptr()), &mut cb, &mut count) };
            if r == ERROR_BUFFER_TOO_SMALL {
                let n = (cb as usize).div_ceil(entry_size).max(buf.len() + 1);
                buf = vec![RASCONNW::default(); n];
                continue;
            }
            if r != 0 {
                crate::log!("RasEnumConnectionsW failed ({})", r);
                return None;
            }
            let count = (count as usize).min(buf.len());
            for c in &buf[..count] {
                let mut status = RASCONNSTATUSW {
                    dwSize: std::mem::size_of::<RASCONNSTATUSW>() as u32,
                    ..Default::default()
                };
                // SAFETY: `status` is a RASCONNSTATUSW with dwSize set; the handle came from RAS.
                let r = unsafe { RasGetConnectStatusW(c.hrasconn, &mut status) };
                // Only VPN entries: a PPPoE or dial-up link is how this machine reaches the
                // internet, not a tunnel that would carry traffic past the bypass.
                let is_vpn = from_wide_buf(&c.szDeviceType).eq_ignore_ascii_case("vpn");
                if r == 0 && status.rasconnstate == RASCS_Connected && is_vpn {
                    let name = from_wide_buf(&c.szEntryName);
                    if !name.is_empty() {
                        return Some(name);
                    }
                }
            }
            return None;
        }
        None
    }
}

// -- Linux -------------------------------------------------------------------------------------

/// The desktop settings' text forms, as plain functions so they're tested on every platform.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod desk {
    use super::{PROXY_TYPE_AUTO_DETECT, PROXY_TYPE_AUTO_PROXY_URL, PROXY_TYPE_DIRECT, PROXY_TYPE_ENV, PROXY_TYPE_PROXY};

    /// A GVariant string as `gsettings get` prints it ('text', or "text" when it holds a ').
    /// None if it isn't one.
    pub fn parse_gvariant_string(out: &str) -> Option<String> {
        let t = out.trim();
        let t = t.strip_prefix("@s ").unwrap_or(t);
        let quote = t.chars().next().filter(|c| *c == '\'' || *c == '"')?;
        let inner = t.strip_prefix(quote)?.strip_suffix(quote)?;
        let mut s = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    s.push(n);
                }
            } else {
                s.push(c);
            }
        }
        Some(s)
    }

    /// `text` as a GVariant string for `gsettings set`.
    pub fn gvariant_string(text: &str) -> String {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }

    /// GNOME's mode and autoconfig URL as flags. "auto" with no URL is WPAD (auto-detect).
    pub fn gnome_flags(mode: &str, url: Option<&str>) -> u32 {
        match mode {
            "manual" => PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY,
            "auto" if url.is_some_and(|u| !u.is_empty()) => PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL,
            "auto" => PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_DETECT,
            _ => PROXY_TYPE_DIRECT,
        }
    }

    /// The GNOME mode to write for `flags` (the inverse of `gnome_flags`).
    pub fn gnome_mode(flags: u32) -> &'static str {
        if flags & (PROXY_TYPE_AUTO_PROXY_URL | PROXY_TYPE_AUTO_DETECT) != 0 {
            "auto"
        } else if flags & PROXY_TYPE_PROXY != 0 {
            "manual"
        } else {
            "none"
        }
    }

    /// KDE's ProxyType (0 none, 1 manual, 2 PAC script, 3 WPAD, 4 environment variables) as flags.
    pub fn kde_flags(proxy_type: &str) -> u32 {
        PROXY_TYPE_DIRECT
            | match proxy_type.trim() {
                "1" => PROXY_TYPE_PROXY,
                "2" => PROXY_TYPE_AUTO_PROXY_URL,
                "3" => PROXY_TYPE_AUTO_DETECT,
                "4" => PROXY_TYPE_ENV,
                _ => 0,
            }
    }

    /// The KDE ProxyType to write for `flags` (the inverse of `kde_flags`).
    pub fn kde_type(flags: u32) -> &'static str {
        if flags & PROXY_TYPE_AUTO_PROXY_URL != 0 {
            "2"
        } else if flags & PROXY_TYPE_AUTO_DETECT != 0 {
            "3"
        } else if flags & PROXY_TYPE_PROXY != 0 {
            "1"
        } else if flags & PROXY_TYPE_ENV != 0 {
            "4"
        } else {
            "0"
        }
    }

    /// Splits one line of `nmcli -t` output on unescaped colons (nmcli writes `\:` and `\\`).
    pub fn nmcli_fields(line: &str) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        out.last_mut().unwrap().push(n);
                    }
                }
                ':' => out.push(String::new()),
                _ => out.last_mut().unwrap().push(c),
            }
        }
        out
    }

    /// The first active VPN in `nmcli -t -f NAME,TYPE,DEVICE connection show --active`: a VPN
    /// or WireGuard connection, never Cloudflare WARP's own interface.
    pub fn active_vpn_in(nmcli: &str) -> Option<String> {
        nmcli.lines().find_map(|line| {
            let f = nmcli_fields(line);
            let (name, kind, device) = (f.first()?, f.get(1)?, f.get(2).map(String::as_str).unwrap_or(""));
            let vpn = kind == "vpn" || kind == "wireguard";
            let warp = device.eq_ignore_ascii_case("CloudflareWARP") || name.eq_ignore_ascii_case("CloudflareWARP");
            (vpn && !warp && !name.is_empty()).then(|| name.clone())
        })
    }

    /// KDE Plasma session, from XDG_CURRENT_DESKTOP ("KDE", or a list like "ubuntu:KDE").
    pub fn is_kde(current_desktop: &str) -> bool {
        current_desktop.split(':').any(|d| d.eq_ignore_ascii_case("KDE"))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::desk;
    use super::{pac_applied, restored_flags_and_url, ConnSettings, PROXY_FROM_KDE};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    const SCHEMA: &str = "org.gnome.system.proxy";
    const GNOME: &str = "GNOME";
    const KDE: &str = "KDE";
    const KDE_GROUP: &str = "Proxy Settings";
    const KDE_SCRIPT: &str = "Proxy Config Script";

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Backend { Gnome, Kde }

    /// The first of `names` found in the usual bin directories.
    fn which(names: &[&str]) -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for d in ["/usr/bin", "/bin", "/usr/local/bin"] {
            dirs.push(PathBuf::from(d));
        }
        names.iter().flat_map(|n| dirs.iter().map(move |d| d.join(n))).find(|p| p.is_file())
    }

    /// Longest a settings tool may take: gsettings waits up to 25 s for a dconf service that
    /// doesn't answer. While quitting (a logout allows about 5 s in all) much less; otherwise
    /// time for a slow start at login.
    fn run_timeout() -> std::time::Duration {
        let quitting = super::QUITTING.load(std::sync::atomic::Ordering::SeqCst);
        std::time::Duration::from_secs(if quitting { 2 } else { 10 })
    }

    /// Runs a tool: Ok(stdout) on exit 0, else Err(stderr or why). Stdout alone: GLib prints
    /// warnings on stderr. Killed after RUN_TIMEOUT.
    fn run(program: &PathBuf, args: &[&str]) -> Result<String, String> {
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", program.display()))?;
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("proxy-tool".into()).spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let timeout = run_timeout();
        let out = match rx.recv_timeout(timeout) {
            Ok(r) => r.map_err(|e| format!("could not run {}: {e}", program.display()))?,
            Err(_) => {
                // SAFETY: kill(2) on our own child, not yet reaped (its waiting thread reaps it).
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
                return Err(format!("{} {} did not finish within {} s", program.display(), args.join(" "), timeout.as_secs()));
            }
        };
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!("{} {} failed: {}", program.display(), args.join(" "), if err.is_empty() { out.status.to_string() } else { err }))
        }
    }

    fn gsettings() -> Option<PathBuf> { which(&["gsettings"]) }

    /// Whether GNOME's proxy schema is installed (it is wherever GTK apps are, KDE included):
    /// Some(answer), or None if gsettings failed or was too slow to tell. Only an answer is
    /// kept (quitting has no time to spare); after None the next call asks again.
    fn gnome_probe() -> Option<bool> {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if let Some(a) = AVAILABLE.get() {
            return Some(*a);
        }
        let answer = match gsettings() {
            None => false,
            Some(g) => match run(&g, &["list-keys", SCHEMA]) {
                Ok(o) => o.lines().any(|l| l.trim() == "autoconfig-url"),
                Err(e) => {
                    crate::log!("could not check GNOME's proxy setting: {e}");
                    return None;
                }
            },
        };
        Some(*AVAILABLE.get_or_init(|| answer))
    }

    fn gnome_available() -> bool {
        gnome_probe() == Some(true)
    }

    fn kwrite() -> Option<PathBuf> { which(&["kwriteconfig6", "kwriteconfig5"]) }
    fn kread() -> Option<PathBuf> { which(&["kreadconfig6", "kreadconfig5"]) }

    fn kde_session() -> bool {
        desk::is_kde(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }

    /// The desktop's own setting: KDE's in a Plasma session that has its tools, else GNOME's.
    /// Worked out once: the session's desktop doesn't change while Splitwire runs.
    fn primary() -> Option<Backend> {
        static PRIMARY: std::sync::OnceLock<Option<Backend>> = std::sync::OnceLock::new();
        if let Some(p) = PRIMARY.get() {
            return *p;
        }
        let p = if kde_session() && kwrite().is_some() && kread().is_some() {
            Some(Backend::Kde)
        } else {
            match gnome_probe() {
                Some(true) => Some(Backend::Gnome),
                Some(false) => None,
                None => return None, // no answer: not kept, asked again next time
            }
        };
        *PRIMARY.get_or_init(|| p)
    }

    /// The setting a snapshot came from: its marker for the desktop's own setting (None), else
    /// its name.
    fn backend_of(prev: &ConnSettings) -> Result<Backend, String> {
        match prev.connection.as_deref() {
            None if prev.flags & PROXY_FROM_KDE != 0 => Ok(Backend::Kde),
            None => Ok(Backend::Gnome),
            Some(name) => backend(Some(name)),
        }
    }

    fn label_of(b: Backend) -> &'static str {
        match b {
            Backend::Kde => "KDE's proxy settings",
            Backend::Gnome => "the system proxy settings",
        }
    }

    fn backend(connection: Option<&str>) -> Result<Backend, String> {
        match connection {
            None => primary().ok_or_else(|| {
                "this desktop has no system proxy setting Splitwire can change (it uses GNOME's or KDE's)".to_string()
            }),
            Some(GNOME) => Ok(Backend::Gnome),
            Some(KDE) => Ok(Backend::Kde),
            Some(other) => Err(format!("unknown proxy setting {other}")),
        }
    }

    pub(super) fn primary_label() -> String {
        label_of(primary().unwrap_or(Backend::Gnome)).into()
    }

    pub(super) fn connections() -> Vec<Option<String>> {
        let mut out = vec![None];
        if primary() == Some(Backend::Kde) && gnome_available() {
            out.push(Some(GNOME.to_string()));
        }
        out
    }

    // GNOME

    fn gnome_get_key(g: &PathBuf, key: &str) -> Result<String, String> {
        let out = run(g, &["get", SCHEMA, key])?;
        desk::parse_gvariant_string(&out).ok_or_else(|| format!("unexpected value of {SCHEMA} {key}: {}", out.trim()))
    }

    fn gnome_get(connection: Option<&str>) -> Result<ConnSettings, String> {
        let g = gsettings().ok_or("gsettings is missing")?;
        let mode = gnome_get_key(&g, "mode")?;
        let url = Some(gnome_get_key(&g, "autoconfig-url")?).filter(|u| !u.is_empty());
        Ok(ConnSettings {
            connection: connection.map(str::to_string),
            flags: desk::gnome_flags(&mode, url.as_deref()),
            proxy_server: None,
            proxy_bypass: None,
            autoconfig_url: url,
        })
    }

    /// To "auto": the URL first, then the mode (never "auto" with the wrong URL). Otherwise the
    /// mode first: stopped halfway, the setting is then off our PAC already, with only our
    /// address left, which `restore_url_only` puts back.
    fn gnome_write(flags: u32, url: Option<&str>) -> Result<(), String> {
        let g = gsettings().ok_or("gsettings is missing")?;
        let mode = desk::gnome_mode(flags);
        let set_url = || run(&g, &["set", SCHEMA, "autoconfig-url", &desk::gvariant_string(url.unwrap_or(""))]);
        let set_mode = || run(&g, &["set", SCHEMA, "mode", &desk::gvariant_string(mode)]);
        if mode == "auto" {
            set_url()?;
            set_mode()?;
        } else {
            set_mode()?;
            set_url()?;
        }
        Ok(())
    }

    // KDE

    fn kde_read(key: &str) -> Result<String, String> {
        let k = kread().ok_or("kreadconfig is missing")?;
        Ok(run(&k, &["--file", "kioslaverc", "--group", KDE_GROUP, "--key", key])?.trim_end_matches('\n').to_string())
    }

    fn kde_write(key: &str, value: &str) -> Result<(), String> {
        let k = kwrite().ok_or("kwriteconfig is missing")?;
        run(&k, &["--file", "kioslaverc", "--group", KDE_GROUP, "--key", key, value]).map(|_| ())
    }

    /// Tells running KDE apps to read the proxy settings again.
    fn kde_notify() {
        if let Some(d) = which(&["dbus-send"]) {
            if let Err(e) = run(&d, &["--type=signal", "/KIO/Scheduler", "org.kde.KIO.Scheduler.reparseSlaveConfiguration", "string:"]) {
                crate::log!("could not tell KDE apps about the proxy change: {e}");
            }
        }
    }

    fn kde_get(connection: Option<&str>) -> Result<ConnSettings, String> {
        let ty = kde_read("ProxyType")?;
        let url = Some(kde_read(KDE_SCRIPT)?).filter(|u| !u.trim().is_empty());
        Ok(ConnSettings {
            connection: connection.map(str::to_string),
            flags: desk::kde_flags(&ty) | PROXY_FROM_KDE,
            proxy_server: None,
            proxy_bypass: None,
            autoconfig_url: url,
        })
    }

    /// In the same order as `gnome_write`.
    fn kde_set(flags: u32, url: Option<&str>) -> Result<(), String> {
        let ty = desk::kde_type(flags);
        if matches!(ty, "2" | "3") {
            kde_write(KDE_SCRIPT, url.unwrap_or(""))?;
            kde_write("ProxyType", ty)?;
        } else {
            kde_write("ProxyType", ty)?;
            kde_write(KDE_SCRIPT, url.unwrap_or(""))?;
        }
        kde_notify();
        Ok(())
    }

    // Both

    fn get_from(b: Backend, connection: Option<&str>) -> Result<ConnSettings, String> {
        match b {
            Backend::Gnome => gnome_get(connection),
            Backend::Kde => kde_get(connection),
        }
    }

    pub(super) fn get(connection: Option<&str>) -> Result<ConnSettings, String> {
        get_from(backend(connection)?, connection)
    }

    pub(super) fn current(prev: &ConnSettings) -> Result<ConnSettings, String> {
        get_from(backend_of(prev)?, prev.connection.as_deref())
    }

    pub(super) fn set_pac(connection: Option<&str>, url: &str) -> Result<(), String> {
        let b = backend(connection)?;
        let flags = super::pac_flags();
        match b {
            Backend::Gnome => gnome_write(flags, Some(url))?,
            Backend::Kde => kde_set(flags, Some(url))?,
        }
        let now = get(connection)?;
        if pac_applied(&now, url) {
            Ok(())
        } else {
            Err(format!(
                "the desktop did not keep the proxy setting for {} (mode {}, URL {}); it may be locked by an administrator",
                super::label(connection),
                now.flags,
                now.autoconfig_url.as_deref().unwrap_or("none")
            ))
        }
    }

    pub(super) fn restore(prev: &ConnSettings) -> Result<(), String> {
        let (flags, url) = restored_flags_and_url(prev);
        let conn = prev.connection.as_deref();
        let b = backend_of(prev)?;
        // A setting whose tools are gone since (a desktop removed, a session switched) can't be
        // put back, and no app of that desktop runs to read it: done, so it isn't retried forever.
        let gone = match b {
            Backend::Gnome => match gnome_probe() {
                Some(available) => !available,
                // Can't tell now: keep the snapshot and try again later.
                None => return Err("could not check GNOME's proxy setting".into()),
            },
            Backend::Kde => kwrite().is_none() || kread().is_none(),
        };
        if gone {
            crate::log!("{} can no longer be changed here; nothing to put back", label_of(b));
            return Ok(());
        }
        match b {
            Backend::Gnome => gnome_write(flags, url.as_deref())?,
            Backend::Kde => kde_set(flags, url.as_deref())?,
        }
        let now = get_from(b, conn)?;
        let want = match b {
            Backend::Gnome => desk::gnome_flags(desk::gnome_mode(flags), url.as_deref()),
            Backend::Kde => desk::kde_flags(desk::kde_type(flags)),
        };
        if now.autoconfig_url == url && now.flags & !PROXY_FROM_KDE == want {
            Ok(())
        } else {
            Err(format!("the proxy settings of {} did not go back as they were", label_of(b)))
        }
    }

    pub(super) fn restore_url_only(prev: &ConnSettings) -> Result<(), String> {
        let (_, url) = restored_flags_and_url(prev);
        let b = backend_of(prev)?;
        match b {
            Backend::Gnome => {
                let g = gsettings().ok_or("gsettings is missing")?;
                run(&g, &["set", SCHEMA, "autoconfig-url", &desk::gvariant_string(url.as_deref().unwrap_or(""))])?;
            }
            Backend::Kde => {
                kde_write(KDE_SCRIPT, url.as_deref().unwrap_or(""))?;
                kde_notify();
            }
        }
        let now = get_from(b, prev.connection.as_deref())?;
        if now.autoconfig_url == url {
            Ok(())
        } else {
            Err(format!("the setup script address of {} did not go back", label_of(b)))
        }
    }

    pub(super) fn primary_is_kde() -> bool {
        primary() == Some(Backend::Kde)
    }

    pub(super) fn active_vpn() -> Option<String> {
        let nmcli = which(&["nmcli"])?;
        let out = run(&nmcli, &["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"]).ok()?;
        desk::active_vpn_in(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(flags: u32, url: Option<&str>) -> ConnSettings {
        ConnSettings { connection: None, flags, proxy_server: None, proxy_bypass: None, autoconfig_url: url.map(str::to_string) }
    }

    #[test]
    fn ours() {
        assert!(is_ours(Some("http://127.0.0.1:19590/splitwire.pac?v=3")));
        assert!(is_ours(Some("http://127.0.0.1:1/splitwire.pac")));
        assert!(!is_ours(Some("http://127.0.0.1:8080/proxy.pac")));
        assert!(!is_ours(Some("http://corp/splitwire.pac")));
        assert!(!is_ours(None));
    }

    #[test]
    fn restore_drops_our_url() {
        let (f, u) = restored_flags_and_url(&snap(PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL, Some("http://127.0.0.1:19590/splitwire.pac?v=1")));
        assert_eq!((f, u), (PROXY_TYPE_DIRECT, None));
        let (f, u) = restored_flags_and_url(&snap(PROXY_TYPE_AUTO_PROXY_URL | PROXY_TYPE_AUTO_DETECT, Some("http://corp/wpad.dat")));
        assert_eq!(f, PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL | PROXY_TYPE_AUTO_DETECT);
        assert_eq!(u.as_deref(), Some("http://corp/wpad.dat"));
        let (f, u) = restored_flags_and_url(&snap(PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_DETECT, None));
        assert_eq!((f, u), (PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_DETECT, None));
    }

    #[test]
    fn pac_check() {
        let url = "http://127.0.0.1:19590/splitwire.pac?v=1";
        assert!(pac_applied(&snap(pac_flags(), Some(url)), url));
        assert!(!pac_applied(&snap(pac_flags() | PROXY_TYPE_AUTO_DETECT, Some(url)), url));
        assert!(!pac_applied(&snap(pac_flags() | PROXY_TYPE_PROXY, Some(url)), url));
        assert!(!pac_applied(&snap(PROXY_TYPE_DIRECT, Some(url)), url));
        assert!(!pac_applied(&snap(pac_flags(), Some("http://127.0.0.1:19590/splitwire.pac?v=0")), url));
    }


    #[test]
    fn gvariant_strings() {
        assert_eq!(desk::parse_gvariant_string("'auto'\n").as_deref(), Some("auto"));
        assert_eq!(desk::parse_gvariant_string("''").as_deref(), Some(""));
        assert_eq!(desk::parse_gvariant_string("\"it's\"").as_deref(), Some("it's"));
        assert_eq!(desk::parse_gvariant_string("'a\\'b\\\\c'").as_deref(), Some("a'b\\c"));
        assert_eq!(desk::parse_gvariant_string("@s 'x'").as_deref(), Some("x"));
        assert_eq!(desk::parse_gvariant_string("42"), None);
        let url = "http://127.0.0.1:19590/splitwire.pac?v=3";
        assert_eq!(desk::gvariant_string(url), format!("'{url}'"));
        assert_eq!(desk::parse_gvariant_string(&desk::gvariant_string("a'b\\c")).as_deref(), Some("a'b\\c"));
    }

    #[test]
    fn gnome_modes_round_trip() {
        for (mode, url) in [("none", None), ("manual", None), ("auto", Some("http://corp/wpad.dat")), ("auto", None)] {
            let f = desk::gnome_flags(mode, url);
            assert_eq!(desk::gnome_mode(f), mode, "{mode} {url:?}");
        }
        let url = "http://127.0.0.1:19590/splitwire.pac?v=1";
        assert!(pac_applied(&snap(desk::gnome_flags("auto", Some(url)), Some(url)), url));
        assert!(!pac_applied(&snap(desk::gnome_flags("none", Some(url)), Some(url)), url));
        // A crash left our URL in "auto": restored as no proxy.
        let (f, u) = restored_flags_and_url(&snap(desk::gnome_flags("auto", Some(url)), Some(url)));
        assert_eq!((desk::gnome_mode(f), u), ("none", None));
        // A corporate PAC in "none" mode keeps its URL and stays off.
        let (f, u) = restored_flags_and_url(&snap(desk::gnome_flags("none", Some("http://corp/p.pac")), Some("http://corp/p.pac")));
        assert_eq!((desk::gnome_mode(f), u.as_deref()), ("none", Some("http://corp/p.pac")));
    }

    #[test]
    fn kde_types_round_trip() {
        for t in ["0", "1", "2", "3", "4"] {
            assert_eq!(desk::kde_type(desk::kde_flags(t)), t);
        }
        assert_eq!(desk::kde_type(desk::kde_flags("")), "0", "missing key: no proxy");
        let url = "http://127.0.0.1:19590/splitwire.pac?v=1";
        assert!(pac_applied(&snap(desk::kde_flags("2"), Some(url)), url));
        assert_eq!(desk::kde_type(pac_flags()), "2");
        // The "read from KDE" marker survives restore's flags and never changes what is written.
        for t in ["0", "1", "2", "3", "4"] {
            let tagged = desk::kde_flags(t) | PROXY_FROM_KDE;
            assert_eq!(desk::kde_type(tagged), t);
            assert_eq!(desk::gnome_mode(tagged), desk::gnome_mode(desk::kde_flags(t)));
        }
        let (f, u) = restored_flags_and_url(&snap(desk::kde_flags("2") | PROXY_FROM_KDE, Some(url)));
        assert_eq!((f, u), (PROXY_TYPE_DIRECT | PROXY_FROM_KDE, None));
        assert!(pac_applied(&snap(desk::kde_flags("2") | PROXY_FROM_KDE, Some(url)), url));
    }

    #[test]
    fn nmcli_vpn() {
        let out = "Wired connection 1:802-3-ethernet:enp3s0\nCloudflareWARP:tun:CloudflareWARP\nwg0:wireguard:wg0\n";
        assert_eq!(desk::active_vpn_in(out).as_deref(), Some("wg0"));
        assert_eq!(desk::active_vpn_in("Office\\: Berlin:vpn:\nlo:loopback:lo\n").as_deref(), Some("Office: Berlin"));
        assert_eq!(desk::active_vpn_in("Wi-Fi:802-11-wireless:wlp2s0\nCloudflareWARP:wireguard:CloudflareWARP\n"), None);
        assert!(desk::is_kde("KDE") && desk::is_kde("ubuntu:KDE") && !desk::is_kde("ubuntu:GNOME") && !desk::is_kde(""));
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn stubs() {
        assert!(connections().is_empty());
        assert!(get(None).is_err());
        assert!(set_pac(None, "http://127.0.0.1:1/splitwire.pac").is_err());
        assert!(restore(&snap(1, None)).is_err());
        assert_eq!(active_vpn(), None);
    }
}
