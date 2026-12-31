//! `~/.local/bin` provider: user-installed binaries and scripts that are not
//! owned by any other ecosystem.
//!
//! Files already claimed elsewhere are skipped so the inventory stays free of
//! duplicates:
//! * Distrobox-exported wrappers (`#!/bin/sh` + `distrobox-enter`) → Distrobox
//! * pipx shims (symlinks resolving into a pipx `venvs` directory) → pipx
//! * `*.AppImage` files (and symlinks to them) → AppImage

use super::{distrobox, AppSource, ProviderError};
use crate::exec::is_executable_file;
use crate::model::{AppType, InstalledApp, SourceKind};
use crate::paths::{local_bin_dir, trash_argv};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const PROBE_BYTES: usize = 512;

pub struct LocalBinProvider {
    dir: PathBuf,
}

impl LocalBinProvider {
    pub fn new() -> Self {
        Self {
            dir: local_bin_dir(),
        }
    }

    pub fn with_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Uniform registry constructor: discovery reads the filesystem directly.
    pub fn with_runner(_runner: std::sync::Arc<dyn crate::exec::CommandRunner>) -> Self {
        Self::new()
    }
}

impl Default for LocalBinProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for LocalBinProvider {
    fn name(&self) -> &'static str {
        "Local binaries"
    }

    fn is_available(&self) -> bool {
        self.dir.is_dir()
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        Ok(scan_local_bin(&self.dir))
    }
}

/// True when `canonical` resolves inside a pipx virtualenv directory, i.e. the
/// scanned path is a pipx-generated shim.
pub fn is_pipx_venv_target(canonical: &Path) -> bool {
    let text = canonical.to_string_lossy();
    text.contains("/pipx/venvs/") || text.contains("/.local/share/pipx/")
}

fn has_appimage_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("appimage"))
        .unwrap_or(false)
}

fn read_probe(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; PROBE_BYTES];
    let read = file.read(&mut buf).ok()?;
    buf.truncate(read);
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Scan `dir` (top level only) for unclaimed user executables.
pub fn scan_local_bin(dir: &Path) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return apps;
    };
    let mut paths: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        // Broken symlink detection: `path.exists()` follows symlinks and is
        // false for a dangling link, while `symlink_metadata` sees the link.
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() && !path.exists() {
                let target = std::fs::read_link(&path).ok();
                let description = match &target {
                    Some(target) => format!("Broken symlink pointing to {}", target.display()),
                    None => "Broken symlink".to_string(),
                };
                let app = InstalledApp::new(SourceKind::LocalBin, &file_name, &file_name)
                    .with_app_type(AppType::Cli)
                    .with_description(description)
                    .with_exec_path(path.to_string_lossy().into_owned())
                    .with_origin("~/.local/bin (broken symlink)")
                    .with_broken("Broken symlink")
                    .with_uninstall(trash_argv(&[path.to_string_lossy().into_owned()]));
                apps.push(app);
                continue;
            }
        }
        if has_appimage_extension(&path) {
            continue;
        }
        // `is_executable_file` follows symlinks, so dangling links and
        // directories are ignored here.
        if !is_executable_file(&path) {
            continue;
        }

        // Resolve symlinks for classification and deduplication. A link that
        // points at an AppImage or into pipx is owned by that provider.
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if has_appimage_extension(&canonical) {
            continue;
        }
        if path.is_symlink() && is_pipx_venv_target(&canonical) {
            continue;
        }
        // Even a copied (non-symlink) shim sits inside pipx's data dir when
        // canonicalized only if it is a link; wrapper scripts are caught by
        // the probe below when they belong to Distrobox.

        let Some(probe) = read_probe(&path) else {
            continue;
        };
        if distrobox::is_distrobox_wrapper(probe.as_bytes()) {
            continue;
        }

        let exec_path = canonical.to_string_lossy().into_owned();
        let app = InstalledApp::new(SourceKind::LocalBin, &file_name, &file_name)
            .with_app_type(AppType::Cli)
            .with_exec_path(exec_path)
            .with_origin("~/.local/bin")
            .with_uninstall(trash_argv(&[path.to_string_lossy().into_owned()]));
        apps.push(app);
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-localbin-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_exec(path: &Path, content: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn scans_only_unclaimed_executables() {
        let root = unique_temp_dir("scan");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_exec(&bin.join("mytool"), b"#!/bin/sh\necho mytool\n");
        // Not executable → ignored.
        std::fs::write(bin.join("notes.txt"), b"hello").unwrap();
        // Hidden dotfile → ignored.
        write_exec(&bin.join(".hidden"), b"#!/bin/sh\n");
        // AppImage by extension → handled by AppImage provider.
        write_exec(&bin.join("Foo-1.0.AppImage"), b"\x7fELF\x02\x01\x01\x00AI\x02rest");
        // Distrobox wrapper → handled by Distrobox provider.
        write_exec(
            &bin.join("rviz2"),
            include_str!("../../tests/fixtures/distrobox_wrapper.sh").as_bytes(),
        );
        // pipx shim: symlink into a pipx venv.
        let pipx_bin = root.join(".local/share/pipx/venvs/black/bin/black");
        write_exec(&pipx_bin, b"#!/usr/bin/python3\nprint('black')\n");
        std::os::unix::fs::symlink(&pipx_bin, bin.join("black")).unwrap();
        // Symlink to an AppImage elsewhere → handled by AppImage provider.
        let apps_dir = root.join("Applications");
        let real_appimage = apps_dir.join("Super.AppImage");
        write_exec(&real_appimage, b"\x7fELF\x02\x01\x01\x00AI\x02rest");
        std::os::unix::fs::symlink(&real_appimage, bin.join("super")).unwrap();

        let apps = scan_local_bin(&bin);
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["mytool"]);
        let app = &apps[0];
        assert_eq!(app.uid, "localbin:mytool");
        assert_eq!(app.app_type, AppType::Cli);
        assert_eq!(app.origin_detail.as_deref(), Some("~/.local/bin"));
        assert!(app.exec_path.as_ref().unwrap().ends_with("/bin/mytool"));
        // Uninstall trashes the entry itself (the path in ~/.local/bin).
        assert!(app.uninstall_cmd.contains(&bin.join("mytool").to_string_lossy().into_owned()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn flags_broken_symlinks_with_trash_cleanup() {
        let root = unique_temp_dir("broken");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_exec(&bin.join("goodtool"), b"#!/bin/sh\necho ok\n");
        let broken = bin.join("gonetool");
        std::os::unix::fs::symlink(root.join("missing-target"), &broken).unwrap();
        // A symlink to an existing directory is not broken (and not listed
        // as an executable).
        std::os::unix::fs::symlink(root.join("bin"), bin.join("dirlink")).unwrap();

        let mut apps = scan_local_bin(&bin);
        apps.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["gonetool", "goodtool"]);
        let gone = apps.iter().find(|a| a.id == "gonetool").unwrap();
        assert!(gone.is_broken);
        assert_eq!(gone.broken_reason.as_deref(), Some("Broken symlink"));
        assert_eq!(gone.uid, "localbin:gonetool");
        assert!(gone.description.as_deref().unwrap().contains("missing-target"));
        assert!(gone.can_uninstall());
        assert!(!gone.uninstall_cmd.iter().any(|arg| arg == "pkexec"));
        assert!(gone.uninstall_cmd.iter().any(|arg| arg == &broken.to_string_lossy().into_owned()));

        let good = apps.iter().find(|a| a.id == "goodtool").unwrap();
        assert!(!good.is_broken);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_pipx_venv_targets() {
        assert!(is_pipx_venv_target(Path::new(
            "/home/u/.local/share/pipx/venvs/black/bin/black"
        )));
        assert!(!is_pipx_venv_target(Path::new("/home/u/.local/bin/black")));
    }
}
