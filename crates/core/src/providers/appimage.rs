//! AppImage provider: portable single-file applications.
//!
//! Scans the conventional drop zones (`~/Applications`, `~/.local/bin`,
//! `~/Downloads`, plus Gear Lever's library directory) for executable
//! `*.AppImage` files, validates the ELF header and the AppImage type-2 magic
//! (`AI\x02` at offset 8), and merges metadata from any desktop entry whose
//! `Exec=` points at the file (how Gear Lever and manual integrations register
//! AppImages).
//!
//! AppImages are user-owned files outside any package database, so removal
//! moves the file to the trash (`gio trash`, `trash-put`, or `rm --` as a last
//! resort) and also trashes a merged desktop entry when one exists.

use super::AppSource;
use crate::desktop::{self, DesktopEntry};
use crate::exec::is_executable_file;
use crate::model::{AppType, InstalledApp, SourceKind};
use crate::paths::{desktop_application_dirs, home_dir, local_bin_dir, trash_argv};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Number of leading bytes needed for validation: ELF magic (4), class/data,
/// then the 3-byte AppImage type tag at offset 8.
const HEADER_LEN: usize = 11;

pub struct AppImageProvider {
    dirs: Vec<PathBuf>,
    desktop_dirs: Vec<PathBuf>,
}

impl AppImageProvider {
    pub fn new() -> Self {
        Self {
            dirs: default_appimage_dirs(),
            desktop_dirs: desktop_application_dirs(),
        }
    }

    /// Scan explicit directories (used by tests; no desktop merging unless
    /// [`with_desktop_dirs`](Self::with_desktop_dirs) is also called).
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            desktop_dirs: Vec::new(),
        }
    }

    pub fn with_desktop_dirs(mut self, desktop_dirs: Vec<PathBuf>) -> Self {
        self.desktop_dirs = desktop_dirs;
        self
    }

    /// Uniform registry constructor: discovery reads the filesystem directly.
    pub fn with_runner(_runner: std::sync::Arc<dyn crate::exec::CommandRunner>) -> Self {
        Self::new()
    }
}

impl Default for AppImageProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Conventional locations for AppImage files and Gear Lever's library.
pub fn default_appimage_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    let mut dirs = vec![
        home.join("Applications"),
        local_bin_dir(),
        home.join("Downloads"),
        // Gear Lever may relocate integrated AppImages into its own library.
        home.join(".local/share/gearlever"),
        home.join(".var/app/it.mijorus.gearlever/data"),
    ];
    let mut unique = Vec::new();
    for dir in dirs.drain(..) {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}

impl AppSource for AppImageProvider {
    fn name(&self) -> &'static str {
        "AppImage"
    }

    fn is_available(&self) -> bool {
        self.dirs.iter().any(|dir| dir.is_dir())
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, super::ProviderError> {
        let desktop_entries = if self.desktop_dirs.is_empty() {
            Vec::new()
        } else {
            desktop::scan_desktop_entries_in(&self.desktop_dirs)
        };
        Ok(scan_appimages(&self.dirs, &desktop_entries))
    }
}

/// Validate the first bytes of an AppImage file: ELF magic plus the `AI\x02`
/// type-2 tag at offset 8.
pub fn is_appimage_header(header: &[u8]) -> bool {
    header.len() >= HEADER_LEN
        && &header[0..4] == b"\x7fELF"
        && header[8] == b'A'
        && header[9] == b'I'
        && header[10] == 0x02
}

/// Read the leading bytes of `path` and validate them as an AppImage type 2.
pub fn is_appimage_file(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; HEADER_LEN];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    is_appimage_header(&header)
}

/// Scan `dirs` (top level only) for AppImages and merge metadata from desktop
/// entries whose `Exec=` resolves to an AppImage path.
pub fn scan_appimages(dirs: &[PathBuf], desktop_entries: &[DesktopEntry]) -> Vec<InstalledApp> {
    // Map canonical AppImage path -> best matching desktop entry.
    let mut desktop_by_exec: Vec<(String, &DesktopEntry)> = Vec::new();
    for entry in desktop_entries {
        if let Some(exec_path) = entry.resolved_exec_path() {
            if is_appimage_path(Path::new(&exec_path)) {
                desktop_by_exec.push((exec_path, entry));
            }
        }
    }

    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        for path in paths {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if file_name.starts_with('.') || !has_appimage_extension(file_name) {
                continue;
            }
            if !is_executable_file(&path) || !is_appimage_file(&path) {
                continue;
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            let key = canonical.to_string_lossy().into_owned();
            if !seen.insert(key.clone()) {
                continue;
            }
            let matched = desktop_by_exec
                .iter()
                .find(|(exec, _)| exec == &key)
                .map(|(_, entry)| *entry)
                .or_else(|| {
                    desktop_by_exec
                        .iter()
                        .find(|(_, entry)| entry.exec.as_deref().map(|e| e.contains(file_name)).unwrap_or(false))
                        .map(|(_, entry)| *entry)
                });
            apps.push(build_appimage_app(&path, &canonical, matched));
        }
    }
    apps.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
    });
    apps
}

fn has_appimage_extension(file_name: &str) -> bool {
    Path::new(file_name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("appimage"))
        .unwrap_or(false)
}

fn is_appimage_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(has_appimage_extension)
        .unwrap_or(false)
}

fn build_appimage_app(
    path: &Path,
    canonical: &Path,
    desktop_entry: Option<&DesktopEntry>,
) -> InstalledApp {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("app.AppImage");
    let stem = file_name
        .strip_suffix(".AppImage")
        .or_else(|| {
            let lower = file_name.to_ascii_lowercase();
            lower
                .strip_suffix(".appimage")
                .map(|_| &file_name[..file_name.len() - ".appimage".len()])
        })
        .unwrap_or(file_name);
    let (pretty_name, version) = pretty_appimage_name(stem);
    let canonical_str = canonical.to_string_lossy().into_owned();

    let mut app = InstalledApp::new(SourceKind::AppImage, file_name, pretty_name)
        .with_app_type(AppType::Gui)
        .with_optional_version(version)
        .with_exec_path(canonical_str)
        .with_origin("AppImage (portable)");

    let mut trash_paths = vec![path.to_string_lossy().into_owned()];

    if let Some(entry) = desktop_entry {
        app.name = entry.name.clone();
        app.description = entry
            .comment
            .clone()
            .or_else(|| entry.generic_name.clone())
            .filter(|d| !d.trim().is_empty());
        app.icon_name = entry.icon.clone();
        app.desktop_file = Some(entry.path.clone());
        app.add_source(SourceKind::DesktopOnly);
        app.origin_detail = Some("AppImage · desktop integrated".to_string());
        trash_paths.push(entry.path.to_string_lossy().into_owned());
    }

    app.with_uninstall(trash_argv(&trash_paths))
}

/// Derive a human-readable name and optional version from an AppImage file
/// stem such as `Cursor-0.44.11-x86_64` or `Super_Productivity-9.2.4`.
pub fn pretty_appimage_name(stem: &str) -> (String, Option<String>) {
    // Remove architecture / platform tags (which may contain separators,
    // e.g. `x86_64` split on `_`) before tokenizing the remaining stem.
    let cleaned = strip_arch_tags(stem);
    let mut tokens: Vec<&str> = cleaned
        .split(|c: char| matches!(c, '-' | '_' | ' '))
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return (stem.trim().to_string(), None);
    }

    let version = if tokens.len() > 1 {
        tokens
            .last()
            .filter(|token| is_version_token(token))
            .map(|token| token.trim_start_matches(['v', 'V']).to_string())
    } else {
        None
    };
    if version.is_some() {
        tokens.pop();
    }
    let name = tokens.join(" ");
    let name = name.trim();
    if name.is_empty() {
        (stem.trim().to_string(), version)
    } else {
        (name.to_string(), version)
    }
}

/// Architecture / platform tags that carry no product-name information.
const ARCH_TAGS: &[&str] = &[
    "x86_64",
    "x86-64",
    "amd64",
    "aarch64",
    "arm64",
    "armhf",
    "armv7l",
    "i686",
    "i386",
    "universal",
    "linux",
    "x64",
];

/// Remove standalone architecture tokens bounded by separators or the ends of
/// the stem. `Cursor-0.44.11-x86_64` → `Cursor-0.44.11` (the `_` in `x86_64`
/// is part of the tag, not a word separator).
fn strip_arch_tags(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_sep = |b: u8| matches!(b, b'-' | b'_' | b' ');
    let mut out = String::with_capacity(stem.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let at_boundary = index == 0 || is_sep(bytes[index - 1]);
        let mut tag_len = 0usize;
        if at_boundary {
            for tag in ARCH_TAGS {
                let end = index + tag.len();
                if lower[index..].starts_with(tag)
                    && (end == bytes.len() || is_sep(bytes[end]))
                {
                    tag_len = tag.len();
                    break;
                }
            }
        }
        if tag_len > 0 {
            index += tag_len;
            continue;
        }
        // ASCII lowercasing preserves byte offsets, so `index` is also a valid
        // char boundary in the original UTF-8 stem.
        let Some(ch) = stem[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// True when a filename token looks like a version: optional `v` prefix,
/// starts with a digit, and consists only of version-ish characters (so names
/// like `7zip` or `2048` with letters are not misread).
fn is_version_token(token: &str) -> bool {
    let trimmed = token.trim_start_matches(['v', 'V']);
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '~' | '-'))
    {
        return false;
    }
    // Require more than a single digit, and either a dot or a multi-digit
    // build number so names like `7-Zip` or `2048` are not mistaken silently.
    trimmed.len() >= 2 && trimmed.chars().any(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-appimage-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fake_appimage_bytes(type_byte: u8) -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // 64-bit
        bytes[5] = 1; // little endian
        bytes[6] = 1;
        bytes[8] = b'A';
        bytes[9] = b'I';
        bytes[10] = type_byte;
        bytes
    }

    fn write_appimage(path: &Path, bytes: &[u8], executable: bool) {
        let mut file = File::create(path).unwrap();
        file.write_all(bytes).unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn validates_elf_and_ai_magic() {
        assert!(is_appimage_header(&fake_appimage_bytes(2)));
        assert!(!is_appimage_header(&fake_appimage_bytes(1)));
        assert!(!is_appimage_header(b"\x7fELF\x02\x01\x01\x00XX\x02"));
        assert!(!is_appimage_header(b"not an elf"));
        assert!(!is_appimage_header(&[0u8; 5]));
    }

    #[test]
    fn derives_pretty_names_and_versions() {
        assert_eq!(
            pretty_appimage_name("Cursor-0.44.11-x86_64"),
            ("Cursor".to_string(), Some("0.44.11".to_string()))
        );
        assert_eq!(
            pretty_appimage_name("Super_Productivity-9.2.4"),
            ("Super Productivity".to_string(), Some("9.2.4".to_string()))
        );
        assert_eq!(
            pretty_appimage_name("Obsidian-1.5.3"),
            ("Obsidian".to_string(), Some("1.5.3".to_string()))
        );
        assert_eq!(pretty_appimage_name("zen"), ("zen".to_string(), None));
        assert_eq!(
            pretty_appimage_name("7zip-standalone"),
            ("7zip standalone".to_string(), None)
        );
        assert_eq!(pretty_appimage_name("2048"), ("2048".to_string(), None));
        assert_eq!(
            pretty_appimage_name("MyTool-v2.0.1-amd64"),
            ("MyTool".to_string(), Some("2.0.1".to_string()))
        );
    }

    #[test]
    fn scan_validates_magic_executable_bit_and_merges_desktop_entry() {
        let dir = unique_temp_dir("scan");
        let good = dir.join("Cursor-0.44.11-x86_64.AppImage");
        write_appimage(&good, &fake_appimage_bytes(2), true);
        // Wrong magic (type 1) — rejected.
        write_appimage(&dir.join("old.AppImage"), &fake_appimage_bytes(1), true);
        // Not executable — rejected.
        write_appimage(&dir.join("plain.AppImage"), &fake_appimage_bytes(2), false);
        // Not an AppImage at all.
        write_appimage(&dir.join("tool.AppImage"), b"#!/bin/sh\necho hi\n", true);
        // Non-AppImage extension.
        write_appimage(&dir.join("ignored.bin"), &fake_appimage_bytes(2), true);

        let canonical = good.canonicalize().unwrap();
        let desktop_content = format!(
            "[Desktop Entry]\nType=Application\nName=Cursor\nComment=AI code editor\nExec={} %F\nIcon=cursor\n",
            canonical.display()
        );
        let desktop_path = dir.join("cursor.desktop");
        std::fs::write(&desktop_path, &desktop_content).unwrap();
        let entry = desktop::parse_desktop_file(&desktop_path, &desktop_content).unwrap();

        let apps = scan_appimages(&[dir.clone()], &[entry]);
        assert_eq!(apps.len(), 1, "only the valid AppImage should be listed");
        let app = &apps[0];
        assert_eq!(app.uid, "appimage:Cursor-0.44.11-x86_64.AppImage");
        assert_eq!(app.name, "Cursor");
        assert_eq!(app.description.as_deref(), Some("AI code editor"));
        assert_eq!(app.icon_name.as_deref(), Some("cursor"));
        assert!(app.has_source(SourceKind::DesktopOnly));
        assert_eq!(app.desktop_file.as_deref(), Some(desktop_path.as_path()));
        assert_eq!(app.exec_path.as_deref(), Some(canonical.to_string_lossy().as_ref()));
        assert_eq!(app.app_type, AppType::Gui);
        // Trash argv carries both the AppImage and the desktop file.
        assert!(app.uninstall_cmd.contains(&good.to_string_lossy().into_owned()));
        assert!(app
            .uninstall_cmd
            .contains(&desktop_path.to_string_lossy().into_owned()));

        // Without desktop entries the derived name/version are used.
        let plain = scan_appimages(&[dir.clone()], &[]);
        assert_eq!(plain[0].name, "Cursor");
        assert_eq!(plain[0].version.as_deref(), Some("0.44.11"));
        assert_eq!(plain[0].uninstall_cmd.len(), 3); // trash cmd + one path

        let _ = std::fs::remove_dir_all(&dir);
    }
}
