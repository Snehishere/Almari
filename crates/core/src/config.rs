//! Persistent user configuration in `$XDG_CONFIG_HOME/almari/config.toml`.
//!
//! Missing fields fall back to safe defaults (background update checking is
//! enabled, while automatic installation of updates is strictly opt-in).

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// User settings shared by the CLI, TUI and GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlmariConfig {
    /// UIDs pinned by the user; skipped by "Update All".
    pub pinned_uids: Vec<String>,
    /// Extra AppImage directories to scan (Gear Lever / custom folders),
    /// in addition to the built-in defaults. Leading `~/` is expanded.
    pub appimage_dirs: Vec<PathBuf>,
    /// Periodically check for application updates in the background.
    pub auto_check_updates: bool,
    pub auto_check_interval_mins: u64,
    /// Silently update user-space sources (Flatpak user, Homebrew, pipx).
    pub auto_update_userspace: bool,
    /// Strictly opt-in system package auto-update.
    pub auto_update_system: bool,
    /// Check GitHub Releases for new Almari versions.
    pub auto_check_self_update: bool,
    /// Silently apply self-updates for `install.sh`/tarball installs.
    pub auto_self_update: bool,
    /// Periodically save inventory snapshots.
    pub auto_snapshot_enabled: bool,
    pub auto_snapshot_interval_days: u64,
}

impl Default for AlmariConfig {
    fn default() -> Self {
        Self {
            pinned_uids: Vec::new(),
            appimage_dirs: Vec::new(),
            auto_check_updates: true,
            auto_check_interval_mins: 360,
            auto_update_userspace: false,
            auto_update_system: false,
            auto_check_self_update: true,
            auto_self_update: false,
            auto_snapshot_enabled: true,
            auto_snapshot_interval_days: 7,
        }
    }
}

impl AlmariConfig {
    /// True when `uid` is pinned.
    pub fn is_pinned(&self, uid: &str) -> bool {
        self.pinned_uids.iter().any(|pinned| pinned == uid)
    }

    /// Add `uid` to the pinned list (idempotent). Returns true if it changed.
    pub fn pin(&mut self, uid: &str) -> bool {
        if self.is_pinned(uid) {
            return false;
        }
        self.pinned_uids.push(uid.to_string());
        true
    }

    /// Remove `uid` from the pinned list. Returns true if it was present.
    pub fn unpin(&mut self, uid: &str) -> bool {
        let before = self.pinned_uids.len();
        self.pinned_uids.retain(|pinned| pinned != uid);
        self.pinned_uids.len() != before
    }
}

/// Expand a leading `~` in a user-configured path to the home directory.
/// `~/Applications` → `$HOME/Applications`; any other path is returned as-is.
pub fn expand_home_path(path: &Path) -> PathBuf {
    if let Some(text) = path.to_str() {
        if text == "~" {
            return crate::paths::home_dir();
        }
        if let Some(rest) = text.strip_prefix("~/") {
            return crate::paths::home_dir().join(rest);
        }
    }
    path.to_path_buf()
}

/// Parse configuration TOML. Empty input yields defaults. Configured
/// AppImage directories have leading `~/` expanded to the home directory.
pub fn parse_config(text: &str) -> Result<AlmariConfig, String> {
    if text.trim().is_empty() {
        return Ok(AlmariConfig::default());
    }
    let mut config: AlmariConfig = toml::from_str(text).map_err(|err| err.to_string())?;
    let expanded: Vec<PathBuf> = config
        .appimage_dirs
        .iter()
        .map(|dir| expand_home_path(dir))
        .collect();
    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in expanded {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    config.appimage_dirs = unique;
    Ok(config)
}

/// Load configuration from an explicit path. A missing file yields defaults;
/// corrupt files are reported as an error.
pub fn load_config_from(path: &Path) -> Result<AlmariConfig, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_config(&text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(AlmariConfig::default()),
        Err(err) => Err(err.to_string()),
    }
}

/// Save configuration atomically to an explicit path.
pub fn save_config_to(path: &Path, config: &AlmariConfig) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(config).map_err(io::Error::other)?;
    write_atomic(path, text.as_bytes())
}

/// Load the user's configuration, falling back to defaults on any error.
pub fn load_config() -> AlmariConfig {
    load_config_from(&crate::paths::config_path()).unwrap_or_default()
}

/// Save to the user's default configuration path.
pub fn save_config(config: &AlmariConfig) -> io::Result<()> {
    save_config_to(&crate::paths::config_path(), config)
}

/// Tolerantly load the config at `path`, pin `uid`, and save it back.
pub fn pin_uid_at(path: &Path, uid: &str) -> io::Result<AlmariConfig> {
    let mut config = load_config_from(path).unwrap_or_default();
    if config.pin(uid) {
        save_config_to(path, &config)?;
    }
    Ok(config)
}

/// Tolerantly load the config at `path`, unpin `uid`, and save it back.
pub fn unpin_uid_at(path: &Path, uid: &str) -> io::Result<AlmariConfig> {
    let mut config = load_config_from(path).unwrap_or_default();
    if config.unpin(uid) {
        save_config_to(path, &config)?;
    }
    Ok(config)
}

pub fn pin_uid(uid: &str) -> io::Result<AlmariConfig> {
    pin_uid_at(&crate::paths::config_path(), uid)
}

pub fn unpin_uid(uid: &str) -> io::Result<AlmariConfig> {
    unpin_uid_at(&crate::paths::config_path(), uid)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-config-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn defaults_match_spec() {
        let config = AlmariConfig::default();
        assert!(config.pinned_uids.is_empty());
        assert!(config.auto_check_updates);
        assert_eq!(config.auto_check_interval_mins, 360);
        assert!(!config.auto_update_userspace);
        assert!(!config.auto_update_system);
        assert!(config.auto_check_self_update);
        assert!(!config.auto_self_update);
        assert!(config.auto_snapshot_enabled);
        assert_eq!(config.auto_snapshot_interval_days, 7);
    }

    #[test]
    fn missing_fields_in_file_use_defaults() {
        let parsed = parse_config("pinned_uids = [\"flatpak:org.example.App\"]\nauto_update_userspace = true\n").unwrap();
        assert_eq!(parsed.pinned_uids, vec!["flatpak:org.example.App"]);
        assert!(parsed.auto_update_userspace);
        assert!(parsed.auto_check_updates);
        assert_eq!(parsed.auto_check_interval_mins, 360);
        assert!(!parsed.auto_update_system);
        assert!(parsed.appimage_dirs.is_empty());
    }

    #[test]
    fn appimage_dirs_parse_expand_tilde_and_dedupe() {
        let parsed = parse_config(
            "appimage_dirs = [\"~/AppImages\", \"/opt/portable-apps\", \"~/AppImages\"]\n",
        )
        .unwrap();
        let home = crate::paths::home_dir();
        assert_eq!(
            parsed.appimage_dirs,
            vec![home.join("AppImages"), PathBuf::from("/opt/portable-apps")]
        );
        // Only leading `~/` is expanded; other paths are kept verbatim.
        let literal = parse_config("appimage_dirs = [\"~relative/thing\"]\n").unwrap();
        assert_eq!(literal.appimage_dirs, vec![PathBuf::from("~relative/thing")]);
        // Empty values default to no extra directories.
        assert!(AlmariConfig::default().appimage_dirs.is_empty());
    }

    #[test]
    fn pin_unpin_persists_to_disk() {
        let path = temp_path("pin");
        let config = pin_uid_at(&path, "dnf:bat").unwrap();
        assert!(config.is_pinned("dnf:bat"));
        // Pinning again is a no-op.
        let again = pin_uid_at(&path, "dnf:bat").unwrap();
        assert_eq!(again.pinned_uids, vec!["dnf:bat"]);
        assert_eq!(load_config_from(&path).unwrap().pinned_uids, vec!["dnf:bat"]);

        let pins = pin_uid_at(&path, "flatpak:org.mozilla.firefox").unwrap();
        assert_eq!(pins.pinned_uids.len(), 2);

        let unpinned = unpin_uid_at(&path, "dnf:bat").unwrap();
        assert!(!unpinned.is_pinned("dnf:bat"));
        assert!(unpinned.is_pinned("flatpak:org.mozilla.firefox"));
        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.pinned_uids, vec!["flatpak:org.mozilla.firefox"]);

        // A missing file loads defaults.
        let missing = path.parent().unwrap().join("missing.toml");
        assert_eq!(load_config_from(&missing).unwrap(), AlmariConfig::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_config_is_reported_and_tolerant_loader_defaults() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "not = [valid toml").unwrap();
        assert!(load_config_from(&path).is_err());
        // pin_uid_at tolerates a corrupt file by starting from defaults.
        let config = pin_uid_at(&path, "dnf:bat").unwrap();
        assert!(config.is_pinned("dnf:bat"));
        assert!(load_config_from(&path).is_ok());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_roundtrip_preserves_all_fields() {
        let path = temp_path("roundtrip");
        let mut config = AlmariConfig {
            auto_update_userspace: true,
            auto_update_system: true,
            auto_self_update: true,
            auto_snapshot_interval_days: 14,
            auto_check_interval_mins: 60,
            ..AlmariConfig::default()
        };
        config.pin("cargo:ripgrep");
        save_config_to(&path, &config).unwrap();
        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded, config);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
