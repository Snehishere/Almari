//! XDG desktop-entry provider: every visible `.desktop` application on the
//! system. These records are the raw GUI inventory that the deduplication
//! engine merges into Flatpak, Snap, Distrobox, AppImage and native package
//! records (or leaves as "Desktop entry" apps when nothing else owns them).

use super::AppSource;
use crate::desktop::{self, DesktopEntry};
use crate::model::{AppType, InstalledApp, SourceKind};
use std::path::PathBuf;

pub struct DesktopProvider {
    dirs: Vec<PathBuf>,
}

impl DesktopProvider {
    pub fn new() -> Self {
        Self {
            dirs: crate::paths::desktop_application_dirs(),
        }
    }

    /// Test constructor using explicit directories (priority order).
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Self { dirs }
    }

    /// Uniform registry constructor: this provider only reads the filesystem
    /// and does not need a command runner.
    pub fn with_runner(_runner: std::sync::Arc<dyn crate::exec::CommandRunner>) -> Self {
        Self::new()
    }
}

impl Default for DesktopProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for DesktopProvider {
    fn name(&self) -> &'static str {
        "XDG Desktop"
    }

    fn is_available(&self) -> bool {
        self.dirs.iter().any(|dir| dir.is_dir())
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, super::ProviderError> {
        Ok(desktop::scan_desktop_entries_in(&self.dirs)
            .iter()
            .map(app_from_desktop_entry)
            .collect())
    }
}

/// Convert a parsed desktop entry into an inventory record.
///
/// Entries whose `Exec=` (or `TryExec=`) launches an existing `.AppImage`
/// file are attributed to the AppImage provider (Issue #8): they keep the
/// desktop file's display name, description, icon and categories, carry the
/// AppImage binary's file size, and merge with the filesystem-scanned record
/// via the canonical path. Entries pointing at a missing AppImage fall
/// through to the broken/orphaned DesktopOnly record below.
pub fn app_from_desktop_entry(entry: &DesktopEntry) -> InstalledApp {
    if let Some(target) = super::appimage::appimage_exec_target(entry) {
        return super::appimage::appimage_app_from_desktop_entry(entry, &target);
    }
    let mut app = InstalledApp::new(SourceKind::DesktopOnly, &entry.id, &entry.name)
        .with_app_type(AppType::Gui)
        .with_optional_description(
            entry.comment.clone().or_else(|| entry.generic_name.clone()),
        )
        .with_desktop_file(entry.path.clone())
        .with_optional_icon(entry.icon.clone())
        .with_origin("XDG desktop entry");
    if let Some(exec_path) = entry.resolved_exec_path() {
        app = app.with_exec_path(exec_path);
    }
    if let Some(reason) = desktop::orphaned_desktop_reason(entry) {
        app = app
            .with_broken(reason)
            .with_uninstall(crate::paths::trash_argv(&[entry
                .path
                .to_string_lossy()
                .into_owned()]));
    }
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-desktop-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn provider_merges_user_override_and_skips_hidden_entries() {
        let root = unique_temp_dir("provider");
        let user_dir = root.join("user");
        let system_dir = root.join("system");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&system_dir).unwrap();

        // System copy of demo-browser.desktop is overridden by the user copy below.
        std::fs::write(
            system_dir.join("demo-browser.desktop"),
            include_str!("../../tests/fixtures/desktop_demo.desktop"),
        )
        .unwrap();
        let mut user_zen = include_str!("../../tests/fixtures/desktop_demo.desktop").to_string();
        user_zen = user_zen.replace("Name=Demo Browser", "Name=Demo Browser (User)");
        // Point Exec at a real executable so exec_path resolves.
        let real_exec = root.join("fake-browser");
        std::fs::write(&real_exec, b"#!/bin/sh\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&real_exec, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let user_zen = user_zen
            .lines()
            .map(|line| {
                if line.starts_with("Exec=") {
                    format!("Exec={} %u", real_exec.display())
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(user_dir.join("demo-browser.desktop"), user_zen).unwrap();
        std::fs::write(
            system_dir.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=/bin/true\nNoDisplay=true\n",
        )
        .unwrap();
        std::fs::write(
            user_dir.join("demo-viewer.desktop"),
            include_str!("../../tests/fixtures/distrobox_export.desktop"),
        )
        .unwrap();

        let provider = DesktopProvider::with_dirs(vec![user_dir.clone(), system_dir.clone()]);
        let mut apps = provider.scan().unwrap();
        apps.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["demo-browser", "demo-viewer"]);

        let zen = apps.iter().find(|a| a.id == "demo-browser").unwrap();
        assert_eq!(zen.uid, "desktoponly:demo-browser");
        assert_eq!(zen.name, "Demo Browser (User)");
        assert_eq!(zen.primary_source(), SourceKind::DesktopOnly);
        assert_eq!(zen.app_type, AppType::Gui);
        assert!(zen.desktop_file.as_ref().unwrap().starts_with(&user_dir));
        assert_eq!(
            zen.exec_path.as_deref(),
            Some(real_exec.canonicalize().unwrap().to_string_lossy().as_ref())
        );
        assert!(zen.uninstall_cmd.is_empty());
        assert!(!zen.can_uninstall());
        assert!(zen.icon_name.is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphaned_desktop_entry_is_flagged_and_trashable_without_elevation() {
        let root = unique_temp_dir("orphan");
        let user_dir = root.join("applications");
        std::fs::create_dir_all(&user_dir).unwrap();
        let desktop_path = user_dir.join("gone-app.desktop");
        std::fs::write(
            &desktop_path,
            "[Desktop Entry]\nType=Application\nName=Gone App\nExec=/definitely/missing/Gone.AppImage %U\nIcon=gone\n",
        )
        .unwrap();
        let provider = DesktopProvider::with_dirs(vec![user_dir.clone()]);
        let apps = provider.scan().unwrap();
        assert_eq!(apps.len(), 1);
        let app = &apps[0];
        assert_eq!(app.uid, "desktoponly:gone-app");
        assert!(app.is_broken);
        assert_eq!(
            app.broken_reason.as_deref(),
            Some("Target executable not found: /definitely/missing/Gone.AppImage")
        );
        assert!(app.can_uninstall());
        assert_ne!(app.uninstall_cmd.first().map(String::as_str), Some("pkexec"));
        assert!(app.uninstall_cmd.iter().any(|arg| arg.ends_with("gone-app.desktop")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_entry_launching_existing_appimage_is_attributed_to_appimage() {
        let root = unique_temp_dir("appimage-exec");
        let user_dir = root.join("applications");
        std::fs::create_dir_all(&user_dir).unwrap();

        let appimage = root.join("GearLever AppImage").join("FolderPlay.AppImage");
        std::fs::create_dir_all(appimage.parent().unwrap()).unwrap();
        // Real AppImage header (ELF + AI\x02) — classification only requires
        // the .AppImage extension and existence, but keep the bytes realistic.
        let mut bytes = vec![0u8; 32];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[6] = 1;
        bytes[8] = b'A';
        bytes[9] = b'I';
        bytes[10] = 0x02;
        std::fs::write(&appimage, &bytes).unwrap();

        // env wrapper + quoted path with spaces: must resolve cleanly.
        let desktop_path = user_dir.join("folderplay.desktop");
        std::fs::write(
            &desktop_path,
            format!(
                "[Desktop Entry]\nType=Application\nName=FolderPlay\nComment=Music folder player\nIcon=folderplay\nCategories=AudioVideo;\nExec=env FOO=1 \"{}\" %F\n",
                appimage.display()
            ),
        )
        .unwrap();

        let provider = DesktopProvider::with_dirs(vec![user_dir.clone()]);
        let apps = provider.scan().unwrap();
        assert_eq!(apps.len(), 1);
        let app = &apps[0];
        assert_eq!(app.primary_source(), SourceKind::AppImage);
        assert_eq!(app.uid, "appimage:FolderPlay.AppImage");
        assert_eq!(app.name, "FolderPlay");
        assert_eq!(app.description.as_deref(), Some("Music folder player"));
        assert_eq!(app.icon_name.as_deref(), Some("folderplay"));
        assert!(app.has_source(SourceKind::DesktopOnly));
        assert_eq!(app.desktop_file.as_deref(), Some(desktop_path.as_path()));
        assert_eq!(
            app.exec_path.as_deref(),
            Some(appimage.canonicalize().unwrap().to_string_lossy().as_ref())
        );
        // File size is reported from the AppImage binary.
        assert_eq!(app.size.as_deref(), Some("32 B"));
        assert!(!app.is_broken);
        // Uninstall trashes both the AppImage and its desktop launcher.
        assert!(app
            .uninstall_cmd
            .contains(&appimage.canonicalize().unwrap().to_string_lossy().into_owned()));
        assert!(app
            .uninstall_cmd
            .contains(&desktop_path.to_string_lossy().into_owned()));
        assert_ne!(app.uninstall_cmd.first().map(String::as_str), Some("pkexec"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
