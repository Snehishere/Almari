//! XDG directory discovery and local file helpers.

use crate::exec::{find_in_path, is_executable_file};
use std::env;
use std::path::{Path, PathBuf};

/// User home directory (`$HOME`, falling back to `/`).
pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `$XDG_DATA_HOME` or `~/.local/share`.
pub fn xdg_data_home() -> PathBuf {
    absolute_env_path("XDG_DATA_HOME").unwrap_or_else(|| home_dir().join(".local/share"))
}

/// `$XDG_CONFIG_HOME` or `~/.config`.
pub fn xdg_config_home() -> PathBuf {
    absolute_env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home_dir().join(".config"))
}

/// `$XDG_CACHE_HOME` or `~/.cache`.
pub fn xdg_cache_home() -> PathBuf {
    absolute_env_path("XDG_CACHE_HOME").unwrap_or_else(|| home_dir().join(".cache"))
}

/// `$XDG_STATE_HOME` or `~/.local/state`.
pub fn xdg_state_home() -> PathBuf {
    absolute_env_path("XDG_STATE_HOME").unwrap_or_else(|| home_dir().join(".local/state"))
}

/// Configuration directory: `$XDG_CONFIG_HOME/almari`.
pub fn config_dir() -> PathBuf {
    xdg_config_home().join("almari")
}

/// Config file: `$XDG_CONFIG_HOME/almari/config.toml`.
pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Persistent state directory: `$XDG_STATE_HOME/almari`.
pub fn state_dir() -> PathBuf {
    xdg_state_home().join("almari")
}

/// Persistent state file: `$XDG_STATE_HOME/almari/state.json`.
pub fn state_path() -> PathBuf {
    state_dir().join("state.json")
}

/// Snapshot directory: `$XDG_DATA_HOME/almari/snapshots`.
pub fn snapshot_dir() -> PathBuf {
    xdg_data_home().join("almari/snapshots")
}

/// `$XDG_DATA_DIRS`, defaulting to `/usr/local/share:/usr/share`.
pub fn xdg_data_dirs() -> Vec<PathBuf> {
    match env::var_os("XDG_DATA_DIRS") {
        Some(value) if !value.is_empty() => env::split_paths(&value)
            .filter(|p| p.is_absolute())
            .collect(),
        _ => vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")],
    }
}

fn absolute_env_path(key: &str) -> Option<PathBuf> {
    let value = env::var_os(key)?;
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

/// Directories that may contain `.desktop` files in XDG priority order
/// (highest priority first). User directories override system directories.
pub fn desktop_application_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![xdg_data_home().join("applications")];
    for data_dir in xdg_data_dirs() {
        push_unique(&mut dirs, data_dir.join("applications"));
    }
    // Some installations do not export these Flatpak/Snap paths through
    // XDG_DATA_DIRS; add them explicitly (after the standard dirs so we never
    // change existing precedence).
    push_unique(
        &mut dirs,
        xdg_data_home().join("flatpak/exports/share/applications"),
    );
    push_unique(
        &mut dirs,
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    );
    push_unique(
        &mut dirs,
        PathBuf::from("/var/lib/snapd/desktop/applications"),
    );
    dirs
}

/// Directories searched for icon themes and icon files.
pub fn icon_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    push_unique(&mut dirs, xdg_data_home().join("icons"));
    for data_dir in xdg_data_dirs() {
        push_unique(&mut dirs, data_dir.join("icons"));
    }
    push_unique(
        &mut dirs,
        xdg_data_home().join("flatpak/exports/share/icons"),
    );
    push_unique(
        &mut dirs,
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
    );
    push_unique(&mut dirs, PathBuf::from("/usr/share/pixmaps"));
    dirs
}

/// Cache directory for optional inventory snapshots.
pub fn cache_dir() -> PathBuf {
    xdg_cache_home().join("almari")
}

/// `~/.local/bin`, the default drop zone for pipx, Distrobox and local tools.
pub fn local_bin_dir() -> PathBuf {
    home_dir().join(".local/bin")
}

/// Pick the best available "move to trash" command for user-level files.
/// Falls back to `rm --` only when no trash implementation exists.
pub fn trash_argv(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    if find_in_path("trash-put").is_some() {
        let mut argv = vec!["trash-put".to_string()];
        argv.extend(paths.iter().cloned());
        return argv;
    }
    if find_in_path("gio").is_some() {
        let mut argv = vec!["gio".to_string(), "trash".to_string()];
        argv.extend(paths.iter().cloned());
        return argv;
    }
    let mut argv = vec!["rm".to_string(), "--".to_string()];
    argv.extend(paths.iter().cloned());
    argv
}

/// Whether `trash_argv` would permanently delete instead of trashing.
pub fn trash_falls_back_to_rm(argv: &[String]) -> bool {
    argv.first().map(|s| s == "rm").unwrap_or(false)
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// True if the path is executable (follows symlinks).
pub fn path_is_executable(path: &Path) -> bool {
    is_executable_file(path)
}

/// Return `path` if it exists and is a directory.
pub fn existing_dir(path: &Path) -> bool {
    path.is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_dirs_start_with_user_dir_and_are_unique() {
        let dirs = desktop_application_dirs();
        assert_eq!(dirs.first().unwrap(), &xdg_data_home().join("applications"));
        let mut unique = dirs.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), dirs.len());
    }

    #[test]
    fn trash_falls_back_when_no_tools_available() {
        // This assertion adapts to the host; what matters is that an argv is
        // always produced with a safe `--` separator for rm.
        let argv = trash_argv(&["/tmp/file with spaces".to_string()]);
        assert!(!argv.is_empty());
        assert!(argv.last().unwrap() == "/tmp/file with spaces");
        if argv[0] == "rm" {
            assert_eq!(argv[1], "--");
        }
    }
}
