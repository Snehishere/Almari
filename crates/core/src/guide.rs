//! Built-in onboarding quick guide shared by the CLI, TUI and GUI.
//!
//! The four steps explain the core mental model of Almari: one unified list,
//! safe dry-run uninstalls, updates & pinning, and snapshots/diff/export.

/// One concise onboarding card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideStep {
    pub title: &'static str,
    pub summary: &'static str,
    pub details: &'static [&'static str],
}

/// Exactly four practical onboarding steps.
pub const GUIDE_STEPS: [GuideStep; 4] = [
    GuideStep {
        title: "One Unified List",
        summary: "Every installed app in one place, without dependency clutter.",
        details: &[
            "Almari combines native packages, Flatpak, Snap, AppImages, Distrobox, developer toolchains and ~/.local/bin.",
            "Desktop entries are merged into their owning package so each app appears once.",
            "Source and type badges show where an app came from (for example DNF, Flatpak, Cargo) and whether it is GUI, CLI, Hybrid or a Container.",
        ],
    },
    GuideStep {
        title: "Safe Dry-Run Uninstalls",
        summary: "See the exact command and affected packages before anything changes.",
        details: &[
            "Almari previews reverse dependencies and orphans that would be removed alongside the package.",
            "Native package removal always uses a dry-run first and re-checks only the owning provider afterwards.",
            "Leftover user data/config directories are listed, and are only removed when you explicitly opt in; they are moved to Trash when possible.",
        ],
    },
    GuideStep {
        title: "Updates & Pinning",
        summary: "Check updates per provider, update one app or all at once, and pin what you want left alone.",
        details: &[
            "Update badges show the available version; single updates use the exact provider command with Polkit elevation only for the command that needs it.",
            "Update All groups updates by provider (for example one `dnf upgrade`), and Arch Linux always prefers a full `pacman -Syu`.",
            "Pinned apps are skipped by Update All. Almari can also check for its own updates and verify SHA-256 checksums before swapping user-space binaries.",
        ],
    },
    GuideStep {
        title: "Snapshots, Diff & Export",
        summary: "Track changes over time and rebuild your setup anywhere.",
        details: &[
            "Save point-in-time snapshots and diff the current inventory against any snapshot to see added, removed and upgraded apps.",
            "Export your inventory as JSON, CSV, Markdown, or an executable reinstall shell script grouped by provider.",
            "Orphaned .desktop entries and broken ~/.local/bin symlinks are flagged so you can clean them up safely via Trash.",
        ],
    },
];

/// Plain-text rendering of the full quick guide for `almari guide`.
pub fn guide_text() -> String {
    let mut out = String::from("Almari Quick Guide\n==================\n");
    for (index, step) in GUIDE_STEPS.iter().enumerate() {
        out.push_str(&format!("\n{}. {}\n   {}\n", index + 1, step.title, step.summary));
        for detail in step.details {
            out.push_str(&format!("   • {detail}\n"));
        }
    }
    out.push_str("\nTips: pin apps with `almari pin <uid>`, save a snapshot with `almari snapshot save`, check updates with `almari updates`, and open this guide anytime with `almari guide`.\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_has_four_steps_covering_core_features() {
        assert_eq!(GUIDE_STEPS.len(), 4);
        assert_eq!(GUIDE_STEPS[0].title, "One Unified List");
        assert_eq!(GUIDE_STEPS[1].title, "Safe Dry-Run Uninstalls");
        assert_eq!(GUIDE_STEPS[2].title, "Updates & Pinning");
        assert_eq!(GUIDE_STEPS[3].title, "Snapshots, Diff & Export");
        let text = guide_text();
        for step in &GUIDE_STEPS {
            assert!(text.contains(step.title));
            assert!(text.contains(step.summary));
            for detail in step.details {
                assert!(text.contains(detail));
            }
        }
        assert!(text.contains("Trash"));
        assert!(text.contains("pacman -Syu"));
    }
}
