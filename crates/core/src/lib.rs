//! Almari core: discovery, deduplication and safe uninstallation of Linux
//! applications across native package managers, universal formats, containers
//! and developer toolchains.
//!
//! Public entry points:
//!
//! * [`scan_all`] / [`scan_with`] — run every available provider in parallel,
//!   deduplicate the union, and return a [`ScanReport`].
//! * [`deduplicate`] — run the four-stage merge pipeline over raw records.
//! * [`build_uninstall_plan`] / [`execute_uninstall`] — dry-run-first safe
//!   removal with protected-package gating and post-removal verification.

pub mod cache;
pub mod changelog;
pub mod config;
pub mod data_paths;
pub mod dedupe;
pub mod desktop;
pub mod exec;
pub mod export;
pub mod filter;
pub mod guide;
pub mod model;
pub mod paths;
pub mod providers;
pub mod self_update;
pub mod snapshot;
pub mod state;
pub mod uninstall;
pub mod update;

pub use changelog::{current_version, format_for_version, format_latest, latest_release, ReleaseNotes};
pub use config::{load_config, save_config, AlmariConfig};
pub use dedupe::{deduplicate, normalize_match_key, OwnershipIndex};
pub use export::{export_inventory, ExportFormat};
pub use filter::{sort_apps, Filter, SortKey};
pub use guide::{GuideStep, GUIDE_STEPS};
pub use model::{
    shell_join, size_to_bytes, AppType, InstalledApp, SourceKind, SourceTone, UninstallImpact,
    UninstallPlan, UninstallResult, UpdateInfo,
};
pub use self_update::{
    apply_self_update, check_self_update, detect_install_method, InstallMethod, SelfUpdateError,
    SelfUpdateOutcome, SelfUpdateStatus,
};
pub use snapshot::{
    diff_snapshot_against_current, diff_snapshots, list_snapshots, resolve_snapshot,
    save_snapshot, Snapshot, SnapshotDiff, SnapshotEntry,
};
pub use state::{load_state, save_state, AlmariState, LaunchAction};
pub use uninstall::{
    build_uninstall_plan, execute_uninstall, execute_uninstall_with_options,
};
pub use update::{
    build_update_all_plan, build_update_plan, check_all_updates, execute_update,
    execute_update_all, UpdateAllPlan, UpdateCheckReport, UpdateGroup, UpdatePlan, UpdateResult,
};

use crate::exec::{CommandRunner, SystemRunner};
use crate::providers::ProviderReport;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Result of one inventory scan: deduplicated applications, per-provider
/// status, total wall time, and whether the data came from the cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub apps: Vec<InstalledApp>,
    pub providers: Vec<ProviderReport>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_cache: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Scan every available provider using the system runner and deduplicate.
pub fn scan_all() -> ScanReport {
    scan_with(Arc::new(SystemRunner))
}

/// Scan with an injected [`CommandRunner`] (tests, embedding).
///
/// Providers whose `is_available()` is false are skipped. Available providers
/// run concurrently through rayon; one failing provider never prevents the
/// others from reporting. After discovery, the raw records are merged by the
/// four-stage deduplication pipeline using the host's XDG desktop entries as
/// metadata.
pub fn scan_with(runner: Arc<dyn CommandRunner>) -> ScanReport {
    let started = Instant::now();
    let entries = providers::all_providers_with_runner(runner.clone());

    let results: Vec<(ProviderReport, Vec<InstalledApp>)> = entries
        .par_iter()
        .map(|entry| {
            let provider_started = Instant::now();
            let name = entry.provider.name().to_string();
            if !entry.provider.is_available() {
                return (
                    ProviderReport {
                        name,
                        source: entry.source,
                        available: false,
                        app_count: 0,
                        duration_ms: provider_started.elapsed().as_millis() as u64,
                        error: None,
                    },
                    Vec::new(),
                );
            }
            match entry.provider.scan() {
                Ok(apps) => {
                    let app_count = apps.len();
                    (
                        ProviderReport {
                            name,
                            source: entry.source,
                            available: true,
                            app_count,
                            duration_ms: provider_started.elapsed().as_millis() as u64,
                            error: None,
                        },
                        apps,
                    )
                }
                Err(err) => (
                    ProviderReport {
                        name,
                        source: entry.source,
                        available: true,
                        app_count: 0,
                        duration_ms: provider_started.elapsed().as_millis() as u64,
                        error: Some(err.to_string()),
                    },
                    Vec::new(),
                ),
            }
        })
        .collect();

    let mut reports = Vec::with_capacity(results.len());
    let mut raw_apps = Vec::new();
    for (report, apps) in results {
        reports.push(report);
        raw_apps.extend(apps);
    }

    let desktop_entries = desktop::scan_desktop_entries();
    let apps = deduplicate(raw_apps, &desktop_entries, runner.as_ref());
    let duration_ms = started.elapsed().as_millis() as u64;

    ScanReport {
        apps,
        providers: reports,
        duration_ms,
        from_cache: false,
    }
}

/// Scan with an optional snapshot cache of `max_age`.
///
/// A fresh cached snapshot is returned immediately (`from_cache = true`);
/// otherwise a live scan runs and, when every available provider succeeded,
/// its result is saved for subsequent calls.
pub fn scan_with_cache(runner: Arc<dyn CommandRunner>, max_age: Duration) -> ScanReport {
    scan_with_cache_at(runner, max_age, &cache::snapshot_path())
}

fn scan_with_cache_at(
    runner: Arc<dyn CommandRunner>,
    max_age: Duration,
    snapshot_path: &std::path::Path,
) -> ScanReport {
    if let Some((apps, providers)) =
        cache::load_snapshot_with_providers_at(snapshot_path, max_age)
    {
        return ScanReport {
            apps,
            providers,
            duration_ms: 0,
            from_cache: true,
        };
    }
    let report = scan_with(runner);
    if report.providers.iter().all(|provider| provider.error.is_none()) {
        let _ = cache::save_snapshot_report_at(snapshot_path, &report.apps, &report.providers);
    }
    report
}

/// Convenience wrapper around [`scan_with_cache`] using the system runner.
pub fn scan_cached(max_age: Duration) -> ScanReport {
    scan_with_cache(Arc::new(SystemRunner), max_age)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CommandOutput, ExecError};

    /// Runner that reports "not found" for every program so providers fail
    /// fast; used only to assert report shapes without touching the host's
    /// package managers.
    struct EmptyRunner;

    impl CommandRunner for EmptyRunner {
        fn run(
            &self,
            argv: &[String],
            _timeout: Duration,
        ) -> Result<CommandOutput, ExecError> {
            Err(ExecError::NotFound {
                program: argv.first().cloned().unwrap_or_default(),
            })
        }
    }

    #[test]
    fn scan_with_reports_every_registered_provider_once() {
        let report = scan_with(Arc::new(EmptyRunner));
        assert_eq!(report.providers.len(), SourceKind::ALL.len());
        assert!(!report.from_cache);
        let mut seen = std::collections::HashSet::new();
        for provider in &report.providers {
            assert!(seen.insert(provider.source), "duplicate provider for {:?}", provider.source);
            if !provider.available {
                assert_eq!(provider.app_count, 0);
            }
        }
        // Desktop provider availability depends on the host having XDG dirs;
        // not asserted here to keep the test host-independent.
    }

    #[test]
    fn cache_hit_preserves_apps_and_provider_reports() {
        let dir = std::env::temp_dir().join(format!(
            "almari-lib-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inventory.json");

        let apps = vec![
            InstalledApp::new(SourceKind::Dnf, "demo", "demo").with_version("1.0"),
            InstalledApp::new(SourceKind::Flatpak, "org.example.Demo", "Demo")
                .with_size("10 MB"),
        ];
        let providers = vec![ProviderReport {
            name: "DNF".to_string(),
            source: SourceKind::Dnf,
            available: true,
            app_count: 2,
            duration_ms: 7,
            error: None,
        }];
        cache::save_snapshot_report_at(&path, &apps, &providers).unwrap();

        // A cached hit must not invoke the runner at all and must return the
        // stored provider diagnostics.
        let report = scan_with_cache_at(
            Arc::new(EmptyRunner),
            Duration::from_secs(60),
            &path,
        );
        assert!(report.from_cache);
        assert_eq!(report.apps, apps);
        assert_eq!(report.apps[1].size.as_deref(), Some("10 MB"));
        assert_eq!(report.providers.len(), 1);
        assert_eq!(report.providers[0].source, SourceKind::Dnf);
        assert_eq!(report.providers[0].app_count, 2);
        assert_eq!(report.duration_ms, 0);

        // Zero max-age never hits the stale snapshot.
        std::thread::sleep(Duration::from_millis(20));
        assert!(cache::load_snapshot_with_providers_at(&path, Duration::ZERO).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
