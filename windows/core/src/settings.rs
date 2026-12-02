//! Settings and the saved proxy snapshot, as JSON files in %APPDATA%\Splitwire\ (Linux:
//! $XDG_CONFIG_HOME/Splitwire, ~/.config/Splitwire).
//! Writes are atomic (temp file + rename) and flushed: the snapshot must be on disk
//! before any proxy setting changes, so a crash can always be undone.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::proxy::ConnSettings;

pub const SOCKS_PORT: u16 = 1080;
pub const PAC_PORT: u16 = 19590;

/// Windows default. Groups 1-2 match macOS. Group 3 uses split+disorder (a bare disorder
/// misbehaves on Windows, where the stack retransmits from the loss point). Group 4 is
/// upstream ByeDPI's Windows fake recipe; last because fakes are the least stable path on
/// Windows and only run for IPs where the others failed.
#[cfg(not(target_os = "linux"))]
pub const DEFAULT_FLAGS: &str = "--tlsrec 1+s -A torst,ssl_err --tlsrec 1:30:1+s -A torst,ssl_err --tlsrec 1+s --split 1+s --disorder 3+s -A torst,ssl_err --disorder 1 --fake -1";

/// Linux default. Groups 1-3 match macOS (Linux retransmits a bare disorder the way it should).
/// Group 4 is upstream ByeDPI's Linux fake recipe: a decoy with a TCP MD5 signature option,
/// which servers drop but many filters read. Last, so it only runs for IPs where the others
/// failed.
#[cfg(target_os = "linux")]
pub const DEFAULT_FLAGS: &str = "--tlsrec 1+s -A torst,ssl_err --tlsrec 1:30:1+s -A torst,ssl_err --tlsrec 1+s -d 1+s -A torst,ssl_err --fake -1 --md5sig";

/// Arguments the app always passes before the user's flags. `-U`: no UDP, so no firewall prompt.
pub const FIXED_ARGS: &[&str] = &["-i", "127.0.0.1", "-U"];

pub fn default_sites() -> Vec<String> {
    ["store.steampowered.com", "steamcommunity.com", "epicgames.com", "gog.com", "discord.com", "www.reddit.com"]
        .iter().map(|s| s.to_string()).collect()
}

/// Same 45 domains as macOS (`../../Sources/Model.swift`, `Defaults.routed`).
pub fn default_routed() -> Vec<String> {
    [
        // Steam
        "steampowered.com", "steamcommunity.com", "steamstatic.com", "steamserver.net",
        "steamcontent.com", "steamusercontent.com", "valvesoftware.com", "steam-chat.com",
        // Epic
        "epicgames.com", "epicgames.dev", "epicgamescdn.com", "unrealengine.com", "fortnite.com",
        // GOG
        "gog.com", "gogalaxy.com", "gog-statics.com",
        // Other stores and launchers
        "ea.com", "origin.com", "ubisoft.com", "ubi.com", "battle.net", "blizzard.com",
        "riotgames.com", "leagueoflegends.com", "rockstargames.com", "itch.io", "itch.zone",
        "humblebundle.com", "xbox.com", "playstation.com",
        // Mods
        "nexusmods.com", "moddb.com",
        // Chat and communities
        "discord.com", "discord.gg", "discordapp.com", "discordapp.net", "discord.media",
        "reddit.com", "redd.it", "redditmedia.com", "redditstatic.com",
        "telegram.org", "t.me", "twitch.tv", "ttvnw.net",
    ]
    .iter().map(|s| s.to_string()).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub flags: String,
    pub sites: Vec<String>,
    pub routed: Vec<String>,
    pub only_routed: bool,
    /// Whether the bypass should be on (restored at next launch).
    pub want_on: bool,
    /// WARP needs its one-time setup on a phone's hotspot: its key only works with MASQUE and
    /// this network blocked getting a new one. Kept across restarts so the card stays until
    /// it's done.
    pub needs_hotspot: bool,
    /// Times the setup step failed while `needs_hotspot` was set (1 on the first).
    pub needs_hotspot_failures: u32,
    /// WARP's Device ID when `needs_hotspot` was set: a new registration clears the flag.
    pub hotspot_device: Option<String>,
    /// "Check for updates": once a day, ask GitHub for the newest release (see `update`).
    pub update_checks: bool,
    /// Unix seconds of the last check that reached GitHub, and of the last try.
    pub update_checked_at: u64,
    pub update_tried_at: u64,
    /// The newest release GitHub reported ("0.4.0"), kept between checks.
    pub latest_version: Option<String>,
    /// The release whose banner the user closed.
    pub dismissed_version: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            flags: DEFAULT_FLAGS.into(),
            sites: default_sites(),
            routed: default_routed(),
            only_routed: false,
            want_on: false,
            needs_hotspot: false,
            needs_hotspot_failures: 0,
            hotspot_device: None,
            update_checks: true,
            update_checked_at: 0,
            update_tried_at: 0,
            latest_version: None,
            dismissed_version: None,
        }
    }
}

impl Settings {
    /// %APPDATA%\Splitwire\settings.json, defaults for anything missing or unreadable.
    pub fn load() -> Settings { load_from(&data_dir().join(SETTINGS_FILE)) }
    pub fn save(&self) -> std::io::Result<()> { save_to(&data_dir().join(SETTINGS_FILE), self) }
}

const SETTINGS_FILE: &str = "settings.json";
const OWNED_FILE: &str = "owned.json";

/// $XDG_<var>, else ~/<fallback> (Linux). An unset or relative value is ignored, as the XDG
/// spec says.
#[cfg(target_os = "linux")]
pub fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(fallback)))
        .unwrap_or_else(std::env::temp_dir)
}

/// SPLITWIRE_TEST_HOME (Linux): settings and the log go under it instead of the user's own.
/// The self-test sets it. (Not XDG_CONFIG_HOME: the desktop's settings tools it runs read that
/// too, and must keep seeing the session's own.)
#[cfg(target_os = "linux")]
pub fn test_dir() -> Option<PathBuf> {
    std::env::var_os("SPLITWIRE_TEST_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
}

/// %APPDATA%\Splitwire (Linux: ~/.config/Splitwire), created. On macOS: a dir under the system
/// temp dir.
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join("AppData").join("Roaming"))
        })
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(target_os = "linux")]
    let base = test_dir().unwrap_or_else(|| xdg_dir("XDG_CONFIG_HOME", ".config"));
    #[cfg(not(any(windows, target_os = "linux")))]
    let base = std::env::temp_dir();
    let dir = base.join("Splitwire");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::log!("could not create {}: {}", dir.display(), e);
    }
    dir
}

/// Connections whose proxy settings we changed, with what they were before. Empty = none.
/// Stored in owned.json; `save_owned(&[])` deletes the file.
pub fn load_owned() -> Vec<ConnSettings> { load_from(&data_dir().join(OWNED_FILE)) }
pub fn save_owned(owned: &[ConnSettings]) -> std::io::Result<()> {
    save_owned_to(&data_dir().join(OWNED_FILE), owned)
}

fn save_owned_to(path: &Path, owned: &[ConnSettings]) -> std::io::Result<()> {
    if owned.is_empty() {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => return Ok(()),
        }
    }
    save_to(path, &owned)
}

/// The JSON in `path`, or `T::default()` if it is missing or unreadable (logged).
fn load_from<T: DeserializeOwned + Default>(path: &Path) -> T {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(e) => {
            crate::log!("could not read {}: {}; using defaults", path.display(), e);
            return T::default();
        }
    };
    match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            crate::log!("{} is corrupt ({}); using defaults", path.display(), e);
            T::default()
        }
    }
}

fn save_to<T: Serialize + ?Sized>(path: &Path, value: &T) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_atomic(path, &json)
}

/// Writes `<name>.tmp` next to `path`, flushes it to disk, then renames it over `path`.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d = std::env::temp_dir().join(format!("splitwire-test-{}-{}-{}", tag, std::process::id(), nanos));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn routed_defaults_match_macos() {
        let r = default_routed();
        assert_eq!(r.len(), 45);
        assert_eq!(r[0], "steampowered.com");
        assert_eq!(r[44], "ttvnw.net");
        let mut dedup = r.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), 45);
    }

    #[test]
    fn settings_round_trip_and_tolerance() {
        let d = temp_dir("settings");
        let p = d.join("settings.json");
        assert_eq!(load_from::<Settings>(&p), Settings::default());
        let s = Settings {
            flags: "--split 1".into(),
            want_on: true,
            only_routed: true,
            needs_hotspot: true,
            needs_hotspot_failures: 2,
            hotspot_device: Some("abc".into()),
            ..Settings::default()
        };
        save_to(&p, &s).unwrap();
        assert!(!d.join("settings.json.tmp").exists());
        assert_eq!(load_from::<Settings>(&p), s);
        // Missing fields take defaults.
        std::fs::write(&p, r#"{"want_on": true}"#).unwrap();
        let partial: Settings = load_from(&p);
        assert!(partial.want_on);
        assert_eq!(partial.flags, DEFAULT_FLAGS);
        assert!(!partial.needs_hotspot, "a settings file from before the flag existed");
        // Corrupt file: defaults.
        std::fs::write(&p, "{ not json").unwrap();
        assert_eq!(load_from::<Settings>(&p), Settings::default());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn owned_round_trip_and_delete() {
        let d = temp_dir("owned");
        let p = d.join("owned.json");
        assert!(load_from::<Vec<ConnSettings>>(&p).is_empty());
        let owned = vec![
            ConnSettings { connection: None, flags: 9, proxy_server: None, proxy_bypass: Some("<local>".into()), autoconfig_url: None },
            ConnSettings { connection: Some("Work VPN".into()), flags: 5, proxy_server: Some("p:8080".into()), proxy_bypass: None, autoconfig_url: Some("http://x/y.pac".into()) },
        ];
        save_owned_to(&p, &owned).unwrap();
        assert_eq!(load_from::<Vec<ConnSettings>>(&p), owned);
        save_owned_to(&p, &[]).unwrap();
        assert!(!p.exists());
        save_owned_to(&p, &[]).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
}
