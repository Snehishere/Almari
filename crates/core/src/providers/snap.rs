//! Snap provider (`snap list`).

use super::{run_capture_stdout, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::HashMap;
use std::sync::Arc;

pub struct SnapProvider {
    runner: Arc<dyn CommandRunner>,
}

impl SnapProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for SnapProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for SnapProvider {
    fn name(&self) -> &'static str {
        "Snap"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("snap")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let output = run_capture_stdout(self.runner.as_ref(), "snap", &argv("snap", &["list"]))?;
        Ok(parse_snap_list(&output.stdout))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("snap", &["refresh", "--list"]);
        match run_update_check(self.runner.as_ref(), "snap", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_snap_refresh_list(&output.stdout))
                } else if output.stderr.trim().is_empty() {
                    Ok(HashMap::new())
                } else {
                    Err(ProviderError::command("snap", &output))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `snap refresh --list` rows:
///
/// ```text
/// Name    Version   Rev    Tracking       Publisher   Notes
/// firefox 129.0     4700   latest/stable  mozilla✓    -
/// ```
pub fn parse_snap_refresh_list(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        let name = tokens[0];
        let available = tokens[1];
        if name.eq_ignore_ascii_case("Name")
            || name.starts_with('-')
            || available.eq_ignore_ascii_case("Version")
            || name.eq_ignore_ascii_case("All")
            || name.eq_ignore_ascii_case("No")
        {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Snap, name, "", available, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

/// Parse one row of `snap list`:
/// `Name  Version  Rev  Tracking  Publisher  Notes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapRow {
    pub name: String,
    pub version: String,
    pub revision: String,
    pub tracking: String,
    pub publisher: String,
    pub notes: String,
}

pub fn parse_snap_rows(output: &str) -> Vec<SnapRow> {
    let mut rows = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if tokens[0].eq_ignore_ascii_case("Name") && tokens.len() >= 2 && tokens[1].eq_ignore_ascii_case("Version") {
            continue;
        }
        if tokens.len() < 5 {
            continue;
        }
        let notes = if tokens.len() > 5 {
            tokens[5..].join(" ")
        } else {
            String::new()
        };
        rows.push(SnapRow {
            name: tokens[0].to_string(),
            version: tokens[1].to_string(),
            revision: tokens[2].to_string(),
            tracking: tokens[3].to_string(),
            publisher: tokens[4].to_string(),
            notes,
        });
    }
    rows
}

/// Runtime/base snaps are infrastructure and never shown as applications.
///
/// Besides base snaps (`core22`, `bare`), this covers desktop runtime content
/// snaps (`gnome-42-2204`, `mesa-2404`, `kde-frameworks-5-core18`), the snapd
/// desktop integration helper and `gtk-common-themes`, which are pulled in as
/// dependencies of real applications.
pub fn is_runtime_snap(name: &str, notes: &str) -> bool {
    let lower_name = name.trim().to_ascii_lowercase();
    let lower_notes = notes.to_ascii_lowercase();

    if matches!(
        lower_name.as_str(),
        "snapd" | "bare" | "core" | "gtk-common-themes" | "snapd-desktop-integration"
    ) {
        return true;
    }
    if let Some(rest) = lower_name.strip_prefix("core") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    // Runtime snaps such as gnome-42-2204 / gnome-46-2404, but not apps
    // such as gnome-calculator.
    if let Some(rest) = lower_name.strip_prefix("gnome-") {
        if rest
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
        {
            return true;
        }
    }
    // Mesa userspace driver content snaps (mesa-2404, mesa-core22, ...), but
    // not a hypothetical application whose name merely starts with "mesa-".
    if let Some(rest) = lower_name.strip_prefix("mesa-") {
        if rest.starts_with("core")
            || rest
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            return true;
        }
    }
    // KDE Frameworks content snaps (kde-frameworks-5-core18,
    // kde-frameworks-5-qt-5-15-3-core20, kde-frameworks-6-core24, ...).
    if lower_name.starts_with("kde-frameworks-") {
        return true;
    }
    let note_tokens: Vec<&str> = lower_notes
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .collect();
    if note_tokens
        .iter()
        .any(|token| *token == "base" || *token == "snapd")
    {
        return true;
    }
    false
}

/// User-relevant `snap list` Notes flags (for example `classic`, `disabled`,
/// `jailmode`, `devmode`), normalized for display in the origin detail.
fn snap_note_tokens(notes: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for token in notes.split(|c: char| c == ',' || c.is_whitespace()) {
        let normalized = token.trim().to_ascii_lowercase();
        if normalized.is_empty()
            || normalized == "-"
            || normalized == "base"
            || normalized == "snapd"
        {
            continue;
        }
        if !tokens.contains(&normalized) {
            tokens.push(normalized);
        }
    }
    tokens
}

/// Parse `snap list` into user-facing application records.
pub fn parse_snap_list(output: &str) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in parse_snap_rows(output) {
        if is_runtime_snap(&row.name, &row.notes) || !seen.insert(row.name.clone()) {
            continue;
        }
        let mut origin_parts: Vec<String> = Vec::new();
        if !row.tracking.is_empty() {
            origin_parts.push(row.tracking.clone());
        }
        if !row.publisher.is_empty() && row.publisher != "-" {
            origin_parts.push(row.publisher.clone());
        }
        // Surface meaningful confinement/state flags (classic, disabled, ...)
        // so UIs can show that e.g. a snap is currently disabled.
        for note in snap_note_tokens(&row.notes) {
            if !origin_parts.iter().any(|part| part.eq_ignore_ascii_case(&note)) {
                origin_parts.push(note);
            }
        }
        let origin = origin_parts.join(" · ");
        let app = InstalledApp::new(SourceKind::Snap, &row.name, &row.name)
            .with_app_type(AppType::Cli)
            .with_version(&row.version)
            .with_origin(origin)
            .with_uninstall(vec![
                "pkexec".to_string(),
                "snap".to_string(),
                "remove".to_string(),
                row.name.clone(),
            ]);
        apps.push(app);
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Name               Version           Rev    Tracking       Publisher   Notes
core22             20240408          1380   latest/stable  canonical✓  base
firefox            128.0.3-1         4650   latest/stable  mozilla✓    -
snapd              2.63              21759  latest/stable  canonical✓  snapd
gnome-42-2204      0+git.510a601     176    latest/stable  canonical✓  -
gnome-calculator   46.0              1100   latest/stable  canonical✓  -
gtk-common-themes  0.1-81-g442e511   1535   latest/stable  canonical✓  -
spotify            1.2.31.1205       77     latest/stable  spotify✓    -
";

    #[test]
    fn filters_runtime_snaps_but_keeps_gnome_calculator() {
        let apps = parse_snap_list(SAMPLE);
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["firefox", "gnome-calculator", "spotify"]);
        assert_eq!(apps[0].version.as_deref(), Some("128.0.3-1"));
        assert_eq!(apps[0].origin_detail.as_deref(), Some("latest/stable · mozilla✓"));
        assert_eq!(apps[0].uninstall_cmd, vec!["pkexec", "snap", "remove", "firefox"]);
    }

    #[test]
    fn parses_snap_refresh_list_updates() {
        let fixture = include_str!("../../tests/fixtures/snap_refresh_list.txt");
        let updates = parse_snap_refresh_list(fixture);
        let firefox = updates.get("firefox").expect("firefox update");
        assert_eq!(firefox.available_version, "129.0");
        assert_eq!(
            firefox.update_cmd,
            vec!["pkexec", "snap", "refresh", "firefox"]
        );
        assert_eq!(updates.len(), 2);
        assert!(updates.contains_key("code"));
    }

    #[test]
    fn notes_base_filter() {
        assert!(is_runtime_snap("some-snap", "base,classic"));
        assert!(!is_runtime_snap("gnome-calculator", "-"));
    }

    #[test]
    fn runtime_snap_names_cover_desktop_runtimes() {
        for name in [
            "snapd-desktop-integration",
            "mesa-2404",
            "mesa-core22",
            "kde-frameworks-5-core18",
            "kde-frameworks-6-core24",
            "gnome-46-2404",
            "core24",
            "bare",
        ] {
            assert!(is_runtime_snap(name, "-"), "{name} should be a runtime snap");
        }
        for name in ["gnome-calculator", "firefox", "mesa-utils", "kdeconnect"] {
            assert!(!is_runtime_snap(name, "-"), "{name} should stay visible");
        }
    }

    #[test]
    fn parses_fixture_filters_runtimes_and_surfaces_notes() {
        let output = include_str!("../../tests/fixtures/snap_list.txt");
        let apps = parse_snap_list(output);
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["firefox", "code", "hello-world", "spotify"]);
        assert_eq!(
            apps[0].origin_detail.as_deref(),
            Some("latest/stable · mozilla✓ · classic")
        );
        assert_eq!(
            apps[1].origin_detail.as_deref(),
            Some("latest/stable · snapcraft✓ · classic · disabled")
        );
        assert_eq!(apps[2].origin_detail.as_deref(), Some("latest/stable · canonical✓"));
        assert_eq!(apps[2].version.as_deref(), Some("6.1"));
        assert_eq!(apps[3].uninstall_cmd, vec!["pkexec", "snap", "remove", "spotify"]);
        // Infrastructure snaps from the fixture were all filtered out.
        for hidden in [
            "snapd",
            "snapd-desktop-integration",
            "mesa-2404",
            "kde-frameworks-5-core18",
            "gnome-46-2404",
            "core22",
        ] {
            assert!(!ids.contains(&hidden), "{hidden} should be hidden");
        }
    }
}
