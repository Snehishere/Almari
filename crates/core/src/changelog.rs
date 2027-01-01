//! Embedded, offline release notes for the "What's New" dialog and
//! `almari changelog`.

use serde::Serialize;

/// One release's structured notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReleaseNotes {
    pub version: &'static str,
    pub date: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub highlights: &'static [&'static str],
}

/// Embedded releases, newest first.
pub const RELEASES: &[ReleaseNotes] = &[
    ReleaseNotes {
        version: "0.3.0",
        date: "2027-01-01",
        title: "What's New in Almari v0.3.0",
        summary: "mise support, AppImage detection, a redesigned TUI and unified source colors.",
        highlights: &[
            "New mise provider for globally configured developer tools with scan, uninstall, updates and reinstall scripts",
            "AppImage detection now scans Gear Lever, AppImageLauncher, Downloads and custom appimage_dirs, reads .desktop Exec entries, deduplicates by path and reports file size",
            "Redesigned TUI with a rounded three-pane layout, top bar updates pill, always-visible search, context-aware keycap footer and narrow Details modal",
            "TUI polish: GUI-matched source colors, primary-provider-only source column, wide Unicode width handling, scrollable modals and wrapped footers",
            "GUI refinements: compact controls and separate Copy Uninstall Command and Copy Update Command actions",
            "Dependency refresh: sha2 0.11 compatibility and updated GitHub Actions",
        ],
    },
    ReleaseNotes {
        version: "0.2.0",
        date: "2026-12-31",
        title: "What's New in Almari v0.2.0",
        summary: "Updates, pinning, snapshots, smarter cleanup and a built-in guide.",
        highlights: &[
            "Per-provider update checking with one-click single updates and a grouped Update All action",
            "Pin apps to skip them during Update All, plus safe opt-in background auto-updates",
            "Almari self-updater with SHA-256 verification and package-manager upgrade commands",
            "Offline What's New release notes and a 4-step Quick Guide in the CLI, TUI and GUI",
            "High-accuracy uninstall previews with reverse dependencies and opt-in leftover data cleanup (moved to Trash)",
            "Full inventory export as JSON, CSV, Markdown or a reinstall shell script",
            "Point-in-time Snapshots and Diff (+ Added, − Removed, ↑ Upgraded)",
            "Smart filtering and sorting: updates, pinned, orphaned/broken, size and install date",
            "Distrobox container awareness with in-container update actions",
            "Orphaned .desktop files and broken ~/.local/bin symlinks detected and cleaned up via Trash",
        ],
    },
    ReleaseNotes {
        version: "0.1.0",
        date: "2026-12-28",
        title: "Almari v0.1.0",
        summary: "Initial release: one unified inventory of installed Linux applications.",
        highlights: &[
            "Unified discovery across 16 providers: DNF, APT, Pacman, Zypper, APK, Nix, Flatpak, Snap, AppImage, Distrobox, Cargo, pipx, npm, Homebrew, ~/.local/bin and desktop entries",
            "Deduplication merging desktop entries with their owning packages",
            "Dry-run-first safe uninstall planner with protected system package gating and post-removal verification",
            "GTK4 + Libadwaita desktop app, interactive TUI and scriptable CLI",
        ],
    },
];

/// The running Almari version.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Newest embedded release.
pub fn latest_release() -> &'static ReleaseNotes {
    &RELEASES[0]
}

/// Find release notes for a version string (tolerates a leading `v`).
pub fn release_for(version: &str) -> Option<&'static ReleaseNotes> {
    let normalized = version.trim().trim_start_matches('v');
    RELEASES.iter().find(|release| release.version == normalized)
}

/// Title used for the current version's What's New view.
pub fn whats_new_title(version: &str) -> String {
    let normalized = version.trim().trim_start_matches('v');
    match release_for(normalized) {
        Some(release) => release.title.to_string(),
        None => format!("What's New in Almari v{normalized}"),
    }
}

/// Render one release as clean plain text for CLI/TUI output.
pub fn format_release(release: &ReleaseNotes) -> String {
    let mut out = String::new();
    out.push_str(&format!("{}\n", release.title));
    out.push_str(&format!("Released {} — {}\n\n", release.date, release.summary));
    for highlight in release.highlights {
        out.push_str(&format!("  • {highlight}\n"));
    }
    out
}

/// Render the latest release's notes.
pub fn format_latest() -> String {
    format_release(latest_release())
}

/// Render every embedded release, newest first.
pub fn format_all() -> String {
    RELEASES
        .iter()
        .map(format_release)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Render the "What's New" notes for `version`, falling back to the latest
/// embedded release when the running version has no dedicated entry.
pub fn format_for_version(version: &str) -> String {
    match release_for(version) {
        Some(release) => format_release(release),
        None => format_latest(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_release_notes_cover_current_version_and_history() {
        let current = current_version();
        assert_eq!(current, "0.3.0");
        assert!(release_for(current).is_some(), "missing release notes for {current}");
        assert_eq!(latest_release().version, "0.3.0");
        let notes = release_for("0.3.0").unwrap();
        assert_eq!(notes.version, "0.3.0");
        assert!(notes.title.contains("What's New in Almari v0.3.0"));
        assert!(notes.highlights.iter().any(|line| line.contains("mise")));
        let previous = release_for("0.2.0").unwrap();
        assert_eq!(previous.version, "0.2.0");
        assert!(previous.title.contains("What's New in Almari v0.2.0"));
        assert!(previous.highlights.iter().any(|line| line.contains("Snapshot")));
        assert!(previous.highlights.iter().any(|line| line.contains("self-updater")));
        assert!(release_for("v0.3.0").is_some());
        assert!(release_for("v0.2.0").is_some());
        assert!(release_for("0.1.0").is_some());
    }

    #[test]
    fn formatting_includes_title_and_every_highlight() {
        let text = format_release(latest_release());
        assert!(text.contains("What's New in Almari"));
        assert!(text.contains("Released 2027-01-01"));
        for highlight in latest_release().highlights {
            assert!(text.contains(highlight));
        }
        assert_eq!(whats_new_title("v0.3.0"), latest_release().title);
        assert_eq!(whats_new_title("9.9.9"), "What's New in Almari v9.9.9");
        assert!(format_all().contains("Almari v0.1.0"));
        assert!(format_all().contains("What's New in Almari v0.2.0"));
    }
}
