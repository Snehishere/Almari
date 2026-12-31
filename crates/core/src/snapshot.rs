//! Point-in-time inventory snapshots and the diff engine.
//!
//! Snapshots live in `$XDG_DATA_HOME/almari/snapshots/` as JSON files named
//! `YYYY-MM-DD_HH-MM-SS.json` (or `YYYY-MM-DD_<label>.json` when a label is
//! supplied). The diff engine compares any two snapshots, or a snapshot
//! against the current live inventory.

use crate::model::{AppType, InstalledApp, SourceKind};
use crate::paths::snapshot_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One application entry stored in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub uid: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub sources: Vec<SourceKind>,
    pub app_type: AppType,
}

impl SnapshotEntry {
    pub fn from_app(app: &InstalledApp) -> Self {
        Self {
            uid: app.uid.clone(),
            name: app.name.clone(),
            version: app.version.clone(),
            sources: app.sources.clone(),
            app_type: app.app_type,
        }
    }
}

/// A saved inventory snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unix timestamp (seconds) when the snapshot was captured.
    pub timestamp: u64,
    #[serde(default)]
    pub label: Option<String>,
    pub apps: Vec<SnapshotEntry>,
}

impl Snapshot {
    pub fn from_apps(apps: &[InstalledApp], label: Option<String>, timestamp: u64) -> Self {
        let mut entries: Vec<SnapshotEntry> = apps.iter().map(SnapshotEntry::from_app).collect();
        entries.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
        });
        Self {
            timestamp,
            label: label.filter(|value| !value.trim().is_empty()),
            apps: entries,
        }
    }

    pub fn from_apps_now(apps: &[InstalledApp], label: Option<String>) -> Self {
        Self::from_apps(apps, label, crate::state::now_unix())
    }
}

/// A loaded snapshot together with its file location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSnapshot {
    pub path: PathBuf,
    pub file_name: String,
    pub snapshot: Snapshot,
}

/// An application whose version changed between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradedEntry {
    pub uid: String,
    pub name: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub sources: Vec<SourceKind>,
    pub app_type: AppType,
}

/// Result of diffing two snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotDiff {
    pub added: Vec<SnapshotEntry>,
    pub removed: Vec<SnapshotEntry>,
    pub upgraded: Vec<UpgradedEntry>,
}

impl SnapshotDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.upgraded.is_empty()
    }

    pub fn total_changes(&self) -> usize {
        self.added.len() + self.removed.len() + self.upgraded.len()
    }
}

/// Convert Unix seconds to a UTC `(year, month, day, hour, minute, second)`.
fn utc_datetime(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;
    let second = (rem % 60) as u32;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (mp + if mp < 10 { 3 } else { -9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d, hour, minute, second)
}

/// Snapshot filename timestamp prefix: `YYYY-MM-DD_HH-MM-SS`.
pub fn timestamp_prefix(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = utc_datetime(unix_secs);
    format!("{year:04}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}")
}

/// Date prefix used for labeled snapshots: `YYYY-MM-DD`.
pub fn date_prefix(unix_secs: u64) -> String {
    let (year, month, day, _, _, _) = utc_datetime(unix_secs);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Sanitize a user label into a safe filename fragment.
pub fn sanitize_label(label: &str) -> Option<String> {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in label.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            out.push(ch);
            last_dash = false;
        } else if ch.is_whitespace() || ch == '-' {
            if !last_dash && !out.is_empty() {
                out.push('-');
                last_dash = true;
            }
        }
    }
    let trimmed = out.trim_matches(['-', '.']).to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(60).collect())
    }
}

/// Choose a non-colliding snapshot path in `dir`.
pub fn snapshot_path_for(dir: &Path, timestamp: u64, label: Option<&str>) -> PathBuf {
    let base = match label.and_then(sanitize_label) {
        Some(label) => format!("{}_{}", date_prefix(timestamp), label),
        None => timestamp_prefix(timestamp),
    };
    let mut candidate = dir.join(format!("{base}.json"));
    let mut suffix = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base}-{suffix}.json"));
        suffix += 1;
    }
    candidate
}

/// Save a snapshot into an explicit directory.
pub fn save_snapshot_to_dir(
    dir: &Path,
    apps: &[InstalledApp],
    label: Option<&str>,
) -> io::Result<PathBuf> {
    save_snapshot_to_dir_at(dir, apps, label, crate::state::now_unix())
}

/// Save a snapshot with an explicit timestamp (used by tests and deterministic
/// callers).
pub fn save_snapshot_to_dir_at(
    dir: &Path,
    apps: &[InstalledApp],
    label: Option<&str>,
    timestamp: u64,
) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = snapshot_path_for(dir, timestamp, label);
    let snapshot = Snapshot::from_apps(apps, label.map(str::to_string), timestamp);
    let json = serde_json::to_vec_pretty(&snapshot).map_err(io::Error::other)?;
    crate::config::write_atomic(&path, &json)?;
    Ok(path)
}

/// Save a snapshot to the default snapshot directory.
pub fn save_snapshot(apps: &[InstalledApp], label: Option<&str>) -> io::Result<PathBuf> {
    save_snapshot_to_dir(&snapshot_dir(), apps, label)
}

/// Parse a snapshot from JSON text.
pub fn parse_snapshot(text: &str) -> Result<Snapshot, String> {
    serde_json::from_str(text).map_err(|err| err.to_string())
}

/// Load a snapshot from a file path.
pub fn load_snapshot(path: &Path) -> Result<Snapshot, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse_snapshot(&text)
}

/// List valid snapshots in `dir`, newest first.
pub fn list_snapshots_in(dir: &Path) -> Vec<SavedSnapshot> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut snapshots = Vec::new();
    for entry in read_dir.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(snapshot) = parse_snapshot(&text) else {
            continue;
        };
        snapshots.push(SavedSnapshot {
            path,
            file_name,
            snapshot,
        });
    }
    snapshots.sort_by(|a, b| {
        b.snapshot
            .timestamp
            .cmp(&a.snapshot.timestamp)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    snapshots
}

/// List snapshots in the default snapshot directory.
pub fn list_snapshots() -> Vec<SavedSnapshot> {
    list_snapshots_in(&snapshot_dir())
}

/// Resolve `spec` (`None`/`latest`, filename, stem or label) against `dir`.
pub fn resolve_snapshot_in(
    dir: &Path,
    spec: Option<&str>,
) -> Result<SavedSnapshot, String> {
    let snapshots = list_snapshots_in(dir);
    if snapshots.is_empty() {
        return Err(format!(
            "no snapshots found in {} (create one with `almari snapshot save`)",
            dir.display()
        ));
    }
    let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(snapshots.into_iter().next().unwrap());
    };
    if spec.eq_ignore_ascii_case("latest") || spec.eq_ignore_ascii_case("last") {
        return Ok(snapshots.into_iter().next().unwrap());
    }
    let wanted = spec.strip_suffix(".json").unwrap_or(spec);
    snapshots
        .iter()
        .find(|saved| {
            let stem = saved.file_name.strip_suffix(".json").unwrap_or(&saved.file_name);
            saved.file_name == spec
                || stem == wanted
                || saved.snapshot.label.as_deref() == Some(spec)
                || saved.snapshot.label.as_deref() == Some(wanted)
        })
        .cloned()
        .or_else(|| {
            snapshots
                .iter()
                .find(|saved| saved.file_name.contains(wanted))
                .cloned()
        })
        .ok_or_else(|| {
            let available: Vec<&str> = snapshots.iter().map(|saved| saved.file_name.as_str()).collect();
            format!(
                "no snapshot matches `{spec}` (available: {})",
                available.join(", ")
            )
        })
}

/// Resolve a snapshot spec in the default snapshot directory.
pub fn resolve_snapshot(spec: Option<&str>) -> Result<SavedSnapshot, String> {
    resolve_snapshot_in(&snapshot_dir(), spec)
}

/// Diff two snapshots: `old` is the baseline, `new` is the later state.
pub fn diff_snapshots(old: &Snapshot, new: &Snapshot) -> SnapshotDiff {
    use std::collections::HashMap;
    let old_by_uid: HashMap<&str, &SnapshotEntry> = old
        .apps
        .iter()
        .map(|entry| (entry.uid.as_str(), entry))
        .collect();
    let new_by_uid: HashMap<&str, &SnapshotEntry> = new
        .apps
        .iter()
        .map(|entry| (entry.uid.as_str(), entry))
        .collect();

    let mut added: Vec<SnapshotEntry> = new
        .apps
        .iter()
        .filter(|entry| !old_by_uid.contains_key(entry.uid.as_str()))
        .cloned()
        .collect();
    let mut removed: Vec<SnapshotEntry> = old
        .apps
        .iter()
        .filter(|entry| !new_by_uid.contains_key(entry.uid.as_str()))
        .cloned()
        .collect();
    let mut upgraded: Vec<UpgradedEntry> = Vec::new();
    for new_entry in &new.apps {
        if let Some(old_entry) = old_by_uid.get(new_entry.uid.as_str()) {
            if old_entry.version != new_entry.version {
                upgraded.push(UpgradedEntry {
                    uid: new_entry.uid.clone(),
                    name: new_entry.name.clone(),
                    from_version: old_entry.version.clone(),
                    to_version: new_entry.version.clone(),
                    sources: new_entry.sources.clone(),
                    app_type: new_entry.app_type,
                });
            }
        }
    }
    let sort_entries = |entries: &mut Vec<SnapshotEntry>| {
        entries.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
        });
    };
    sort_entries(&mut added);
    sort_entries(&mut removed);
    upgraded.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
    });
    SnapshotDiff {
        added,
        removed,
        upgraded,
    }
}

/// Diff a saved snapshot against the current live inventory.
pub fn diff_snapshot_against_current(old: &Snapshot, current_apps: &[InstalledApp]) -> SnapshotDiff {
    let current = Snapshot::from_apps(current_apps, None, 0);
    diff_snapshots(old, &current)
}

/// True when the latest snapshot is missing or older than `interval_days`.
pub fn auto_snapshot_due_in(dir: &Path, interval_days: u64, now_unix: u64) -> bool {
    let snapshots = list_snapshots_in(dir);
    let Some(latest) = snapshots.first() else {
        return true;
    };
    let interval_secs = interval_days.saturating_mul(86_400);
    now_unix.saturating_sub(latest.snapshot.timestamp) >= interval_secs
}

/// Create an automatic snapshot if `config.auto_snapshot_enabled` and the
/// configured interval has elapsed since the newest snapshot.
pub fn maybe_auto_snapshot_in(
    dir: &Path,
    apps: &[InstalledApp],
    config: &crate::config::AlmariConfig,
    now_unix: u64,
) -> Option<PathBuf> {
    if !config.auto_snapshot_enabled {
        return None;
    }
    if !auto_snapshot_due_in(dir, config.auto_snapshot_interval_days, now_unix) {
        return None;
    }
    save_snapshot_to_dir_at(dir, apps, Some("auto"), now_unix).ok()
}

/// Create an automatic snapshot in the default directory when due.
pub fn maybe_auto_snapshot(
    apps: &[InstalledApp],
    config: &crate::config::AlmariConfig,
) -> Option<PathBuf> {
    maybe_auto_snapshot_in(&snapshot_dir(), apps, config, crate::state::now_unix())
}

/// Plain-text rendering of a diff for CLI/TUI output.
pub fn format_diff(diff: &SnapshotDiff, baseline: &str, current: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("Diff: {baseline} → {current}\n"));
    if diff.is_empty() {
        out.push_str("No changes.\n");
        return out;
    }
    out.push_str(&format!(
        "{} added · {} removed · {} upgraded\n",
        diff.added.len(),
        diff.removed.len(),
        diff.upgraded.len()
    ));
    if !diff.added.is_empty() {
        out.push_str("\n+ Added:\n");
        for entry in &diff.added {
            out.push_str(&format!(
                "  + {} ({}){}\n",
                entry.name,
                entry.uid,
                entry
                    .version
                    .as_deref()
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default()
            ));
        }
    }
    if !diff.removed.is_empty() {
        out.push_str("\n− Removed:\n");
        for entry in &diff.removed {
            out.push_str(&format!(
                "  − {} ({}){}\n",
                entry.name,
                entry.uid,
                entry
                    .version
                    .as_deref()
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default()
            ));
        }
    }
    if !diff.upgraded.is_empty() {
        out.push_str("\n↑ Upgraded:\n");
        for entry in &diff.upgraded {
            out.push_str(&format!(
                "  ↑ {} ({}) {} → {}\n",
                entry.name,
                entry.uid,
                entry.from_version.as_deref().unwrap_or("?"),
                entry.to_version.as_deref().unwrap_or("?")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppType, InstalledApp, SourceKind};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-snapshot-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_apps() -> Vec<InstalledApp> {
        vec![
            InstalledApp::new(SourceKind::Dnf, "bat", "bat")
                .with_version("0.26.1")
                .with_app_type(AppType::Cli),
            InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox")
                .with_version("133.0")
                .with_app_type(AppType::Gui),
        ]
    }

    #[test]
    fn filename_format_and_label_sanitization() {
        // 2026-12-31 12:34:56 UTC
        assert_eq!(timestamp_prefix(1_798_720_496), "2026-12-31_12-34-56");
        assert_eq!(date_prefix(1_798_720_496), "2026-12-31");
        assert_eq!(sanitize_label("  my baseline!  ").as_deref(), Some("my-baseline"));
        assert_eq!(sanitize_label("!!!"), None);
        assert_eq!(timestamp_prefix(0), "1970-01-01_00-00-00");
    }

    #[test]
    fn save_list_resolve_and_roundtrip() {
        let dir = temp_dir("save");
        let apps = sample_apps();
        let ts = 1_798_720_496;
        let path1 = save_snapshot_to_dir_at(&dir, &apps, None, ts).unwrap();
        assert_eq!(path1.file_name().unwrap().to_str().unwrap(), "2026-12-31_12-34-56.json");
        let path2 = save_snapshot_to_dir_at(&dir, &apps, Some("baseline"), ts + 60).unwrap();
        assert_eq!(path2.file_name().unwrap().to_str().unwrap(), "2026-12-31_baseline.json");

        let listed = list_snapshots_in(&dir);
        assert_eq!(listed.len(), 2);
        // Newest first.
        assert_eq!(listed[0].file_name, "2026-12-31_baseline.json");
        let loaded = load_snapshot(&listed[0].path).unwrap();
        assert_eq!(loaded.label.as_deref(), Some("baseline"));
        assert_eq!(loaded.apps.len(), 2);
        assert_eq!(loaded.apps[0].uid, "dnf:bat");

        // Resolution by None/latest, filename, stem and label.
        assert_eq!(resolve_snapshot_in(&dir, None).unwrap().file_name, "2026-12-31_baseline.json");
        assert_eq!(resolve_snapshot_in(&dir, Some("latest")).unwrap().file_name, "2026-12-31_baseline.json");
        assert_eq!(
            resolve_snapshot_in(&dir, Some("2026-12-31_12-34-56")).unwrap().file_name,
            "2026-12-31_12-34-56.json"
        );
        assert_eq!(
            resolve_snapshot_in(&dir, Some("baseline")).unwrap().file_name,
            "2026-12-31_baseline.json"
        );
        assert!(resolve_snapshot_in(&dir, Some("missing")).is_err());

        // Colliding label gets a numeric suffix instead of overwriting.
        let path3 = save_snapshot_to_dir_at(&dir, &apps, Some("baseline"), ts + 60).unwrap();
        assert_eq!(path3.file_name().unwrap().to_str().unwrap(), "2026-12-31_baseline-2.json");

        // Corrupt files are skipped during listing.
        fs::write(dir.join("broken.json"), "not json").unwrap();
        assert_eq!(list_snapshots_in(&dir).len(), 3);

        let empty = temp_dir("empty");
        assert!(resolve_snapshot_in(&empty, Some("latest")).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&empty);
    }

    #[test]
    fn diff_reports_added_removed_and_upgraded() {
        let old_apps = vec![
            InstalledApp::new(SourceKind::Dnf, "bat", "bat").with_version("0.26.1"),
            InstalledApp::new(SourceKind::Dnf, "ripgrep", "ripgrep").with_version("14.1.0"),
            InstalledApp::new(SourceKind::Flatpak, "org.example.Gone", "Gone").with_version("1.0"),
        ];
        let new_apps = vec![
            InstalledApp::new(SourceKind::Dnf, "bat", "bat").with_version("0.27.0"),
            InstalledApp::new(SourceKind::Dnf, "ripgrep", "ripgrep").with_version("14.1.0"),
            InstalledApp::new(SourceKind::Flatpak, "org.example.New", "New").with_version("2.0"),
        ];
        let old = Snapshot::from_apps(&old_apps, Some("old".into()), 100);
        let new = Snapshot::from_apps(&new_apps, Some("new".into()), 200);
        let diff = diff_snapshots(&old, &new);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].uid, "flatpak:org.example.New");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].uid, "flatpak:org.example.Gone");
        assert_eq!(diff.upgraded.len(), 1);
        assert_eq!(diff.upgraded[0].uid, "dnf:bat");
        assert_eq!(diff.upgraded[0].from_version.as_deref(), Some("0.26.1"));
        assert_eq!(diff.upgraded[0].to_version.as_deref(), Some("0.27.0"));
        assert_eq!(diff.total_changes(), 3);

        let text = format_diff(&diff, "old", "current");
        assert!(text.contains("+ Added:"));
        assert!(text.contains("− Removed:"));
        assert!(text.contains("↑ Upgraded:"));
        assert!(text.contains("0.26.1 → 0.27.0"));

        // Identical snapshots produce an empty diff.
        let same = diff_snapshot_against_current(&old, &old_apps);
        assert!(same.is_empty());
        assert!(format_diff(&same, "a", "b").contains("No changes"));
    }

    #[test]
    fn auto_snapshot_respects_enabled_flag_and_interval() {
        let dir = temp_dir("auto");
        let apps = sample_apps();
        let mut config = crate::config::AlmariConfig::default();
        config.auto_snapshot_interval_days = 7;
        let now = 1_798_720_496;
        assert!(maybe_auto_snapshot_in(&dir, &apps, &config, now).is_some());
        assert!(!auto_snapshot_due_in(&dir, 7, now + 86_400));
        assert!(auto_snapshot_due_in(&dir, 7, now + 7 * 86_400));
        // Not due now, so no new snapshot.
        assert!(maybe_auto_snapshot_in(&dir, &apps, &config, now + 86_400).is_none());
        config.auto_snapshot_enabled = false;
        assert!(maybe_auto_snapshot_in(&dir, &apps, &config, now + 30 * 86_400).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
