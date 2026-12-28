//! Optional short-lived inventory snapshot cache in `$XDG_CACHE_HOME/almari`.
//!
//! Scanning spawns a handful of package-manager queries; that is cheap, but a
//! snapshot lets the CLI/TUI show an instant list with `--cache <seconds>`.
//! Snapshots are best-effort: every failure silently falls back to a live
//! scan. Writes are atomic (temp file + rename) so concurrent readers never see
//! a torn JSON document.

use crate::model::InstalledApp;
use crate::providers::ProviderReport;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Version of the on-disk snapshot schema.
pub const SCHEMA_VERSION: u32 = 2;

/// On-disk snapshot document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InventorySnapshot {
    pub schema_version: u32,
    /// Unix timestamp (seconds) when the snapshot was written.
    pub generated_at_unix: u64,
    pub apps: Vec<InstalledApp>,
    /// Per-provider diagnostics captured with the snapshot so cached scans
    /// (CLI `--source`, TUI/GUI provider counts) still know which providers
    /// were available and how many raw records each contributed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderReport>,
}

/// Default snapshot path: `$XDG_CACHE_HOME/almari/inventory.json`.
pub fn snapshot_path() -> PathBuf {
    crate::paths::cache_dir().join("inventory.json")
}

/// Write `apps` atomically to `path`, creating parent directories.
pub fn save_snapshot_at(path: &Path, apps: &[InstalledApp]) -> io::Result<()> {
    save_snapshot_report_at(path, apps, &[])
}

/// Write `apps` plus the per-provider scan reports atomically to `path`,
/// creating parent directories.
pub fn save_snapshot_report_at(
    path: &Path,
    apps: &[InstalledApp],
    providers: &[ProviderReport],
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let snapshot = InventorySnapshot {
        schema_version: SCHEMA_VERSION,
        generated_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        apps: apps.to_vec(),
        providers: providers.to_vec(),
    };
    let json = serde_json::to_vec(&snapshot).map_err(io::Error::other)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("inventory.json");
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    fs::write(&tmp, &json)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// Save to the default cache path (best-effort helper for callers).
pub fn save_snapshot(apps: &[InstalledApp]) -> io::Result<PathBuf> {
    let path = snapshot_path();
    save_snapshot_at(&path, apps)?;
    Ok(path)
}

/// Save apps and provider reports to the default cache path.
pub fn save_snapshot_report(
    apps: &[InstalledApp],
    providers: &[ProviderReport],
) -> io::Result<PathBuf> {
    let path = snapshot_path();
    save_snapshot_report_at(&path, apps, providers)?;
    Ok(path)
}

/// Load a snapshot from `path` if it exists, validates, and is not older than
/// `max_age`. Any error or staleness returns `None`.
pub fn load_snapshot_at(path: &Path, max_age: Duration) -> Option<Vec<InstalledApp>> {
    load_snapshot_with_providers_at(path, max_age).map(|(apps, _)| apps)
}

/// Like [`load_snapshot_at`], but also returns the per-provider reports
/// stored with the snapshot (empty for snapshots written without them).
pub fn load_snapshot_with_providers_at(
    path: &Path,
    max_age: Duration,
) -> Option<(Vec<InstalledApp>, Vec<ProviderReport>)> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata.modified().ok()?;
    let age = SystemTime::now().duration_since(modified).unwrap_or(Duration::ZERO);
    if age > max_age {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let snapshot: InventorySnapshot = serde_json::from_slice(&bytes).ok()?;
    if snapshot.schema_version != SCHEMA_VERSION {
        return None;
    }
    // Guard against a file mtime in the future masking stale content.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if snapshot.generated_at_unix > now.saturating_add(60) {
        return None;
    }
    Some((snapshot.apps, snapshot.providers))
}

/// Load from the default cache path (see [`load_snapshot_at`]).
pub fn load_snapshot(max_age: Duration) -> Option<Vec<InstalledApp>> {
    load_snapshot_at(&snapshot_path(), max_age)
}

/// Load from the default cache path including provider reports.
pub fn load_snapshot_with_providers(
    max_age: Duration,
) -> Option<(Vec<InstalledApp>, Vec<ProviderReport>)> {
    load_snapshot_with_providers_at(&snapshot_path(), max_age)
}

/// Remove the cached snapshot if present.
pub fn clear_snapshot() -> io::Result<()> {
    let path = snapshot_path();
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppType, SourceKind};

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-cache-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_apps() -> Vec<InstalledApp> {
        vec![
            InstalledApp::new(SourceKind::Dnf, "bat", "bat")
                .with_app_type(AppType::Cli)
                .with_version("0.26.1"),
            InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox")
                .with_app_type(AppType::Gui)
                .with_version("133.0"),
        ]
    }

    #[test]
    fn roundtrips_atomically_and_respects_max_age() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("nested/inventory.json");
        let apps = sample_apps();
        save_snapshot_at(&path, &apps).unwrap();
        assert!(path.is_file());
        // No temp files left behind.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());

        let loaded = load_snapshot_at(&path, Duration::from_secs(60)).unwrap();
        assert_eq!(loaded, apps);
        // Zero max age: anything older than "now" is stale.
        std::thread::sleep(Duration::from_millis(20));
        assert!(load_snapshot_at(&path, Duration::ZERO).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_corrupt_unknown_schema_and_missing_files() {
        let dir = unique_temp_dir("corrupt");
        let path = dir.join("inventory.json");
        assert!(load_snapshot_at(&path, Duration::from_secs(60)).is_none());
        fs::write(&path, b"not json").unwrap();
        assert!(load_snapshot_at(&path, Duration::from_secs(60)).is_none());

        let wrong_schema = InventorySnapshot {
            schema_version: SCHEMA_VERSION + 1,
            generated_at_unix: 1,
            apps: sample_apps(),
            providers: Vec::new(),
        };
        fs::write(&path, serde_json::to_vec(&wrong_schema).unwrap()).unwrap();
        assert!(load_snapshot_at(&path, Duration::from_secs(60)).is_none());

        let good = InventorySnapshot {
            schema_version: SCHEMA_VERSION,
            generated_at_unix: 1,
            apps: sample_apps(),
            providers: Vec::new(),
        };
        fs::write(&path, serde_json::to_vec(&good).unwrap()).unwrap();
        assert_eq!(
            load_snapshot_at(&path, Duration::from_secs(60)).unwrap(),
            sample_apps()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrips_provider_reports_and_ignores_old_schema() {
        let dir = unique_temp_dir("providers");
        let path = dir.join("inventory.json");
        let reports = vec![
            ProviderReport {
                name: "DNF".to_string(),
                source: SourceKind::Dnf,
                available: true,
                app_count: 1,
                duration_ms: 12,
                error: None,
            },
            ProviderReport {
                name: "Snap".to_string(),
                source: SourceKind::Snap,
                available: false,
                app_count: 0,
                duration_ms: 0,
                error: None,
            },
        ];
        save_snapshot_report_at(&path, &sample_apps(), &reports).unwrap();
        let (apps, loaded_reports) =
            load_snapshot_with_providers_at(&path, Duration::from_secs(60)).unwrap();
        assert_eq!(apps, sample_apps());
        assert_eq!(loaded_reports.len(), 2);
        assert_eq!(loaded_reports[0].name, "DNF");
        assert!(loaded_reports[0].available);
        assert_eq!(loaded_reports[0].app_count, 1);
        assert_eq!(loaded_reports[1].source, SourceKind::Snap);
        assert!(!loaded_reports[1].available);

        // Schema version 1 snapshots (written before provider reports were
        // stored) are rejected rather than misread.
        let old = serde_json::json!({
            "schema_version": 1,
            "generated_at_unix": 1,
            "apps": sample_apps(),
        });
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(load_snapshot_with_providers_at(&path, Duration::from_secs(60)).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
