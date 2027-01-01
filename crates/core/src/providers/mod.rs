//! Package-ecosystem providers.
//!
//! Every provider implements [`AppSource`] and normalizes its discovery output
//! into the canonical [`InstalledApp`] model. All commands go through a
//! [`CommandRunner`] so parsers can be tested with fixtures and no provider
//! ever invokes a shell.

pub mod apk;
pub mod appimage;
pub mod apt;
pub mod desktop;
pub mod dev_cli;
pub mod distrobox;
pub mod dnf;
pub mod flatpak;
pub mod local_bin;
pub mod nix;
pub mod pacman;
pub mod snap;
pub mod zypper;

use crate::exec::{CommandOutput, CommandRunner, ExecError, SystemRunner, DEFAULT_TIMEOUT};
use crate::model::{InstalledApp, SourceKind, UpdateInfo};
use std::collections::HashMap;
use std::time::Duration;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error, Clone)]
pub enum ProviderError {
    #[error("{provider}: {message}")]
    Command { provider: String, message: String },
    #[error("{provider}: program `{program}` was not found")]
    NotFound { provider: String, program: String },
    #[error("{provider}: command timed out after {seconds}s")]
    Timeout { provider: String, seconds: u64 },
    #[error("{provider}: invalid output: {message}")]
    Parse { provider: String, message: String },
    #[error("{provider}: {message}")]
    Io { provider: String, message: String },
    #[error("{provider}: {message}")]
    Unavailable { provider: String, message: String },
}

impl ProviderError {
    pub fn command(provider: &str, output: &CommandOutput) -> Self {
        ProviderError::Command {
            provider: provider.to_string(),
            message: output.error_summary(),
        }
    }

    pub fn from_exec(provider: &str, error: ExecError) -> Self {
        match error {
            ExecError::NotFound { program } => ProviderError::NotFound {
                provider: provider.to_string(),
                program,
            },
            ExecError::Timeout { seconds, .. } => ProviderError::Timeout {
                provider: provider.to_string(),
                seconds,
            },
            other => ProviderError::Command {
                provider: provider.to_string(),
                message: other.to_string(),
            },
        }
    }

    /// True when the provider's underlying program is missing from the host.
    pub fn is_missing_program(&self) -> bool {
        matches!(self, ProviderError::NotFound { .. })
    }

    pub fn parse(provider: &str, message: impl Into<String>) -> Self {
        ProviderError::Parse {
            provider: provider.to_string(),
            message: message.into(),
        }
    }

    pub fn io(provider: &str, error: impl std::fmt::Display) -> Self {
        ProviderError::Io {
            provider: provider.to_string(),
            message: error.to_string(),
        }
    }

    pub fn unavailable(provider: &str, message: impl Into<String>) -> Self {
        ProviderError::Unavailable {
            provider: provider.to_string(),
            message: message.into(),
        }
    }
}

/// The core provider interface. Providers that are not present on the host
/// return `false` from [`is_available`](AppSource::is_available) and are
/// skipped by the parallel scanner.
pub trait AppSource: Send + Sync {
    /// Human-readable provider identifier.
    fn name(&self) -> &'static str;

    /// Returns true if the tool binary or database exists on this host.
    fn is_available(&self) -> bool;

    /// Queries currently installed user-facing applications. Must not include
    /// transitive dependencies or installation history.
    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError>;

    /// Read-only check for available updates, keyed by canonical UID or raw
    /// provider package ID. Providers without an update mechanism return an
    /// empty map (graceful).
    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        Ok(HashMap::new())
    }
}

/// Strict timeout for read-only update checks.
pub const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// A provider together with the source kind used for reporting and errors.
pub struct ProviderEntry {
    pub source: SourceKind,
    pub provider: Box<dyn AppSource>,
}

/// Per-provider status emitted by a scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderReport {
    pub name: String,
    pub source: SourceKind,
    pub available: bool,
    pub app_count: usize,
    pub duration_ms: u64,
    pub error: Option<String>,
}

/// Build all registered providers backed by the system runner.
pub fn all_providers() -> Vec<ProviderEntry> {
    all_providers_with_runner(Arc::new(SystemRunner))
}

/// Build all registered providers using an injected runner (used by tests).
pub fn all_providers_with_runner(runner: Arc<dyn CommandRunner>) -> Vec<ProviderEntry> {
    macro_rules! entry {
        ($source:expr, $ty:ty) => {
            ProviderEntry {
                source: $source,
                provider: Box::new(<$ty>::with_runner(runner.clone())),
            }
        };
    }
    vec![
        entry!(SourceKind::DesktopOnly, desktop::DesktopProvider),
        entry!(SourceKind::Dnf, dnf::DnfProvider),
        entry!(SourceKind::Apt, apt::AptProvider),
        entry!(SourceKind::Pacman, pacman::PacmanProvider),
        entry!(SourceKind::Zypper, zypper::ZypperProvider),
        entry!(SourceKind::Apk, apk::ApkProvider),
        entry!(SourceKind::Flatpak, flatpak::FlatpakProvider),
        entry!(SourceKind::Snap, snap::SnapProvider),
        entry!(SourceKind::Nix, nix::NixProvider),
        entry!(SourceKind::Distrobox, distrobox::DistroboxProvider),
        entry!(SourceKind::AppImage, appimage::AppImageProvider),
        entry!(SourceKind::Cargo, dev_cli::CargoProvider),
        entry!(SourceKind::Pipx, dev_cli::PipxProvider),
        entry!(SourceKind::Npm, dev_cli::NpmProvider),
        entry!(SourceKind::Homebrew, dev_cli::HomebrewProvider),
        entry!(SourceKind::Mise, dev_cli::MiseProvider),
        entry!(SourceKind::LocalBin, local_bin::LocalBinProvider),
    ]
}

/// Build the single provider responsible for `source`, backed by `runner`.
/// Used by post-removal verification so only the owning provider is queried.
pub fn provider_entry_for(
    source: SourceKind,
    runner: Arc<dyn CommandRunner>,
) -> Option<ProviderEntry> {
    all_providers_with_runner(runner)
        .into_iter()
        .find(|entry| entry.source == source)
}

/// Run a read-only update check command with the strict 15s timeout.
pub(crate) fn run_update_check(
    runner: &dyn CommandRunner,
    provider: &str,
    argv: &[String],
) -> Result<CommandOutput, ProviderError> {
    runner
        .run(argv, UPDATE_CHECK_TIMEOUT)
        .map_err(|err| ProviderError::from_exec(provider, err))
}

/// Run a provider command, converting transport errors into [`ProviderError`].
pub(crate) fn run(
    runner: &dyn CommandRunner,
    provider: &str,
    argv: &[String],
) -> Result<CommandOutput, ProviderError> {
    runner
        .run(argv, DEFAULT_TIMEOUT)
        .map_err(|err| ProviderError::from_exec(provider, err))
}

/// Run a provider command and require a zero exit status.
pub(crate) fn run_checked(
    runner: &dyn CommandRunner,
    provider: &str,
    argv: &[String],
) -> Result<CommandOutput, ProviderError> {
    let output = run(runner, provider, argv)?;
    if output.success {
        Ok(output)
    } else {
        Err(ProviderError::command(provider, &output))
    }
}

/// Run a provider command, accepting any output stream as long as stdout is
/// non-empty (package managers often return non-zero for partial warnings).
pub(crate) fn run_capture_stdout(
    runner: &dyn CommandRunner,
    provider: &str,
    argv: &[String],
) -> Result<CommandOutput, ProviderError> {
    let output = run(runner, provider, argv)?;
    if output.stdout.trim().is_empty() && !output.success {
        return Err(ProviderError::command(provider, &output));
    }
    Ok(output)
}

/// Strip ANSI CSI escape sequences (defensive against colored tool output).
pub(crate) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_sequences() {
        assert_eq!(strip_ansi("\x1b[1;32mfoo\x1b[0m"), "foo");
        assert_eq!(strip_ansi("plain"), "plain");
    }
}
