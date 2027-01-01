//! Inventory export and reinstall-script generation.
//!
//! Formats: JSON, CSV, grouped Markdown, and an executable POSIX `sh`
//! reinstall script grouped by provider. Commands in the script are built from
//! argv vectors and shell-quoted for display only.

use crate::model::{shell_join, AppType, InstalledApp, SourceKind};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

/// Supported export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Csv,
    Markdown,
    Script,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 4] = [
        ExportFormat::Json,
        ExportFormat::Csv,
        ExportFormat::Markdown,
        ExportFormat::Script,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ExportFormat::Json => "json",
            ExportFormat::Csv => "csv",
            ExportFormat::Markdown => "markdown",
            ExportFormat::Script => "script",
        }
    }
}

impl fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExportFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalized = value.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "json" => Ok(ExportFormat::Json),
            "csv" => Ok(ExportFormat::Csv),
            "markdown" | "md" => Ok(ExportFormat::Markdown),
            "script" | "sh" | "shell" | "reinstall" => Ok(ExportFormat::Script),
            other => Err(format!(
                "unknown export format '{other}' (expected json, csv, markdown or script)"
            )),
        }
    }
}

/// Render the inventory in `format`.
pub fn export_inventory(apps: &[InstalledApp], format: ExportFormat) -> String {
    match format {
        ExportFormat::Json => export_json(apps),
        ExportFormat::Csv => export_csv(apps),
        ExportFormat::Markdown => export_markdown(apps),
        ExportFormat::Script => export_script(apps),
    }
}

/// Full structured JSON export.
pub fn export_json(apps: &[InstalledApp]) -> String {
    serde_json::to_string_pretty(apps).unwrap_or_else(|_| "[]".to_string())
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn csv_row(fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| csv_escape(field))
        .collect::<Vec<_>>()
        .join(",")
}

/// CSV export with header `uid,name,version,sources,type,size_bytes,install_date`.
pub fn export_csv(apps: &[InstalledApp]) -> String {
    let mut out = String::from("uid,name,version,sources,type,size_bytes,install_date\n");
    for app in apps {
        let sources = app
            .sources
            .iter()
            .map(|source| source.as_str())
            .collect::<Vec<_>>()
            .join(";");
        let fields = vec![
            app.uid.clone(),
            app.name.clone(),
            app.version.clone().unwrap_or_default(),
            sources,
            app.app_type.as_str().to_string(),
            app.size_bytes().map(|b| b.to_string()).unwrap_or_default(),
            app.install_date.clone().unwrap_or_default(),
        ];
        out.push_str(&csv_row(&fields));
        out.push('\n');
    }
    out
}

fn markdown_escape(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

/// Markdown export grouped by primary source.
pub fn export_markdown(apps: &[InstalledApp]) -> String {
    let mut out = String::from("# Almari Application Inventory\n\n");
    out.push_str(&format!("{} application(s).\n", apps.len()));
    let mut groups: Vec<SourceKind> = Vec::new();
    for source in SourceKind::ALL {
        if apps.iter().any(|app| app.primary_source() == source) {
            groups.push(source);
        }
    }
    for source in groups {
        out.push_str(&format!("\n## {}\n\n", source.label()));
        out.push_str("| Name | ID | Version | Type | Size | Installed |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- |\n");
        let mut group_apps: Vec<&InstalledApp> = apps
            .iter()
            .filter(|app| app.primary_source() == source)
            .collect();
        group_apps.sort_by(|a, b| (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid)));
        for app in group_apps {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                markdown_escape(&app.name),
                markdown_escape(&app.id),
                markdown_escape(app.version.as_deref().unwrap_or("—")),
                app.app_type.label(),
                markdown_escape(app.size.as_deref().unwrap_or("—")),
                markdown_escape(app.install_date.as_deref().unwrap_or("—")),
            ));
        }
    }
    out
}

fn origin_remote(origin_detail: Option<&str>) -> Option<&str> {
    let detail = origin_detail?.trim();
    let remote = detail.split_whitespace().next()?;
    if remote.is_empty() || remote.contains('/') {
        None
    } else {
        Some(remote)
    }
}

fn install_argv_for(source: SourceKind, apps: &[&InstalledApp]) -> Option<Vec<String>> {
    let ids: Vec<String> = apps.iter().map(|app| app.id.clone()).collect();
    if ids.is_empty() {
        return None;
    }
    let mut argv: Vec<String> = match source {
        SourceKind::Dnf => vec!["sudo".into(), "dnf".into(), "install".into(), "-y".into()],
        SourceKind::Apt => vec!["sudo".into(), "apt-get".into(), "install".into(), "-y".into()],
        SourceKind::Pacman => vec![
            "sudo".into(),
            "pacman".into(),
            "-S".into(),
            "--needed".into(),
            "--noconfirm".into(),
        ],
        SourceKind::Zypper => vec![
            "sudo".into(),
            "zypper".into(),
            "--non-interactive".into(),
            "install".into(),
        ],
        SourceKind::Apk => vec!["sudo".into(), "apk".into(), "add".into()],
        SourceKind::Flatpak => {
            let first = apps[0];
            let mut cmd: Vec<String> = vec!["flatpak".into(), "install".into(), "-y".into()];
            cmd.extend(first.flatpak_scope_args());
            if let Some(remote) = origin_remote(first.origin_detail.as_deref()) {
                cmd.push(remote.to_string());
            }
            cmd.extend(ids);
            return Some(cmd);
        }
        SourceKind::Snap => vec!["sudo".into(), "snap".into(), "install".into()],
        SourceKind::Cargo => vec!["cargo".into(), "install".into()],
        SourceKind::Pipx => vec!["pipx".into(), "install".into()],
        SourceKind::Npm => vec!["npm".into(), "install".into(), "-g".into()],
        SourceKind::Homebrew => vec!["brew".into(), "install".into()],
        SourceKind::Mise => vec!["mise".into(), "install".into()],
        SourceKind::Nix => vec![
            "nix".into(),
            "profile".into(),
            "install".into(),
            "nixpkgs#".into(),
        ],
        _ => return None,
    };
    match source {
        SourceKind::Nix => {
            // `nix profile install nixpkgs#id1 nixpkgs#id2`
            let base = argv.pop().unwrap_or_default();
            for id in ids {
                argv.push(format!("{base}{id}"));
            }
        }
        _ => argv.extend(ids),
    }
    Some(argv)
}

/// Executable reinstall script grouped by provider, with manual comments for
/// sources that cannot be scripted.
pub fn export_script(apps: &[InstalledApp]) -> String {
    let mut out = String::from("#!/usr/bin/env sh\n");
    out.push_str("# Almari reinstall script — generated from the current inventory.\n");
    out.push_str("# Review commands before running; system packages use sudo.\n");
    out.push_str("set -eu\n");

    let mut manual: Vec<(SourceKind, Vec<&InstalledApp>)> = Vec::new();
    for source in SourceKind::ALL {
        let mut group: Vec<&InstalledApp> = apps
            .iter()
            .filter(|app| app.primary_source() == source && !app.is_other)
            .collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by(|a, b| (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid)));

        match source {
            SourceKind::Flatpak => {
                // Flatpak commands carry per-scope flags, so split by scope.
                let mut scopes: Vec<String> = Vec::new();
                for app in &group {
                    let scope = app.flatpak_scope_args().join(" ");
                    if !scopes.contains(&scope) {
                        scopes.push(scope);
                    }
                }
                scopes.sort();
                for scope in scopes {
                    let scoped: Vec<&InstalledApp> = group
                        .iter()
                        .copied()
                        .filter(|app| app.flatpak_scope_args().join(" ") == scope)
                        .collect();
                    if scoped.is_empty() {
                        continue;
                    }
                    out.push_str(&format!("\n# {} ({scope})\n", source.label()));
                    if let Some(argv) = install_argv_for(source, &scoped) {
                        out.push_str(&shell_join(&argv));
                        out.push('\n');
                    }
                }
            }
            SourceKind::AppImage
            | SourceKind::LocalBin
            | SourceKind::Distrobox
            | SourceKind::DesktopOnly => {
                manual.push((source, group));
            }
            _ => {
                if let Some(argv) = install_argv_for(source, &group) {
                    out.push_str(&format!("\n# {} ({} app(s))\n", source.label(), group.len()));
                    out.push_str(&shell_join(&argv));
                    out.push('\n');
                }
            }
        }
    }

    if !manual.is_empty() {
        out.push_str("\n# Manual items (reinstall by hand)\n");
        for (source, group) in manual {
            for app in group {
                match source {
                    SourceKind::AppImage => {
                        let path = app
                            .exec_path
                            .as_deref()
                            .or(app.desktop_file.as_ref().and_then(|p| p.to_str()));
                        out.push_str(&format!(
                            "# AppImage: {} ({}){} — download or copy the AppImage and chmod +x it\n",
                            app.name,
                            app.id,
                            path.map(|p| format!(" from {p}")).unwrap_or_default()
                        ));
                    }
                    SourceKind::LocalBin => {
                        out.push_str(&format!(
                            "# Local binary: {} ({}){} — copy the executable to ~/.local/bin\n",
                            app.name,
                            app.id,
                            app.exec_path
                                .as_deref()
                                .map(|p| format!(" from {p}"))
                                .unwrap_or_default()
                        ));
                    }
                    SourceKind::Distrobox => {
                        if app.app_type == AppType::Container {
                            out.push_str(&format!(
                                "# Distrobox container: {} ({}) — recreate with `distrobox create --name {}`\n",
                                app.name, app.id, app.id
                            ));
                        } else {
                            out.push_str(&format!(
                                "# Distrobox export: {} ({}) — reinstall inside the container and export its desktop entry/wrapper\n",
                                app.name, app.uid
                            ));
                        }
                    }
                    _ => {
                        out.push_str(&format!("# Manual: {} ({})\n", app.name, app.uid));
                    }
                }
            }
        }
    }
    if apps.iter().all(|app| app.is_other) {
        out.push_str("\n# No user-facing applications to reinstall.\n");
    }
    out
}

/// Write exported text to `path`, making scripts executable (`0o755`).
pub fn write_export(path: &Path, content: &str, format: ExportFormat) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, content)?;
    if format == ExportFormat::Script {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_apps() -> Vec<InstalledApp> {
        vec![
            InstalledApp::new(SourceKind::Dnf, "bat", "bat")
                .with_version("0.26.1")
                .with_size("5.3 MiB")
                .with_install_date("2026-12-01"),
            InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox")
                .with_app_type(AppType::Gui)
                .with_version("133.0")
                .with_origin("flathub (user)")
                .with_uid_for_test("flatpak:org.mozilla.firefox@user")
                .with_size("149.8 MB"),
            InstalledApp::new(SourceKind::Flatpak, "org.gnome.Files", "Files")
                .with_app_type(AppType::Gui)
                .with_version("47.0")
                .with_origin("flathub (system)"),
            InstalledApp::new(SourceKind::Cargo, "ripgrep", "ripgrep").with_version("14.1.0"),
            InstalledApp::new(SourceKind::Mise, "node", "node").with_version("24.21.0"),
            InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo")
                .with_exec_path("/home/u/Applications/Demo.AppImage"),
            InstalledApp::new(SourceKind::Dnf, "weird, \"quoted\"", "Weird, \"Name\""),
            InstalledApp::new(SourceKind::Dnf, "fonts-demo", "Fonts").with_other(true),
        ]
    }

    trait TestUid {
        fn with_uid_for_test(self, uid: &str) -> Self;
    }
    impl TestUid for InstalledApp {
        fn with_uid_for_test(mut self, uid: &str) -> Self {
            self.uid = uid.to_string();
            self
        }
    }

    #[test]
    fn format_parsing_accepts_aliases() {
        assert_eq!("json".parse::<ExportFormat>().unwrap(), ExportFormat::Json);
        assert_eq!("CSV".parse::<ExportFormat>().unwrap(), ExportFormat::Csv);
        assert_eq!("md".parse::<ExportFormat>().unwrap(), ExportFormat::Markdown);
        assert_eq!("markdown".parse::<ExportFormat>().unwrap(), ExportFormat::Markdown);
        assert_eq!("script".parse::<ExportFormat>().unwrap(), ExportFormat::Script);
        assert_eq!("sh".parse::<ExportFormat>().unwrap(), ExportFormat::Script);
        assert!("xml".parse::<ExportFormat>().is_err());
    }

    #[test]
    fn csv_has_header_and_escapes_fields() {
        let apps = sample_apps();
        let csv = export_csv(&apps);
        let mut lines = csv.lines();
        assert_eq!(
            lines.next().unwrap(),
            "uid,name,version,sources,type,size_bytes,install_date"
        );
        let bat = lines.next().unwrap();
        assert_eq!(bat, "dnf:bat,bat,0.26.1,dnf,cli,5557453,2026-12-01");
        let firefox = lines.next().unwrap();
        assert!(firefox.starts_with("flatpak:org.mozilla.firefox@user,Firefox,133.0,flatpak,gui,149800000,"), "{firefox}");
        // Quoted / comma-containing fields are escaped.
        assert!(csv.contains("\"dnf:weird, \"\"quoted\"\"\""), "{csv}");
        assert!(csv.contains("\"Weird, \"\"Name\"\"\""), "{csv}");
        assert_eq!(csv.lines().count(), apps.len() + 1);
    }

    #[test]
    fn markdown_is_grouped_by_source_and_escapes_pipes() {
        let mut apps = sample_apps();
        apps.push(InstalledApp::new(SourceKind::Dnf, "pipe|pkg", "Pipe|Name"));
        let md = export_markdown(&apps);
        assert!(md.contains("## DNF"));
        assert!(md.contains("## Flatpak"));
        assert!(md.contains("## Cargo"));
        assert!(md.contains("## mise"));
        assert!(md.contains("## AppImage"));
        assert!(md.contains("| Name | ID | Version | Type | Size | Installed |"));
        assert!(md.contains("Pipe\\|Name"));
        assert!(!md.contains("5557453")); // human-readable size in Markdown
        assert!(md.contains("5.3 MiB"));
        assert!(md.contains("2026-12-01"));
    }

    #[test]
    fn script_is_executable_shebang_grouped_and_safe() {
        let apps = sample_apps();
        let script = export_script(&apps);
        assert!(script.starts_with("#!/usr/bin/env sh\n"));
        assert!(script.contains("set -eu"));
        assert!(script.contains("# DNF ("));
        assert!(script.contains("sudo dnf install -y"));
        assert!(script.contains("'weird, \"quoted\"'"));
        assert!(script.contains("flatpak install -y --user flathub org.mozilla.firefox"));
        assert!(script.contains("flatpak install -y --system flathub org.gnome.Files"));
        assert!(script.contains("cargo install ripgrep"));
        assert!(script.contains("mise install node"));
        assert!(script.contains("# AppImage: Demo"));
        assert!(!script.contains("Fonts")); // is_other packages are skipped
        assert!(!script.contains("fonts-demo"));
        // Hostile package IDs are quoted, never executed unquoted.
        let hostile = vec![InstalledApp::new(SourceKind::Apt, "foo; rm -rf /", "Hostile")];
        let hostile_script = export_script(&hostile);
        assert!(hostile_script.contains("sudo apt-get install -y 'foo; rm -rf /'"));
    }

    #[test]
    fn write_export_creates_executable_script() {
        let dir = std::env::temp_dir().join(format!(
            "almari-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let path = dir.join("nested/reinstall.sh");
        write_export(&path, "#!/bin/sh\necho ok\n", ExportFormat::Script).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("echo ok"));
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_export_is_full_structured_inventory() {
        let apps = sample_apps();
        let json = export_json(&apps);
        let parsed: Vec<InstalledApp> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, apps);
    }
}
