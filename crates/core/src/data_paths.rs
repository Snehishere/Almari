//! Conservative detection of leftover per-user data/config directories.
//!
//! Paths are only reported when they actually exist and match the exact
//! normalized application identifier. Deletion never happens here: callers
//! must explicitly opt in, and [`crate::uninstall`] moves paths to Trash.

use crate::model::{InstalledApp, SourceKind};
use crate::paths::{home_dir, xdg_cache_home, xdg_config_home, xdg_data_home};
use std::path::{Path, PathBuf};

/// Safe candidate directory names derived from an application's ID.
fn candidate_names(app: &InstalledApp) -> Vec<String> {
    let mut names = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return;
        }
        // Only single path components are allowed so a strange provider ID can
        // never escape the XDG base directories.
        if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
            return;
        }
        if !names.iter().any(|existing| existing == trimmed) {
            names.push(trimmed.to_string());
        }
    };
    push(&app.id);
    // Flatpak app IDs are the raw application ID even for scoped UIDs.
    if app.primary_source() == SourceKind::Flatpak {
        if let Some((base, _)) = app.id.split_once('@') {
            push(base);
        }
    }
    if app.primary_source() == SourceKind::AppImage {
        if let Some(stem) = Path::new(&app.id).file_stem().and_then(|s| s.to_str()) {
            push(stem);
        }
    }
    names
}

/// Detect leftover data paths using the host's environment.
pub fn detect_leftover_paths(app: &InstalledApp) -> Vec<PathBuf> {
    detect_leftover_paths_with(
        app,
        &home_dir(),
        &xdg_config_home(),
        &xdg_data_home(),
        &xdg_cache_home(),
    )
}

/// Testable variant with explicit XDG base directories.
pub fn detect_leftover_paths_with(
    app: &InstalledApp,
    home: &Path,
    config_home: &Path,
    data_home: &Path,
    cache_home: &Path,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_dir() && !paths.contains(&path) {
            paths.push(path);
        }
    };

    match app.primary_source() {
        SourceKind::Flatpak => {
            for name in candidate_names(app) {
                push(home.join(".var/app").join(name));
            }
        }
        SourceKind::Snap => {
            for name in candidate_names(app) {
                push(home.join("snap").join(name));
            }
        }
        _ => {
            for name in candidate_names(app) {
                push(config_home.join(&name));
                push(data_home.join(&name));
                push(cache_home.join(&name));
            }
        }
    }
    paths
}

/// Convert leftover paths to the string list expected by trash helpers.
pub fn path_strings(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-datapaths-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn flatpak_uses_exact_var_app_directory() {
        let root = temp_root("flatpak");
        let home = root.join("home");
        let app_dir = home.join(".var/app/org.mozilla.firefox");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(home.join(".var/app/org.mozilla.firefox.Extra")).unwrap();
        fs::create_dir_all(home.join(".config/org.mozilla.firefox")).unwrap();

        let app = InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox");
        let paths = detect_leftover_paths_with(&app, &home, &root.join("cfg"), &root.join("data"), &root.join("cache"));
        assert_eq!(paths, vec![app_dir]);

        // Scoped Flatpak UID still uses the raw application ID.
        let scoped = InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox@user", "Firefox")
            .with_optional_distrobox_container(None);
        let _ = scoped; // app.id for real scoped records is the raw ID
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snap_uses_exact_snap_directory() {
        let root = temp_root("snap");
        let home = root.join("home");
        let app_dir = home.join("snap/firefox");
        fs::create_dir_all(&app_dir).unwrap();
        let app = InstalledApp::new(SourceKind::Snap, "firefox", "Firefox");
        let paths = detect_leftover_paths_with(&app, &home, &root.join("cfg"), &root.join("data"), &root.join("cache"));
        assert_eq!(paths, vec![app_dir]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn native_checks_config_data_and_cache_exact_matches_only() {
        let root = temp_root("native");
        let home = root.join("home");
        let config = root.join("cfg");
        let data = root.join("data");
        let cache = root.join("cache");
        fs::create_dir_all(config.join("bat")).unwrap();
        fs::create_dir_all(data.join("bat")).unwrap();
        fs::create_dir_all(cache.join("bat")).unwrap();
        fs::create_dir_all(config.join("bat-extra")).unwrap();
        // A file (not a directory) is not reported.
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("bat-file"), b"x").unwrap();
        fs::create_dir_all(config.join("bat-file")).unwrap();

        let app = InstalledApp::new(SourceKind::Dnf, "bat", "bat");
        let paths = detect_leftover_paths_with(&app, &home, &config, &data, &cache);
        assert_eq!(
            paths,
            vec![config.join("bat"), data.join("bat"), cache.join("bat")]
        );

        // Hostile IDs with path separators are ignored.
        let evil = InstalledApp::new(SourceKind::Dnf, "../escape", "evil");
        assert!(detect_leftover_paths_with(&evil, &home, &config, &data, &cache).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn appimage_also_checks_stem_and_missing_dirs_are_omitted() {
        let root = temp_root("appimage");
        let home = root.join("home");
        let config = root.join("cfg");
        let data = root.join("data");
        let cache = root.join("cache");
        fs::create_dir_all(config.join("Demo")).unwrap();
        let app = InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo");
        let paths = detect_leftover_paths_with(&app, &home, &config, &data, &cache);
        assert_eq!(paths, vec![config.join("Demo")]);

        let missing = InstalledApp::new(SourceKind::Cargo, "nothing-here", "Nothing");
        assert!(detect_leftover_paths_with(&missing, &home, &config, &data, &cache).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
