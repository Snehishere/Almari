//! Canonical data model shared by the CLI, TUI and GNOME GUI.
//!
//! Every provider normalizes its raw output into [`InstalledApp`]. Commands are
//! stored as argument vectors (never shell strings) so that package names or
//! filenames containing spaces, quotes or shell metacharacters can never be
//! interpreted by a shell.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// Broad classification of an installed application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppType {
    Gui,
    Cli,
    Container,
    /// Provides both a desktop entry and a command-line executable.
    Hybrid,
}

impl AppType {
    pub const ALL: [AppType; 4] = [
        AppType::Gui,
        AppType::Cli,
        AppType::Container,
        AppType::Hybrid,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AppType::Gui => "gui",
            AppType::Cli => "cli",
            AppType::Container => "container",
            AppType::Hybrid => "hybrid",
        }
    }

    /// Label used in human-facing tables and badges.
    pub fn label(self) -> &'static str {
        match self {
            AppType::Gui => "GUI",
            AppType::Cli => "CLI",
            AppType::Container => "Container",
            AppType::Hybrid => "GUI + CLI",
        }
    }

    /// GUI filter includes hybrid applications because they expose a GUI.
    pub fn matches_gui_filter(self) -> bool {
        matches!(self, AppType::Gui | AppType::Hybrid)
    }

    pub fn matches_cli_filter(self) -> bool {
        matches!(self, AppType::Cli | AppType::Hybrid)
    }
}

impl fmt::Display for AppType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AppType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalized = value.trim().to_ascii_lowercase().replace(['_', '-'], "");
        match normalized.as_str() {
            "gui" | "desktop" | "graphical" | "graphics" => Ok(AppType::Gui),
            "cli" | "command" | "terminal" | "console" => Ok(AppType::Cli),
            "container" | "containers" | "box" | "distrobox" => Ok(AppType::Container),
            "hybrid" | "both" => Ok(AppType::Hybrid),
            other => Err(format!(
                "unknown application type '{other}' (expected gui, cli, hybrid or container)"
            )),
        }
    }
}

/// Origin of an application record. The order of this enum is the order used
/// when sorting/filtering sources in UIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Dnf,
    Apt,
    Pacman,
    Zypper,
    Apk,
    Nix,
    Flatpak,
    Snap,
    AppImage,
    Distrobox,
    Cargo,
    Pipx,
    Npm,
    Homebrew,
    LocalBin,
    DesktopOnly,
}

impl SourceKind {
    pub const ALL: [SourceKind; 16] = [
        SourceKind::Dnf,
        SourceKind::Apt,
        SourceKind::Pacman,
        SourceKind::Zypper,
        SourceKind::Apk,
        SourceKind::Nix,
        SourceKind::Flatpak,
        SourceKind::Snap,
        SourceKind::AppImage,
        SourceKind::Distrobox,
        SourceKind::Cargo,
        SourceKind::Pipx,
        SourceKind::Npm,
        SourceKind::Homebrew,
        SourceKind::LocalBin,
        SourceKind::DesktopOnly,
    ];

    /// Stable machine-readable name used in UIDs and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Dnf => "dnf",
            SourceKind::Apt => "apt",
            SourceKind::Pacman => "pacman",
            SourceKind::Zypper => "zypper",
            SourceKind::Apk => "apk",
            SourceKind::Nix => "nix",
            SourceKind::Flatpak => "flatpak",
            SourceKind::Snap => "snap",
            SourceKind::AppImage => "appimage",
            SourceKind::Distrobox => "distrobox",
            SourceKind::Cargo => "cargo",
            SourceKind::Pipx => "pipx",
            SourceKind::Npm => "npm",
            SourceKind::Homebrew => "homebrew",
            SourceKind::LocalBin => "localbin",
            SourceKind::DesktopOnly => "desktoponly",
        }
    }

    /// Friendly badge label.
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Dnf => "DNF",
            SourceKind::Apt => "APT",
            SourceKind::Pacman => "Pacman",
            SourceKind::Zypper => "Zypper",
            SourceKind::Apk => "APK",
            SourceKind::Nix => "Nix",
            SourceKind::Flatpak => "Flatpak",
            SourceKind::Snap => "Snap",
            SourceKind::AppImage => "AppImage",
            SourceKind::Distrobox => "Distrobox",
            SourceKind::Cargo => "Cargo",
            SourceKind::Pipx => "pipx",
            SourceKind::Npm => "npm",
            SourceKind::Homebrew => "Homebrew",
            SourceKind::LocalBin => "Local bin",
            SourceKind::DesktopOnly => "Desktop entry",
        }
    }

    /// Distro package managers whose ownership database can be queried.
    pub fn is_native_package_manager(self) -> bool {
        matches!(
            self,
            SourceKind::Dnf
                | SourceKind::Apt
                | SourceKind::Pacman
                | SourceKind::Zypper
                | SourceKind::Apk
                | SourceKind::Nix
        )
    }

    /// Developer-tool package managers.
    pub fn is_developer_tool(self) -> bool {
        matches!(
            self,
            SourceKind::Cargo
                | SourceKind::Pipx
                | SourceKind::Npm
                | SourceKind::Homebrew
        )
    }

    /// True when the primary source normally requires Polkit elevation for a
    /// system-level uninstall.
    ///
    /// Nix profiles are installed per-user (`nix profile remove` /
    /// `nix-env -e`) and therefore never need `pkexec`.
    pub fn needs_system_uninstall(self) -> bool {
        matches!(
            self,
            SourceKind::Dnf
                | SourceKind::Apt
                | SourceKind::Pacman
                | SourceKind::Zypper
                | SourceKind::Apk
                | SourceKind::Snap
        )
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SourceKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalized = value
            .trim()
            .to_ascii_lowercase()
            .replace(['_', ' ', '-'], "");
        match normalized.as_str() {
            "dnf" | "dnf5" | "rpm" | "fedora" | "rhel" => Ok(SourceKind::Dnf),
            "apt" | "aptget" | "deb" | "dpkg" | "debian" | "ubuntu" => Ok(SourceKind::Apt),
            "pacman" | "arch" | "manjaro" => Ok(SourceKind::Pacman),
            "zypper" | "suse" | "opensuse" => Ok(SourceKind::Zypper),
            "apk" | "alpine" => Ok(SourceKind::Apk),
            "nix" | "nixos" | "nixprofile" => Ok(SourceKind::Nix),
            "flatpak" | "flathub" => Ok(SourceKind::Flatpak),
            "snap" | "snapcraft" => Ok(SourceKind::Snap),
            "appimage" | "appimages" => Ok(SourceKind::AppImage),
            "distrobox" | "distroboxcontainer" => Ok(SourceKind::Distrobox),
            "cargo" | "rust" | "crates" => Ok(SourceKind::Cargo),
            "pipx" | "python" => Ok(SourceKind::Pipx),
            "npm" | "node" | "nodejs" => Ok(SourceKind::Npm),
            "homebrew" | "brew" => Ok(SourceKind::Homebrew),
            "localbin" | "local" | "locallyinstalled" => Ok(SourceKind::LocalBin),
            "desktoponly" | "desktop" | "xdg" | "xdgdesktop" | "desktopentry" => {
                Ok(SourceKind::DesktopOnly)
            }
            other => Err(format!(
                "unknown source '{other}' (expected dnf, apt, pacman, zypper, apk, nix, flatpak, snap, appimage, distrobox, cargo, pipx, npm, homebrew, localbin or desktoponly)"
            )),
        }
    }
}

/// A merged application record. This is the canonical schema exported by the
/// core engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    /// Stable key: `{primary_source}:{id}`.
    pub uid: String,
    /// Human-readable display name.
    pub name: String,
    /// Package ID, Flatpak ref, binary name or path.
    pub id: String,
    /// Merged list of origins, primary source first.
    pub sources: Vec<SourceKind>,
    pub app_type: AppType,
    pub version: Option<String>,
    pub description: Option<String>,
    /// Human-readable installed size when the provider reports one (for
    /// example Flatpak's `size` column, e.g. `149.8 MB`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// Primary executable path used for deduplication.
    pub exec_path: Option<String>,
    pub desktop_file: Option<PathBuf>,
    pub icon_name: Option<String>,
    /// Free-form detail such as `flathub (user)` or `distrobox: demo-box`.
    pub origin_detail: Option<String>,
    /// Exact argv for removal. Never shell-interpolated.
    pub uninstall_cmd: Vec<String>,
    /// Exact argv for the provider's uninstall simulation, when supported.
    pub dry_run_cmd: Option<Vec<String>>,
    /// True for packages that have no user-facing executable (fonts, stray
    /// meta-packages, libraries). UIs hide these behind an "Other / System"
    /// filter and the CLI hides them unless `--all` is passed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_other: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl InstalledApp {
    /// Create a new application record for `source` with a stable UID.
    pub fn new(
        source: SourceKind,
        id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        let id = id.into();
        Self {
            uid: format!("{}:{}", source.as_str(), id),
            name: name.into(),
            id,
            sources: vec![source],
            app_type: AppType::Cli,
            version: None,
            description: None,
            size: None,
            exec_path: None,
            desktop_file: None,
            icon_name: None,
            origin_detail: None,
            uninstall_cmd: Vec::new(),
            dry_run_cmd: None,
            is_other: false,
        }
    }

    pub fn primary_source(&self) -> SourceKind {
        self.sources
            .first()
            .copied()
            .unwrap_or(SourceKind::DesktopOnly)
    }

    pub fn has_source(&self, source: SourceKind) -> bool {
        self.sources.contains(&source)
    }

    pub fn with_app_type(mut self, app_type: AppType) -> Self {
        self.app_type = app_type;
        self
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        let version = version.into();
        if !version.trim().is_empty() {
            self.version = Some(version);
        }
        self
    }

    pub fn with_optional_version(mut self, version: Option<String>) -> Self {
        if let Some(v) = version {
            self = self.with_version(v);
        }
        self
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if !description.trim().is_empty() {
            self.description = Some(description);
        }
        self
    }

    pub fn with_optional_description(mut self, description: Option<String>) -> Self {
        if let Some(d) = description {
            self = self.with_description(d);
        }
        self
    }

    pub fn with_size(mut self, size: impl Into<String>) -> Self {
        let size = size.into();
        if !size.trim().is_empty() {
            self.size = Some(size);
        }
        self
    }

    pub fn with_optional_size(mut self, size: Option<String>) -> Self {
        if let Some(s) = size {
            self = self.with_size(s);
        }
        self
    }

    pub fn with_exec_path(mut self, exec_path: impl Into<String>) -> Self {
        let exec_path = exec_path.into();
        if !exec_path.trim().is_empty() {
            self.exec_path = Some(exec_path);
        }
        self
    }

    pub fn with_optional_exec_path(mut self, exec_path: Option<String>) -> Self {
        if let Some(e) = exec_path {
            self = self.with_exec_path(e);
        }
        self
    }

    pub fn with_desktop_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.desktop_file = Some(path.into());
        self
    }

    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        let icon = icon.into();
        if !icon.trim().is_empty() {
            self.icon_name = Some(icon);
        }
        self
    }

    pub fn with_optional_icon(mut self, icon: Option<String>) -> Self {
        if let Some(i) = icon {
            self = self.with_icon(i);
        }
        self
    }

    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        let origin = origin.into();
        if !origin.trim().is_empty() {
            self.origin_detail = Some(origin);
        }
        self
    }

    pub fn with_optional_origin(mut self, origin: Option<String>) -> Self {
        if let Some(o) = origin {
            self = self.with_origin(o);
        }
        self
    }

    pub fn with_uninstall(mut self, argv: Vec<String>) -> Self {
        self.uninstall_cmd = argv;
        self
    }

    pub fn with_dry_run(mut self, argv: Option<Vec<String>>) -> Self {
        self.dry_run_cmd = argv;
        self
    }

    pub fn with_other(mut self, is_other: bool) -> Self {
        self.is_other = is_other;
        self
    }

    pub fn add_source(&mut self, source: SourceKind) {
        if !self.sources.contains(&source) {
            self.sources.push(source);
        }
    }

    pub fn can_uninstall(&self) -> bool {
        !self.uninstall_cmd.is_empty()
    }

    /// Human-readable shell-like rendering of the uninstall command. For
    /// display only; execution always uses `uninstall_cmd` argv directly.
    pub fn uninstall_display(&self) -> Option<String> {
        if self.uninstall_cmd.is_empty() {
            None
        } else {
            Some(shell_join(&self.uninstall_cmd))
        }
    }

    pub fn dry_run_display(&self) -> Option<String> {
        self.dry_run_cmd.as_ref().map(|argv| shell_join(argv))
    }
}

/// Quote an argv for display so copy/paste into a shell is safe. We never use
/// this output for execution.
pub fn shell_join(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | '+' | ',')
        })
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Result of a dry-run preview and safety analysis for one application.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallPlan {
    pub uid: String,
    pub name: String,
    pub id: String,
    pub source: SourceKind,
    /// Actual argv that will be executed after confirmation.
    pub argv: Vec<String>,
    /// Dry-run argv that was used for the preview (may differ from the stored
    /// plan when a provider-specific fallback was required).
    pub dry_run_argv: Option<Vec<String>>,
    pub dry_run_succeeded: bool,
    pub dry_run_exit_code: Option<i32>,
    pub dry_run_output: String,
    /// Packages that the dry-run says will be removed, target included when
    /// reported by the provider.
    pub would_remove: Vec<String>,
    /// Number of packages that would be removed in addition to the target.
    pub additional_package_count: usize,
    pub preview_available: bool,
    pub warnings: Vec<String>,
    pub protected: bool,
    pub protected_reason: Option<String>,
    /// When protected, the user must type this exact string to confirm.
    pub typed_confirmation: Option<String>,
    pub can_uninstall: bool,
    pub blocked_reason: Option<String>,
}

impl UninstallPlan {
    pub fn shell_command(&self) -> String {
        shell_join(&self.argv)
    }

    pub fn dry_run_shell_command(&self) -> Option<String> {
        self.dry_run_argv.as_ref().map(|argv| shell_join(argv))
    }

    pub fn is_blocked(&self) -> bool {
        !self.can_uninstall
    }
}

/// Outcome of executing an uninstall command and verifying it afterwards.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallResult {
    pub uid: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub verified_removed: Option<bool>,
    pub verification_note: Option<String>,
    pub cancelled: bool,
}

impl UninstallResult {
    pub fn summary(&self) -> String {
        if self.cancelled {
            return "Uninstall cancelled".to_string();
        }
        if !self.success {
            let code = self
                .exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            return format!("Uninstall command failed (exit {code})");
        }
        match self.verified_removed {
            Some(true) => "Uninstalled and verified".to_string(),
            Some(false) => "Command finished, but the application is still present".to_string(),
            None => "Uninstall command finished".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_roundtrip_and_aliases() {
        for source in SourceKind::ALL {
            let parsed: SourceKind = source.as_str().parse().unwrap();
            assert_eq!(parsed, source);
            assert_eq!(serde_json::to_value(source).unwrap(), source.as_str());
        }
        assert_eq!("brew".parse::<SourceKind>().unwrap(), SourceKind::Homebrew);
        assert_eq!("local-bin".parse::<SourceKind>().unwrap(), SourceKind::LocalBin);
        assert!("nonsense".parse::<SourceKind>().is_err());
    }

    #[test]
    fn shell_join_quotes_hostile_names() {
        let argv = vec![
            "pkexec".to_string(),
            "apt-get".to_string(),
            "remove".to_string(),
            "foo; rm -rf /".to_string(),
            "it's".to_string(),
        ];
        let rendered = shell_join(&argv);
        assert_eq!(
            rendered,
            "pkexec apt-get remove 'foo; rm -rf /' 'it'\\''s'"
        );
    }

    #[test]
    fn new_app_builds_stable_uid() {
        let app = InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox")
            .with_version("128.0")
            .with_description("Web browser")
            .with_app_type(AppType::Gui);
        assert_eq!(app.uid, "flatpak:org.mozilla.firefox");
        assert_eq!(app.primary_source(), SourceKind::Flatpak);
        assert!(!app.is_other);
    }

    #[test]
    fn only_privileged_sources_need_system_uninstall() {
        for source in SourceKind::ALL {
            let expected = matches!(
                source,
                SourceKind::Dnf
                    | SourceKind::Apt
                    | SourceKind::Pacman
                    | SourceKind::Zypper
                    | SourceKind::Apk
                    | SourceKind::Snap
            );
            assert_eq!(source.needs_system_uninstall(), expected, "{source:?}");
        }
        // Nix is a native package manager but user-profile based.
        assert!(!SourceKind::Nix.needs_system_uninstall());
    }

    #[test]
    fn optional_size_is_present_only_when_reported() {
        let app = InstalledApp::new(SourceKind::Flatpak, "org.example.App", "App");
        assert!(!serde_json::to_string(&app).unwrap().contains("\"size\""));
        let app = app.with_size("149.8 MB");
        assert_eq!(app.size.as_deref(), Some("149.8 MB"));
        assert!(serde_json::to_string(&app).unwrap().contains("\"size\":\"149.8 MB\""));
        let unchanged = app.clone().with_optional_size(None);
        assert_eq!(unchanged.size.as_deref(), Some("149.8 MB"));
        let blank = unchanged.with_optional_size(Some("  ".into()));
        assert_eq!(blank.size.as_deref(), Some("149.8 MB"));
    }

    #[test]
    fn other_flag_is_omitted_from_json_when_false() {
        let app = InstalledApp::new(SourceKind::Cargo, "ripgrep", "ripgrep");
        let json = serde_json::to_string(&app).unwrap();
        assert!(!json.contains("is_other"));
        let other = app.with_other(true);
        let json = serde_json::to_string(&other).unwrap();
        assert!(json.contains("\"is_other\":true"));
    }
}
