//! Safe uninstallation: dry-run preview, risk analysis, protected-package
//! gating, execution, and post-removal verification.
//!
//! Every destructive action goes through [`build_uninstall_plan`] first. The
//! plan runs the provider's uninstall simulation (when the ecosystem supports
//! one), parses the packages that would be removed, and flags risks:
//!
//! * more than three additional packages would be removed,
//! * the target (or one of its dependencies in the preview) is a protected
//!   system component — those require the user to type the package id,
//! * no dry-run preview exists for the ecosystem.
//!
//! [`execute_uninstall`] refuses protected plans unless the typed confirmation
//! matches, executes the exact `argv` vector directly (never a shell), detects
//! Polkit dismissal, and re-queries only the owning provider afterwards to
//! verify the application is really gone.

use crate::data_paths::detect_leftover_paths;
use crate::exec::{CommandRunner, DRY_RUN_TIMEOUT, UNINSTALL_TIMEOUT};
use crate::model::{
    shell_join, InstalledApp, SourceKind, UninstallImpact, UninstallPlan, UninstallResult,
};
use std::path::PathBuf;
use crate::providers::{self, apk, apt, dnf, pacman, zypper};
use std::sync::Arc;

/// Core system identifiers that must never be removed without an explicit
/// typed confirmation, even when the user clicked "Uninstall".
const PROTECTED_EXACT: &[&str] = &[
    "systemd",
    "systemd-sysv",
    "sudo",
    "pkexec",
    "polkit",
    "polkitd",
    "gnome-shell",
    "gnome-session",
    "gdm",
    "gdm3",
    "sddm",
    "lightdm",
    "greetd",
    "plasmashell",
    "plasma-desktop",
    "plasma-workspace",
    "kwin",
    "kwin_wayland",
    "ksmserver",
    "networkmanager",
    "pipewire",
    "wireplumber",
    "dbus",
    "dbus-broker",
    "dbus-daemon",
    "bash",
    "coreutils",
    "glibc",
    "libc6",
    "libc-bin",
    "base-files",
    "base-passwd",
    "filesystem",
    "kernel",
    "linux",
    "linux-default",
    "initramfs-tools",
    "util-linux",
    "shadow-utils",
    "grub",
    "grub2-common",
    "dnf",
    "dnf5",
    "rpm",
    "apt",
    "dpkg",
    "apt-get",
    "pacman",
    "zypper",
    "apk",
    "flatpak",
    "snapd",
    "snap",
    "nix",
    "xorg",
    "xorg-x11-server",
    "xorg-server",
    "xwayland",
    "wayland",
    "mutter",
    "gnome-settings-daemon",
];

/// Prefixes for packages that are part of the core system, display stack,
/// package-management stack, or kernel.
const PROTECTED_PREFIXES: &[&str] = &[
    "systemd-",
    "gnome-shell-",
    "gnome-session-",
    "linux-image",
    "linux-modules",
    "linux-vmlinuz",
    "linux-firmware",
    "linux-headers",
    "kernel-",
    "xorg-x11-server",
    "xorg-server",
    "dbus-",
    "polkit-",
    "pipewire-",
    "wireplumber-",
    "networkmanager-",
    "glibc-",
    "filesystem-",
    "shadow-utils-",
    "util-linux-",
    "pam-",
    "selinux-policy",
    "rpm-",
    "dnf-",
    "dpkg-",
    "apt-",
    "grub",
    "shim-",
    "mutter-",
    "initramfs-",
];

/// Protected desktop-shell *extensions* are cosmetic, not critical; allow them
/// even though their package ids share the `gnome-shell-` prefix.
const PROTECTED_PREFIX_EXCEPTIONS: &[&str] = &["gnome-shell-extension"];

/// Returns the matched protected identifier when `identifier` (a package id or
/// display name) belongs to the protected system blocklist.
pub fn protected_reason(identifier: &str) -> Option<&'static str> {
    let lower = identifier.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(exact) = PROTECTED_EXACT.iter().find(|name| **name == lower) {
        return Some(exact);
    }
    if PROTECTED_PREFIX_EXCEPTIONS
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return None;
    }
    PROTECTED_PREFIXES
        .iter()
        .find(|prefix| lower.starts_with(**prefix))
        .copied()
}

/// True when the application's primary source can serve an uninstall preview.
pub fn supports_dry_run(source: SourceKind) -> bool {
    matches!(
        source,
        SourceKind::Dnf
            | SourceKind::Apt
            | SourceKind::Pacman
            | SourceKind::Zypper
            | SourceKind::Apk
    )
}

/// Parse the package names from a dry-run preview for `source`.
pub fn parse_preview(source: SourceKind, output: &str) -> Vec<String> {
    match source {
        SourceKind::Dnf => dnf::parse_dnf_removals(output),
        SourceKind::Apt => apt::parse_apt_get_sim(output),
        SourceKind::Pacman => pacman::parse_pacman_print(output),
        SourceKind::Zypper => zypper::parse_zypper_remove_sim(output),
        SourceKind::Apk => apk::parse_apk_del_sim(output),
        _ => Vec::new(),
    }
}

/// Candidate dry-run commands for an application, most preferred first.
///
/// The provider-supplied `dry_run_cmd` comes first. Driver fallbacks cover
/// environments where the primary simulation cannot run unprivileged:
/// `dnf remove --assumeno` on dnf5. Pacman's `--print` only lists package
/// names when `--print-format %n` is supplied (plain `--print` prints file
/// paths), so it has no separate fallback.
pub fn dry_run_candidates(app: &InstalledApp) -> Vec<Vec<String>> {
    let source = app.primary_source();
    let id = app.id.clone();
    let mut candidates: Vec<Vec<String>> = Vec::new();
    if let Some(cmd) = &app.dry_run_cmd {
        if !cmd.is_empty() {
            candidates.push(cmd.clone());
        }
    }

    match source {
        SourceKind::Dnf => {
            let program = candidates
                .first()
                .and_then(|cmd| cmd.first())
                .cloned()
                .unwrap_or_else(|| "dnf".to_string());
            if candidates.is_empty() {
                push_candidate(&mut candidates, vec![
                    program.clone(),
                    "remove".into(),
                    "--setopt=tsflags=test".into(),
                    id.clone(),
                ]);
            }
            push_candidate(&mut candidates, vec![program, "remove".into(), "--assumeno".into(), id]);
        }
        SourceKind::Pacman => {
            if candidates.is_empty() {
                push_candidate(&mut candidates, vec![
                    "pacman".into(),
                    "-Rns".into(),
                    "--print".into(),
                    "--print-format".into(),
                    "%n".into(),
                    id.clone(),
                ]);
            }
        }
        SourceKind::Apt => {
            if candidates.is_empty() {
                push_candidate(&mut candidates, vec!["apt-get".into(), "remove".into(), "-s".into(), id]);
            }
        }
        SourceKind::Zypper => {
            if candidates.is_empty() {
                push_candidate(&mut candidates, vec![
                    "zypper".into(),
                    "--non-interactive".into(),
                    "remove".into(),
                    "--dry-run".into(),
                    id,
                ]);
            }
        }
        SourceKind::Apk => {
            if candidates.is_empty() {
                push_candidate(&mut candidates, vec!["apk".into(), "del".into(), "-s".into(), id]);
            }
        }
        _ => {}
    }
    candidates
}

fn push_candidate(candidates: &mut Vec<Vec<String>>, candidate: Vec<String>) {
    if !candidates.contains(&candidate) {
        candidates.push(candidate);
    }
}

/// Simulate `app`'s removal and analyze the risks. This never modifies the
/// system: it only runs read-only preview commands through `runner`.
pub fn build_uninstall_plan(app: &InstalledApp, runner: &dyn CommandRunner) -> UninstallPlan {
    let source = app.primary_source();
    let can_uninstall = app.can_uninstall();
    let blocked_reason = if can_uninstall {
        None
    } else {
        Some(match source {
            SourceKind::DesktopOnly => {
                "Standalone desktop entries have no package owning them, so Almari cannot uninstall this application.".to_string()
            }
            _ => format!(
                "Almari has no uninstall command for {} ({}).",
                app.name,
                source.label()
            ),
        })
    };

    let target_protected = protected_reason(&app.id).or_else(|| protected_reason(&app.name));

    let mut dry_run_argv: Option<Vec<String>> = None;
    let mut dry_run_succeeded = false;
    let mut dry_run_exit_code: Option<i32> = None;
    let mut dry_run_output = String::new();
    let mut would_remove: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    let candidates = if can_uninstall {
        dry_run_candidates(app)
    } else {
        Vec::new()
    };

    for candidate in &candidates {
        match runner.run(candidate, DRY_RUN_TIMEOUT) {
            Ok(output) => {
                let combined = output.combined();
                let removals = parse_preview(source, &combined);
                // `dnf remove --assumeno` prints a complete transaction preview
                // and then aborts the transaction with a non-zero exit code.
                let assumeno_preview = source == SourceKind::Dnf
                    && candidate.iter().any(|arg| arg == "--assumeno")
                    && !removals.is_empty();
                if dry_run_argv.is_none() {
                    dry_run_argv = Some(candidate.clone());
                }
                dry_run_output = combined;
                dry_run_exit_code = output.exit_code;
                if output.success || assumeno_preview {
                    dry_run_argv = Some(candidate.clone());
                    dry_run_succeeded = true;
                    would_remove = removals;
                    break;
                }
                failures.push(format!("`{}`: {}", shell_join(candidate), output.error_summary()));
            }
            Err(err) => {
                failures.push(format!("`{}`: {err}", shell_join(candidate)));
                if dry_run_output.is_empty() {
                    dry_run_output = err.to_string();
                }
            }
        }
    }

    let additional_package_count = would_remove
        .iter()
        .filter(|name| !name.eq_ignore_ascii_case(&app.id))
        .count();

    let mut warnings: Vec<String> = Vec::new();
    let mut protected = false;
    let mut typed_confirmation: Option<String> = None;
    let mut protected_description: Option<String> = None;

    if let Some(matched) = target_protected {
        protected = true;
        typed_confirmation = Some(app.id.clone());
        warnings.push(format!(
            "`{}` is a protected system component ({}). Removing it can break the system or desktop session.",
            app.id, matched
        ));
        protected_description = Some(format!(
            "`{}` matches protected system component `{matched}`",
            app.id
        ));
    }

    // Any protected package scheduled for removal by the preview (even as a
    // dependency of a harmless-looking target) raises the protection level.
    let protected_dependencies: Vec<(&str, &'static str)> = would_remove
        .iter()
        .filter(|name| !name.eq_ignore_ascii_case(&app.id))
        .filter_map(|name| protected_reason(name).map(|reason| (name.as_str(), reason)))
        .collect();
    if !protected_dependencies.is_empty() {
        let names: Vec<&str> = protected_dependencies.iter().map(|(n, _)| *n).collect();
        protected = true;
        typed_confirmation = Some(app.id.clone());
        warnings.push(format!(
            "The preview also removes protected system package(s): {}.",
            names.join(", ")
        ));
        if protected_description.is_none() {
            protected_description = Some(format!(
                "Removing `{}` would also remove protected system package(s): {}",
                app.id,
                names.join(", ")
            ));
        }
    }

    if additional_package_count > 3 {
        warnings.push(format!(
            "Removing `{}` would also remove {} additional packages ({} packages total).",
            app.id,
            additional_package_count,
            would_remove.len()
        ));
    }

    let uninstall_program = app
        .uninstall_cmd
        .first()
        .map(String::as_str)
        .unwrap_or("");
    let uses_trash = matches!(uninstall_program, "trash-put" | "gio" | "rm");

    if can_uninstall && source == SourceKind::Distrobox && uses_trash {
        warnings.push(format!(
            "`{}` is an exported Distrobox launcher/wrapper, not the application inside the container. Uninstalling only removes this launcher/wrapper (moves it to the trash); the app inside the container and the container itself remain installed.",
            app.id
        ));
    }
    if can_uninstall && crate::paths::trash_falls_back_to_rm(&app.uninstall_cmd) {
        warnings.push(format!(
            "No trash tool (`trash-put` or `gio`) was found, so `{}` will permanently delete the file(s) instead of moving them to the trash.",
            shell_join(&app.uninstall_cmd)
        ));
    }
    if can_uninstall && source == SourceKind::AppImage {
        let desktop_note = if app.desktop_file.is_some() {
            " Its desktop launcher is removed with it."
        } else {
            ""
        };
        warnings.push(format!(
            "AppImages are single user files outside any package database; uninstalling only removes the AppImage file `{}` (moved to the trash when available).{desktop_note}",
            app.exec_path.as_deref().unwrap_or(&app.id)
        ));
    }
    if can_uninstall && source == SourceKind::LocalBin {
        warnings.push(format!(
            "Local binaries are unmanaged files in the user's bin directory; uninstalling only removes `{}` (moved to the trash when available).",
            app.exec_path.as_deref().unwrap_or(&app.id)
        ));
    }

    if can_uninstall && !supports_dry_run(source) {
        warnings.push(format!(
            "No dry-run preview is available for {}; review the exact command before continuing.",
            source.label()
        ));
    } else if can_uninstall && !dry_run_succeeded {
        if !failures.is_empty() {
            warnings.push(format!(
                "Dry-run preview could not be generated ({}). Review the exact command before continuing.",
                failures.join("; ")
            ));
        } else {
            warnings.push(format!(
                "Dry-run preview is unavailable for {}; review the exact command before continuing.",
                source.label()
            ));
        }
    }

    let leftover_data_paths = detect_leftover_paths(app);
    let additional_packages_removed: Vec<String> = would_remove
        .iter()
        .filter(|name| !name.eq_ignore_ascii_case(&app.id))
        .cloned()
        .collect();
    let impact = UninstallImpact {
        target_uid: app.uid.clone(),
        command: app.uninstall_cmd.clone(),
        additional_packages_removed,
        leftover_data_paths,
        warnings: warnings.clone(),
        requires_typed_confirmation: protected,
    };

    UninstallPlan {
        uid: app.uid.clone(),
        name: app.name.clone(),
        id: app.id.clone(),
        source,
        argv: app.uninstall_cmd.clone(),
        dry_run_argv,
        dry_run_succeeded,
        dry_run_exit_code,
        dry_run_output,
        would_remove,
        additional_package_count,
        preview_available: dry_run_succeeded,
        warnings,
        protected,
        protected_reason: protected_description,
        typed_confirmation,
        can_uninstall,
        blocked_reason,
        impact,
    }
}

/// True when a failed command looks like the user dismissed Polkit
/// authentication (`pkexec` exits 126 for dismissal and 127 when not
/// authorized; some tools also mention dismissal on stderr).
fn looks_cancelled(exit_code: Option<i32>, stderr: &str) -> bool {
    if matches!(exit_code, Some(126) | Some(127)) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("request dismissed")
        || lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("dismissed")
        || lower.contains("not authorized")
        || lower.contains("not authorised")
}

/// Execute the uninstall plan after confirmation.
///
/// For protected plans, `typed_confirmation` must equal the plan's
/// `typed_confirmation` (the package id). A missing or different value
/// cancels the operation without running anything.
pub fn execute_uninstall(
    app: &InstalledApp,
    plan: &UninstallPlan,
    typed_confirmation: Option<&str>,
    runner: Arc<dyn CommandRunner>,
) -> UninstallResult {
    execute_uninstall_with_options(app, plan, typed_confirmation, runner, false)
}

/// Execute an uninstall plan with optional opt-in cleanup of leftover user
/// data/config directories. Leftover paths are only ever touched when
/// `purge_data` is `true` (the CLI `--purge-data` flag or the unchecked-by-
/// default GUI/TUI toggle) and only after the application removal itself
/// succeeded. Paths are moved to Trash whenever possible.
pub fn execute_uninstall_with_options(
    app: &InstalledApp,
    plan: &UninstallPlan,
    typed_confirmation: Option<&str>,
    runner: Arc<dyn CommandRunner>,
    purge_data: bool,
) -> UninstallResult {
    let mut result = UninstallResult {
        uid: app.uid.clone(),
        success: false,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        verified_removed: None,
        verification_note: None,
        cancelled: false,
        purged_paths: Vec::new(),
        purge_note: None,
    };

    if plan.uid != app.uid {
        result.cancelled = true;
        result.stderr = "the uninstall plan does not belong to this application".to_string();
        result.verification_note = Some("plan mismatch; nothing was executed".to_string());
        return result;
    }
    if !plan.can_uninstall || plan.argv.is_empty() {
        result.cancelled = true;
        result.stderr = plan
            .blocked_reason
            .clone()
            .unwrap_or_else(|| "Almari has no uninstall command for this application".to_string());
        result.verification_note = Some("blocked; nothing was executed".to_string());
        return result;
    }
    if plan.protected {
        let expected = plan.typed_confirmation.as_deref().unwrap_or(app.id.as_str());
        let provided = typed_confirmation.map(str::trim).unwrap_or("");
        if provided != expected {
            result.cancelled = true;
            result.stderr = format!(
                "protected package requires typing `{expected}` to confirm; nothing was executed"
            );
            result.verification_note = Some("confirmation missing or incorrect; nothing was executed".to_string());
            return result;
        }
    }

    match runner.run(&plan.argv, UNINSTALL_TIMEOUT) {
        Ok(output) => {
            let success = output.success;
            let exit_code = output.exit_code;
            let summary = output.error_summary();
            let cancelled = !success && looks_cancelled(exit_code, &output.stderr);
            result.exit_code = exit_code;
            result.stdout = output.stdout;
            result.stderr = output.stderr;
            if success {
                result.success = true;
                let (verified, note) = verify_removed(app, Arc::clone(&runner));
                result.verified_removed = verified;
                result.verification_note = note;
            } else if cancelled {
                result.cancelled = true;
                result.verification_note =
                    Some("authorization was cancelled or refused; nothing was changed".to_string());
            } else {
                result.verification_note = Some(format!("uninstall command failed: {summary}"));
            }
        }
        Err(err) => {
            if matches!(err, crate::exec::ExecError::NotFound { .. }) {
                result.cancelled = true;
                result.verification_note =
                    Some("the uninstall program was not found; nothing was changed".to_string());
            } else {
                result.verification_note = Some(format!("uninstall command could not run: {err}"));
            }
            result.stderr = err.to_string();
        }
    }

    if purge_data && result.success {
        let (purged, note) = purge_leftover_paths(&plan.impact.leftover_data_paths, runner);
        result.purged_paths = purged;
        result.purge_note = note;
    }
    result
}

/// Move existing leftover user data/config paths to Trash (or permanently
/// delete only when no trash tool exists, with an explicit note). Refuses to
/// touch root or the user's home directory.
fn purge_leftover_paths(
    paths: &[PathBuf],
    runner: Arc<dyn CommandRunner>,
) -> (Vec<PathBuf>, Option<String>) {
    let home = crate::paths::home_dir();
    let safe_paths: Vec<PathBuf> = paths
        .iter()
        .filter(|path| {
            path.is_absolute()
                && *path != &PathBuf::from("/")
                && *path != &home
                && path.symlink_metadata().is_ok()
        })
        .cloned()
        .collect();
    if safe_paths.is_empty() {
        return (
            Vec::new(),
            Some("no existing leftover user data paths were found to purge".to_string()),
        );
    }
    let target_strings: Vec<String> = safe_paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let argv = crate::paths::trash_argv(&target_strings);
    if argv.is_empty() {
        return (Vec::new(), Some("no trash command was available".to_string()));
    }
    let permanent = crate::paths::trash_falls_back_to_rm(&argv);
    match runner.run(&argv, UNINSTALL_TIMEOUT) {
        Ok(output) if output.success => {
            let note = if permanent {
                Some(format!(
                    "No trash tool (`trash-put` or `gio`) was found; permanently deleted {} leftover path(s): {}",
                    safe_paths.len(),
                    target_strings.join(", ")
                ))
            } else {
                Some(format!(
                    "Moved {} leftover user data path(s) to Trash: {}",
                    safe_paths.len(),
                    target_strings.join(", ")
                ))
            };
            (safe_paths, note)
        }
        Ok(output) => (
            Vec::new(),
            Some(format!(
                "Failed to move leftover data to Trash (`{}`): {}",
                shell_join(&argv),
                output.error_summary()
            )),
        ),
        Err(err) => (
            Vec::new(),
            Some(format!(
                "Could not move leftover data to Trash (`{}`): {err}",
                shell_join(&argv)
            )),
        ),
    }
}

/// Re-query **only** the provider that owns `app` and check whether the
/// application is still present.
fn verify_removed(
    app: &InstalledApp,
    runner: Arc<dyn CommandRunner>,
) -> (Option<bool>, Option<String>) {
    let source = app.primary_source();
    let Some(entry) = providers::provider_entry_for(source, runner) else {
        return (
            None,
            Some(format!(
                "no provider is registered for {}; removal was not verified",
                source.label()
            )),
        );
    };
    match entry.provider.scan() {
        Ok(remaining) => {
            // Match on the stable UID only: the same package or Flatpak app
            // ID can exist in another scope (for example Flatpak system and
            // user installations) and removing one must not be reported as a
            // failure just because the other scope is still listed.
            let still_present = remaining.iter().any(|candidate| candidate.uid == app.uid);
            if still_present {
                (
                    Some(false),
                    Some(format!(
                        "{} still lists `{}` after the uninstall command finished",
                        entry.provider.name(),
                        app.id
                    )),
                )
            } else {
                (
                    Some(true),
                    Some(format!(
                        "{} no longer lists `{}`",
                        entry.provider.name(),
                        app.id
                    )),
                )
            }
        }
        Err(err) if err.is_missing_program() => (
            None,
            Some(format!(
                "{} is not available for verification; removal was not verified",
                entry.provider.name()
            )),
        ),
        Err(err) => (
            None,
            Some(format!(
                "verification scan with {} failed: {err}",
                entry.provider.name()
            )),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CommandOutput, ExecError};
    use crate::model::AppType;
    use std::sync::Mutex;
    use std::time::Duration;

    type Handler = Box<dyn Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync>;

    struct MockRunner {
        handler: Handler,
        calls: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl MockRunner {
        fn new(
            handler: impl Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync + 'static,
        ) -> (Arc<Self>, Arc<Mutex<Vec<Vec<String>>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let runner = Arc::new(Self {
                handler: Box::new(handler),
                calls: calls.clone(),
            });
            (runner, calls)
        }
    }

    impl CommandRunner for MockRunner {
        fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, ExecError> {
            self.calls.lock().unwrap().push(argv.to_vec());
            (self.handler)(argv)
        }
    }

    fn output(argv: &[String], success: bool, code: i32, stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            exit_code: Some(code),
            success,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        }
    }

    #[test]
    fn protected_blocklist_matches_core_components() {
        assert_eq!(protected_reason("systemd"), Some("systemd"));
        assert_eq!(protected_reason("gnome-shell"), Some("gnome-shell"));
        assert_eq!(protected_reason("GNOME-Shell"), Some("gnome-shell"));
        assert_eq!(protected_reason("systemd-oomd"), Some("systemd-"));
        assert_eq!(protected_reason("linux-image-generic"), Some("linux-image"));
        assert_eq!(protected_reason("sudo"), Some("sudo"));
        assert_eq!(protected_reason("gnome-shell-extension-dash-to-dock"), None);
        assert_eq!(protected_reason("firefox"), None);
        assert_eq!(protected_reason("org.mozilla.firefox"), None);
        assert_eq!(protected_reason("signal-desktop"), None);
        assert_eq!(protected_reason(""), None);
        assert_eq!(protected_reason("System Monitor"), None);
    }

    #[test]
    fn apt_preview_parses_removals_and_warns_for_many_additional_packages() {
        let sim = "\
Reading package lists...
The following packages will be REMOVED:
  firefox libfoo libbar libbaz libqux
Remv libqux [1.0]
Remv libfoo [1.0]
Remv libbar [1.0]
Remv firefox [128.0]
Remv libbaz [1.0]
";
        let (runner, calls) = MockRunner::new(move |argv| {
            assert_eq!(
                argv,
                &vec!["apt-get", "remove", "-s", "firefox"]
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            );
            Ok(output(argv, true, 0, sim, ""))
        });
        let app = InstalledApp::new(SourceKind::Apt, "firefox", "firefox")
            .with_app_type(AppType::Gui)
            .with_uninstall(vec!["pkexec".into(), "apt-get".into(), "remove".into(), "-y".into(), "firefox".into()])
            .with_dry_run(Some(vec!["apt-get".into(), "remove".into(), "-s".into(), "firefox".into()]));

        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.can_uninstall);
        assert!(plan.preview_available);
        assert!(plan.dry_run_succeeded);
        assert_eq!(plan.dry_run_exit_code, Some(0));
        assert_eq!(plan.would_remove, vec!["libqux", "libfoo", "libbar", "firefox", "libbaz"]);
        assert_eq!(plan.additional_package_count, 4);
        assert!(!plan.protected);
        assert!(!plan.warnings.is_empty());
        assert!(
            plan.warnings.iter().any(|w| w.contains("4 additional packages")),
            "warnings: {:?}",
            plan.warnings
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(plan.shell_command(), "pkexec apt-get remove -y firefox");
    }

    #[test]
    fn dnf_falls_back_to_assumeno_when_tsflags_dry_run_is_not_allowed() {
        let assumeno_stdout = "\
Package Arch   Version          Repository      Size
Removing:
 bat         x86_64 0:0.26.1-4.fc45  fedora       5.3 MiB
Removing unused dependencies:
 libgit2_1.9 x86_64 0:1.9.8-1.fc45   updates      1.4 MiB
 libssh2     x86_64 0:1.11.1-10.fc45 fedora     334.6 KiB

Transaction Summary:
 Removing:           3 packages

Operation aborted by the user.
";
        let (runner, calls) = MockRunner::new(move |argv| {
            if argv.iter().any(|arg| arg == "--setopt=tsflags=test") {
                Ok(output(
                    argv,
                    false,
                    1,
                    "",
                    "This command has to be run with superuser privileges.",
                ))
            } else if argv.iter().any(|arg| arg == "--assumeno") {
                // dnf aborts the transaction but still prints the full preview.
                Ok(output(argv, false, 1, assumeno_stdout, ""))
            } else {
                panic!("unexpected command: {argv:?}");
            }
        });
        let app = InstalledApp::new(SourceKind::Dnf, "bat", "bat")
            .with_uninstall(vec!["pkexec".into(), "dnf".into(), "remove".into(), "-y".into(), "bat".into()])
            .with_dry_run(Some(vec!["dnf".into(), "remove".into(), "--setopt=tsflags=test".into(), "bat".into()]));

        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.dry_run_succeeded);
        assert!(plan.preview_available);
        assert_eq!(
            plan.dry_run_argv.as_ref().unwrap(),
            &vec!["dnf", "remove", "--assumeno", "bat"]
        );
        assert_eq!(plan.dry_run_exit_code, Some(1));
        assert_eq!(plan.would_remove, vec!["bat", "libgit2_1.9", "libssh2"]);
        assert_eq!(plan.additional_package_count, 2);
        assert!(!plan.protected);
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn protected_dependency_in_preview_escalates_to_typed_confirmation() {
        let sim = "\
Removing:
 desktop-tool x86_64 1.0 fedora 1 MiB
 systemd      x86_64 255 fedora 10 MiB

Transaction Summary:
";
        let (runner, _) = MockRunner::new(move |argv| {
            if argv.iter().any(|arg| arg == "--assumeno") {
                Ok(output(argv, false, 1, sim, ""))
            } else {
                Ok(output(argv, false, 1, "", "root required"))
            }
        });
        let app = InstalledApp::new(SourceKind::Dnf, "desktop-tool", "Desktop Tool")
            .with_uninstall(vec!["pkexec".into(), "dnf".into(), "remove".into(), "-y".into(), "desktop-tool".into()])
            .with_dry_run(Some(vec!["dnf".into(), "remove".into(), "--setopt=tsflags=test".into(), "desktop-tool".into()]));
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.protected);
        assert!(plan.typed_confirmation.as_deref() == Some("desktop-tool"));
        assert!(plan.warnings.iter().any(|w| w.contains("protected system package(s): systemd")));
        assert!(plan.protected_reason.as_deref().unwrap().contains("systemd"));
    }

    #[test]
    fn flatpak_has_no_dry_run_and_adds_a_warning() {
        let (runner, calls) = MockRunner::new(|_| panic!("no command should be executed"));
        let app = InstalledApp::new(SourceKind::Flatpak, "org.mozilla.firefox", "Firefox")
            .with_app_type(AppType::Gui)
            .with_uninstall(vec![
                "flatpak".into(),
                "uninstall".into(),
                "-y".into(),
                "--user".into(),
                "org.mozilla.firefox".into(),
            ]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.can_uninstall);
        assert!(!plan.dry_run_succeeded);
        assert!(!plan.preview_available);
        assert!(plan.dry_run_argv.is_none());
        assert!(plan.dry_run_output.is_empty());
        assert_eq!(plan.additional_package_count, 0);
        assert!(!plan.protected);
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("No dry-run preview is available for Flatpak")));
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn standalone_desktop_entry_is_blocked() {
        let (runner, _) = MockRunner::new(|_| panic!("no command should be executed"));
        let app = InstalledApp::new(SourceKind::DesktopOnly, "orphan", "Orphan App");
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(!plan.can_uninstall);
        assert!(plan.is_blocked());
        assert!(plan.blocked_reason.as_deref().unwrap().contains("desktop entries"));
        let result = execute_uninstall(&app, &plan, None, runner.clone());
        assert!(!result.success);
        assert!(result.cancelled);
        assert_eq!(result.verified_removed, None);
    }

    #[test]
    fn verification_reports_missing_provider_program_as_unavailable() {
        let (runner, calls) = MockRunner::new(|argv| {
            let program = argv.first().cloned().unwrap_or_default();
            Err(ExecError::NotFound { program })
        });
        let app = InstalledApp::new(SourceKind::Dnf, "bash", "Bash");
        let (verified, note) = verify_removed(&app, runner);
        assert_eq!(verified, None);
        assert_eq!(
            note.as_deref(),
            Some("DNF / RPM is not available for verification; removal was not verified")
        );
        let recorded = calls.lock().unwrap().clone();
        let programs: Vec<&str> = recorded
            .iter()
            .filter_map(|argv| argv.first().map(String::as_str))
            .collect();
        assert_eq!(programs, ["dnf", "dnf5", "rpm-ostree"]);
    }

    #[test]
    fn protected_execution_requires_exact_typed_confirmation_and_verifies() {
        let (runner, calls) = MockRunner::new(|argv| {
            let program = argv.first().map(String::as_str).unwrap_or("");
            if program == "pkexec" {
                Ok(output(argv, true, 0, "Removed bash\n", ""))
            } else if program == "dnf" {
                // Verification scan: no user-installed packages remain.
                Ok(output(argv, true, 0, "", ""))
            } else {
                panic!("unexpected program: {program}");
            }
        });
        let app = InstalledApp::new(SourceKind::Dnf, "bash", "Bash")
            .with_uninstall(vec!["pkexec".into(), "dnf".into(), "remove".into(), "-y".into(), "bash".into()]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.protected);
        assert_eq!(plan.typed_confirmation.as_deref(), Some("bash"));
        // Ignore the planning-stage dry-run probes from here on.
        calls.lock().unwrap().clear();

        // Missing confirmation → cancelled, nothing executed.
        let missing = execute_uninstall(&app, &plan, None, runner.clone());
        assert!(missing.cancelled);
        assert!(!missing.success);
        assert!(calls.lock().unwrap().is_empty());

        // Wrong confirmation → cancelled, nothing executed.
        let wrong = execute_uninstall(&app, &plan, Some("bashful"), runner.clone());
        assert!(wrong.cancelled);
        assert!(!wrong.success);
        assert!(calls.lock().unwrap().is_empty());

        // Exact typed id → command executes, then only the owning provider is
        // re-queried for verification.
        let ok = execute_uninstall(&app, &plan, Some("bash"), runner.clone());
        assert!(ok.success, "result: {ok:?}");
        assert!(!ok.cancelled);
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.verified_removed, Some(true));
        assert!(ok.verification_note.as_deref().unwrap().contains("no longer lists"));
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2, "uninstall + one verification query: {recorded:?}");
        assert_eq!(recorded[0][0], "pkexec");
        assert_eq!(recorded[1][0], "dnf");
        assert_eq!(recorded[1][1], "repoquery");
    }

    #[test]
    fn failed_and_cancelled_commands_are_reported_without_false_verification() {
        let (runner, calls) = MockRunner::new(|argv| {
            if argv.first().map(String::as_str) == Some("pkexec") {
                Ok(output(argv, false, 126, "", "Error executing command as another user: Request dismissed"))
            } else {
                panic!("verification must not run after a failed/cancelled command");
            }
        });
        let app = InstalledApp::new(SourceKind::Flatpak, "org.example.App", "Example")
            .with_uninstall(vec!["pkexec".into(), "flatpak".into(), "uninstall".into(), "org.example.App".into()]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        let result = execute_uninstall(&app, &plan, None, runner.clone());
        assert!(!result.success);
        assert!(result.cancelled);
        assert_eq!(result.exit_code, Some(126));
        assert_eq!(result.verified_removed, None);
        assert!(result.verification_note.as_deref().unwrap().contains("cancelled"));
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn verification_reports_still_present_when_provider_keeps_listing_the_app() {
        let (runner, _) = MockRunner::new(|argv| {
            if argv.first().map(String::as_str) == Some("pkexec") {
                Ok(output(argv, true, 0, "Successfully uninstalled\n", ""))
            } else if argv.first().map(String::as_str) == Some("cargo") {
                // Cargo provider scan: `cargo install --list` still lists it.
                Ok(output(argv, true, 0, "demo v0.1.0:\n    demo\n", ""))
            } else {
                panic!("unexpected command: {argv:?}");
            }
        });
        let app = InstalledApp::new(SourceKind::Cargo, "demo", "demo")
            .with_uninstall(vec!["cargo".into(), "uninstall".into(), "demo".into()]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        let result = execute_uninstall(&app, &plan, None, runner.clone());
        assert!(result.success);
        assert_eq!(result.verified_removed, Some(false));
        assert!(result.verification_note.as_deref().unwrap().contains("still lists"));
    }

    #[test]
    fn distrobox_export_removal_warns_that_only_the_launcher_is_removed() {
        let (runner, calls) = MockRunner::new(|_| panic!("no command should be executed"));
        let app = InstalledApp::new(SourceKind::Distrobox, "demo-cli", "demo-cli")
            .with_origin("distrobox: ubuntu-dev")
            .with_uninstall(vec![
                "gio".into(),
                "trash".into(),
                "/home/user/.local/bin/demo-cli".into(),
            ]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.can_uninstall);
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("exported Distrobox launcher/wrapper") && w.contains("remain installed")));
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("No dry-run preview is available for Distrobox")));
        // No trash fallback warning: `gio` is a real trash implementation.
        assert!(!plan.warnings.iter().any(|w| w.contains("permanently delete")));
        assert!(calls.lock().unwrap().is_empty());

        // A Distrobox *container* record is not flagged as an export.
        let container = InstalledApp::new(SourceKind::Distrobox, "ubuntu-dev", "ubuntu-dev")
            .with_app_type(AppType::Container)
            .with_uninstall(vec!["distrobox".into(), "rm".into(), "-f".into(), "ubuntu-dev".into()]);
        let plan = build_uninstall_plan(&container, runner.as_ref());
        assert!(!plan.warnings.iter().any(|w| w.contains("launcher/wrapper")));
    }

    #[test]
    fn trash_fallback_warns_about_permanent_deletion() {
        let (runner, _) = MockRunner::new(|_| panic!("no command should be executed"));
        let app = InstalledApp::new(SourceKind::LocalBin, "mytool", "mytool")
            .with_exec_path("/home/user/.local/bin/mytool")
            .with_uninstall(vec![
                "rm".into(),
                "--".into(),
                "/home/user/.local/bin/mytool".into(),
            ]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("No trash tool") && w.contains("permanently delete") && w.contains("rm -- /home/user/.local/bin/mytool")));
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("Local binaries are unmanaged files")));
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("No dry-run preview is available for Local bin")));

        let appimage = InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo")
            .with_exec_path("/home/user/Applications/Demo.AppImage")
            .with_uninstall(vec![
                "trash-put".into(),
                "/home/user/Applications/Demo.AppImage".into(),
            ]);
        let plan = build_uninstall_plan(&appimage, runner.as_ref());
        assert!(plan.warnings.iter().any(|w| w.contains("AppImages are single user files")));
        assert!(!plan.warnings.iter().any(|w| w.contains("No trash tool")));
    }

    #[test]
    fn zypper_dry_run_is_non_interactive_and_parses_preview() {
        let sim = include_str!("../tests/fixtures/zypper_remove_sim.txt");
        let (runner, calls) = MockRunner::new(move |argv| {
            assert_eq!(argv.first().map(String::as_str), Some("zypper"));
            assert!(
                argv.iter().any(|a| a == "--non-interactive"),
                "zypper dry-run must be non-interactive: {argv:?}"
            );
            Ok(output(argv, true, 0, sim, ""))
        });
        // No provider-supplied dry_run_cmd: exercise the driver fallback.
        let app = InstalledApp::new(SourceKind::Zypper, "firefox", "firefox")
            .with_uninstall(vec![
                "pkexec".into(),
                "zypper".into(),
                "remove".into(),
                "-y".into(),
                "firefox".into(),
            ]);
        let candidates = dry_run_candidates(&app);
        assert_eq!(
            candidates,
            vec![vec![
                "zypper".to_string(),
                "--non-interactive".to_string(),
                "remove".to_string(),
                "--dry-run".to_string(),
                "firefox".to_string(),
            ]]
        );
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert!(plan.dry_run_succeeded, "plan: {plan:?}");
        assert_eq!(plan.would_remove, vec!["firefox", "libfoo", "libbar"]);
        assert_eq!(plan.additional_package_count, 2);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn pacman_preview_only_uses_name_format() {
        let app = InstalledApp::new(SourceKind::Pacman, "firefox", "firefox")
            .with_uninstall(vec![
                "pkexec".into(),
                "pacman".into(),
                "-Rns".into(),
                "--noconfirm".into(),
                "firefox".into(),
            ]);
        let candidates = dry_run_candidates(&app);
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0],
            vec!["pacman", "-Rns", "--print", "--print-format", "%n", "firefox"]
        );
    }

    #[test]
    fn impact_populates_additional_packages_and_requires_typed_confirmation() {
        let sim = "Removing:\n firefox x86_64 1 fedora 1 MiB\n libfoo x86_64 1 fedora 1 MiB\n\nTransaction Summary:\n";
        let (runner, _) = MockRunner::new(move |argv| {
            if argv.iter().any(|arg| arg == "--assumeno") {
                Ok(output(argv, false, 1, sim, ""))
            } else {
                Ok(output(argv, false, 1, "", "root required"))
            }
        });
        let app = InstalledApp::new(SourceKind::Dnf, "firefox", "Firefox")
            .with_uninstall(vec!["pkexec".into(), "dnf".into(), "remove".into(), "-y".into(), "firefox".into()]);
        let plan = build_uninstall_plan(&app, runner.as_ref());
        assert_eq!(plan.impact.target_uid, "dnf:firefox");
        assert_eq!(plan.impact.additional_packages_removed, vec!["libfoo"]);
        assert_eq!(plan.additional_packages_removed(), vec!["libfoo"]);
        assert!(!plan.impact.requires_typed_confirmation);
        assert_eq!(plan.impact.command, plan.argv);
        // JSON impact includes all structured fields.
        let json = serde_json::to_value(&plan.impact).unwrap();
        assert_eq!(json["additional_packages_removed"][0], "libfoo");
        assert!(json["leftover_data_paths"].is_array());
        assert!(json["warnings"].is_array());

        let protected_app = InstalledApp::new(SourceKind::Dnf, "bash", "Bash")
            .with_uninstall(vec!["pkexec".into(), "dnf".into(), "remove".into(), "-y".into(), "bash".into()]);
        let plan = build_uninstall_plan(&protected_app, runner.as_ref());
        assert!(plan.impact.requires_typed_confirmation);
    }

    #[test]
    fn purge_data_is_opt_in_and_trashes_leftover_paths_only_after_success() {
        let root = std::env::temp_dir().join(format!(
            "almari-purge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let data_dir = root.join("config/demo-app");
        std::fs::create_dir_all(&data_dir).unwrap();

        let (runner, calls) = MockRunner::new(|argv| {
            let program = argv.first().map(String::as_str).unwrap_or("");
            if program == "pkexec" {
                Ok(output(argv, true, 0, "removed\n", ""))
            } else if program == "flatpak" {
                // Verification scan: app is gone.
                Ok(output(argv, true, 0, "", ""))
            } else {
                // Trash helper call.
                Ok(output(argv, true, 0, "", ""))
            }
        });
        let app = InstalledApp::new(SourceKind::Flatpak, "demo-app", "Demo App")
            .with_uninstall(vec!["pkexec".into(), "flatpak".into(), "uninstall".into(), "-y".into(), "demo-app".into()]);
        let mut plan = build_uninstall_plan(&app, runner.as_ref());
        plan.impact.leftover_data_paths = vec![data_dir.clone()];

        // Default: leftover data is never touched.
        let result = execute_uninstall(&app, &plan, None, runner.clone());
        assert!(result.success);
        assert!(result.purged_paths.is_empty());
        assert!(result.purge_note.is_none());
        assert_eq!(calls.lock().unwrap().len(), 2, "uninstall + verification only");

        // Opt-in purge runs the trash command for the leftover path.
        calls.lock().unwrap().clear();
        let result = execute_uninstall_with_options(&app, &plan, None, runner.clone(), true);
        assert!(result.success);
        assert_eq!(result.purged_paths, vec![data_dir.clone()]);
        assert!(result.purge_note.as_deref().unwrap().contains("demo-app"));
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3);
        assert!(recorded[2].iter().any(|arg| arg.contains("demo-app")));

        // Failed uninstall must not purge data.
        let (fail_runner, fail_calls) = MockRunner::new(|argv| Ok(output(argv, false, 1, "", "boom")));
        let result = execute_uninstall_with_options(&app, &plan, None, fail_runner, true);
        assert!(!result.success);
        assert!(result.purged_paths.is_empty());
        // Only the failed uninstall ran; leftover data was not touched.
        assert_eq!(fail_calls.lock().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }
}
