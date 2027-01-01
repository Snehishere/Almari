//! Almari self-updater: install-method detection, GitHub Releases check,
//! SHA-256 verification, safe archive extraction and atomic user-space binary
//! replacement.
//!
//! System package installs (RPM/Debian/Arch/Homebrew/...) are **never**
//! overwritten directly: the exact package-manager upgrade command is shown
//! instead.

use crate::config::AlmariConfig;
use crate::exec::{find_in_path, CommandOutput, CommandRunner, SystemRunner, DEFAULT_TIMEOUT};
use crate::model::SourceKind;
use crate::paths::{home_dir, xdg_data_home};
use crate::state;
use flate2::read::GzDecoder;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/Snehishere/Almari/releases/latest";
/// Minimum interval between automatic (non-forced) GitHub release checks.
pub const SELF_UPDATE_COOLDOWN_SECS: u64 = 6 * 3600;
const RELEASE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
const DOWNLOAD_MAX_TIME_SECS: u64 = 120;

/// Files that may be extracted from a release archive.
const ARCHIVE_WHITELIST: &[&str] = &[
    "almari",
    "almari-tui",
    "almari-gui",
    "almari.desktop",
    "almari.svg",
];

#[derive(Debug, Error)]
pub enum SelfUpdateError {
    #[error("self-update command failed: {0}")]
    Command(String),
    #[error("could not check GitHub Releases: {0}")]
    Http(String),
    #[error("invalid release metadata: {0}")]
    Parse(String),
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("no SHA-256 checksum found for {0} in SHA256SUMS")]
    ChecksumMissing(String),
    #[error("invalid release archive: {0}")]
    Archive(String),
    #[error("self-update cooldown active; try again in {remaining_secs}s")]
    Cooldown { remaining_secs: u64 },
    #[error("{0}")]
    NotSupported(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// How Almari itself was installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallMethod {
    /// Owned by a system package manager (queried via rpm/dpkg/pacman).
    SystemPackage(SourceKind),
    /// Installed through Homebrew / Linuxbrew.
    Homebrew,
    /// `install.sh` / tarball install in a user-writable directory.
    UserStandalone,
}

impl InstallMethod {
    pub fn label(&self) -> String {
        match self {
            InstallMethod::SystemPackage(source) => format!("system package ({})", source.label()),
            InstallMethod::Homebrew => "Homebrew".to_string(),
            InstallMethod::UserStandalone => "user install (install.sh / tarball)".to_string(),
        }
    }

    /// Exact package-manager upgrade command for non-user-space installs.
    pub fn upgrade_command(&self) -> Option<String> {
        match self {
            InstallMethod::UserStandalone => None,
            InstallMethod::Homebrew => Some("brew upgrade almari".to_string()),
            InstallMethod::SystemPackage(source) => Some(
                match source {
                    SourceKind::Dnf => "sudo dnf upgrade almari",
                    SourceKind::Apt => "sudo apt-get install --only-upgrade almari",
                    SourceKind::Pacman => "yay -S almari-bin",
                    SourceKind::Zypper => "sudo zypper update almari",
                    SourceKind::Apk => "sudo apk upgrade almari",
                    SourceKind::Snap => "sudo snap refresh almari",
                    SourceKind::Flatpak => "flatpak update almari",
                    _ => "sudo dnf upgrade almari",
                }
                .to_string(),
            ),
        }
    }
}

/// Result of comparing the running version with the latest GitHub release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfUpdateStatus {
    pub current_version: String,
    pub latest_version: String,
    pub release_notes: String,
    pub download_url: Option<String>,
    pub checksum_url: Option<String>,
    pub install_method: InstallMethod,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
}

impl SelfUpdateStatus {
    pub fn manual_upgrade_command(&self) -> Option<String> {
        self.install_method.upgrade_command()
    }

    pub fn can_self_apply(&self) -> bool {
        matches!(self.install_method, InstallMethod::UserStandalone)
    }
}

/// Outcome of applying a self-update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelfUpdateOutcome {
    Updated {
        version: String,
        replaced_files: Vec<PathBuf>,
        restart_required: bool,
        message: String,
    },
    ManualCommand {
        command: String,
        message: String,
    },
}

impl SelfUpdateOutcome {
    pub fn message(&self) -> &str {
        match self {
            SelfUpdateOutcome::Updated { message, .. } => message,
            SelfUpdateOutcome::ManualCommand { message, .. } => message,
        }
    }

    pub fn updated(&self) -> bool {
        matches!(self, SelfUpdateOutcome::Updated { .. })
    }
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    browser_download_url: Option<String>,
}

/// Target triple fragment matching the release archive naming scheme.
fn release_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    }
}

/// C library fragment matching the release archive naming scheme.
fn release_libc() -> &'static str {
    if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    }
}

/// Strip a leading `v` and parse a semantic version.
pub fn parse_version(value: &str) -> Option<Version> {
    let trimmed = value.trim().trim_start_matches('v');
    Version::parse(trimmed).ok()
}

/// True when `latest` is a newer semantic version than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// Parse the GitHub "latest release" JSON and compute update availability.
pub fn parse_release_json(
    json: &str,
    current_version: &str,
    install_method: InstallMethod,
) -> Result<SelfUpdateStatus, SelfUpdateError> {
    let release: GithubRelease =
        serde_json::from_str(json).map_err(|err| SelfUpdateError::Parse(err.to_string()))?;
    let Some(tag) = release
        .tag_name
        .as_deref()
        .or(release.name.as_deref())
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    else {
        return Err(SelfUpdateError::Parse("release has no tag_name".to_string()));
    };
    let latest_version = tag.trim_start_matches('v').to_string();
    if parse_version(&latest_version).is_none() {
        return Err(SelfUpdateError::Parse(format!(
            "release tag `{tag}` is not a semantic version"
        )));
    }
    let arch = release_arch();
    let libc = release_libc();
    let expected = format!("almari-{arch}-unknown-linux-{libc}.tar.gz");
    let download_url = release
        .assets
        .iter()
        .find(|asset| asset.name.as_deref() == Some(expected.as_str()))
        .or_else(|| {
            release.assets.iter().find(|asset| {
                asset
                    .name
                    .as_deref()
                    .map(|name| name.starts_with(&format!("almari-{arch}")) && name.ends_with(".tar.gz"))
                    .unwrap_or(false)
            })
        })
        .and_then(|asset| asset.browser_download_url.clone());
    let checksum_url = release
        .assets
        .iter()
        .find(|asset| {
            asset
                .name
                .as_deref()
                .map(|name| {
                    name.eq_ignore_ascii_case("SHA256SUMS")
                        || name.eq_ignore_ascii_case("SHA256SUMS.txt")
                        || (name.to_ascii_lowercase().contains("sha256") && !name.ends_with(".tar.gz"))
                })
                .unwrap_or(false)
        })
        .and_then(|asset| asset.browser_download_url.clone());
    let release_notes = release
        .body
        .filter(|body| !body.trim().is_empty())
        .or_else(|| release.name.filter(|name| !name.trim().is_empty()))
        .unwrap_or_default();
    let update_available = is_newer_version(current_version, &latest_version);
    Ok(SelfUpdateStatus {
        current_version: current_version.trim_start_matches('v').to_string(),
        latest_version,
        release_notes,
        download_url,
        checksum_url,
        install_method,
        update_available,
        release_url: release.html_url,
    })
}

/// Fetch the latest release from GitHub using `curl` (no shell, strict
/// timeout, custom User-Agent).
pub fn fetch_latest_release(
    runner: &dyn CommandRunner,
    install_method: InstallMethod,
) -> Result<SelfUpdateStatus, SelfUpdateError> {
    let current = env!("CARGO_PKG_VERSION");
    let argv = vec![
        "curl".to_string(),
        "-fsSL".to_string(),
        "--max-time".to_string(),
        "10".to_string(),
        "-A".to_string(),
        format!("almari/{current}"),
        "-H".to_string(),
        "Accept: application/vnd.github+json".to_string(),
        RELEASES_LATEST_URL.to_string(),
    ];
    let output = runner
        .run(&argv, RELEASE_CHECK_TIMEOUT)
        .map_err(|err| SelfUpdateError::Http(err.to_string()))?;
    if !output.success {
        return Err(SelfUpdateError::Http(output.error_summary()));
    }
    parse_release_json(&output.stdout, current, install_method)
}

/// Check GitHub Releases, respecting the 6-hour cooldown unless `force`.
pub fn check_self_update(force: bool) -> Result<SelfUpdateStatus, SelfUpdateError> {
    let method = detect_install_method();
    let state_path = crate::paths::state_path();
    check_self_update_with(force, &SystemRunner, method, &state_path)
}

/// Testable check implementation with an injected runner, install method and
/// state file path.
pub fn check_self_update_with(
    force: bool,
    runner: &dyn CommandRunner,
    install_method: InstallMethod,
    state_path: &Path,
) -> Result<SelfUpdateStatus, SelfUpdateError> {
    let now = state::now_unix();
    let mut persisted = state::load_state_from(state_path);
    if !force && !persisted.self_update_check_due(now, SELF_UPDATE_COOLDOWN_SECS) {
        let last = persisted.last_self_update_check.unwrap_or(now);
        let remaining_secs = SELF_UPDATE_COOLDOWN_SECS.saturating_sub(now.saturating_sub(last));
        return Err(SelfUpdateError::Cooldown { remaining_secs });
    }
    let status = fetch_latest_release(runner, install_method)?;
    persisted.mark_self_update_check(now);
    let _ = state::save_state_to(state_path, &persisted);
    Ok(status)
}

/// True when the executable path looks like a Homebrew installation.
fn is_homebrew_path(path: &Path) -> bool {
    if let Some(prefix) = env::var_os("HOMEBREW_PREFIX") {
        if !prefix.is_empty() && path.starts_with(PathBuf::from(prefix)) {
            return true;
        }
    }
    let text = path.to_string_lossy();
    text.starts_with("/home/linuxbrew/")
        || text.starts_with("/opt/homebrew/")
        || text.contains("/Cellar/")
        || text.contains("/linuxbrew/")
}

fn is_user_directory(path: &Path) -> bool {
    path.starts_with(home_dir()) || path.starts_with(env::temp_dir())
}

/// Detect how the currently running executable was installed.
pub fn detect_install_method() -> InstallMethod {
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("almari"));
    detect_install_method_for(&exe, &SystemRunner)
}

/// Testable install-method detection.
pub fn detect_install_method_for(exe: &Path, runner: &dyn CommandRunner) -> InstallMethod {
    if is_homebrew_path(exe) {
        return InstallMethod::Homebrew;
    }
    if is_user_directory(exe) {
        return InstallMethod::UserStandalone;
    }
    // Probe system package ownership databases with read-only queries.
    let exe_str = exe.to_string_lossy().into_owned();
    let probes: [(&str, &[&str], SourceKind); 4] = [
        ("rpm", &["-qf"], SourceKind::Dnf),
        ("dpkg", &["-S"], SourceKind::Apt),
        ("pacman", &["-Qo"], SourceKind::Pacman),
        ("apk", &["info", "--who-owns"], SourceKind::Apk),
    ];
    for (program, args, source) in probes {
        let mut argv = vec![program.to_string()];
        argv.extend(args.iter().map(|s| s.to_string()));
        argv.push(exe_str.clone());
        match runner.run(&argv, DEFAULT_TIMEOUT) {
            Ok(output) if output.success && !output.stdout.trim().is_empty() => {
                return InstallMethod::SystemPackage(source);
            }
            _ => continue,
        }
    }
    // Not owned by any system package manager: treat a manually placed binary
    // as a standalone install; system directories are still not writable by
    // ordinary users, so apply_self_update will surface a clear error.
    if is_user_directory(exe) {
        return InstallMethod::UserStandalone;
    }
    if find_in_path("rpm").is_some()
        && exe.starts_with("/usr")
        && !exe.starts_with("/usr/local")
    {
        return InstallMethod::SystemPackage(SourceKind::Dnf);
    }
    if find_in_path("dpkg").is_some()
        && exe.starts_with("/usr")
        && !exe.starts_with("/usr/local")
    {
        return InstallMethod::SystemPackage(SourceKind::Apt);
    }
    if find_in_path("pacman").is_some() && exe.starts_with("/usr") {
        return InstallMethod::SystemPackage(SourceKind::Pacman);
    }
    if find_in_path("apk").is_some()
        && exe.starts_with("/usr")
        && !exe.starts_with("/usr/local")
    {
        return InstallMethod::SystemPackage(SourceKind::Apk);
    }
    InstallMethod::UserStandalone
}

/// Lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        // `sha2` 0.11's hybrid-array output no longer implements `LowerHex`.
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Verify `bytes` against an expected hexadecimal SHA-256 digest.
pub fn verify_sha256_bytes(bytes: &[u8], expected_hex: &str) -> Result<(), SelfUpdateError> {
    let actual = sha256_hex(bytes);
    let expected = expected_hex.trim().to_ascii_lowercase();
    if actual == expected {
        Ok(())
    } else {
        Err(SelfUpdateError::ChecksumMismatch {
            file: "archive".to_string(),
            expected,
            actual,
        })
    }
}

/// Find the SHA-256 digest for `filename` in a `SHA256SUMS` document.
/// Accepts both `<hex>  <file>` and `<hex> *<file>` formats.
pub fn parse_sha256sums(text: &str, filename: &str) -> Option<String> {
    let target = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(filename);
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        let base = Path::new(name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(name);
        if base == target && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn tar_field_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn tar_octal(bytes: &[u8]) -> Result<usize, SelfUpdateError> {
    let text = tar_field_str(bytes);
    if text.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(text.trim_matches('\0'), 8)
        .map_err(|_| SelfUpdateError::Archive(format!("invalid tar size field `{text}`")))
}

/// Safely extract whitelisted files from a gzip-compressed tar archive.
/// Only the basename is considered; path traversal entries are ignored.
pub fn extract_update_archive(gzip_bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, SelfUpdateError> {
    let mut decoder = GzDecoder::new(gzip_bytes);
    let mut tar = Vec::new();
    decoder
        .read_to_end(&mut tar)
        .map_err(|err| SelfUpdateError::Archive(format!("gzip: {err}")))?;
    if tar.is_empty() {
        return Err(SelfUpdateError::Archive("empty archive".to_string()));
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut offset = 0usize;
    while offset + 512 <= tar.len() {
        let header = &tar[offset..offset + 512];
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let name = tar_field_str(&header[0..100]);
        let prefix = tar_field_str(&header[345..500]);
        let full_name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = tar_octal(&header[124..136])?;
        let typeflag = header[156];
        let data_start = offset + 512;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| SelfUpdateError::Archive("tar entry size overflow".to_string()))?;
        if data_end > tar.len() {
            return Err(SelfUpdateError::Archive(
                "tar entry extends past end of archive".to_string(),
            ));
        }
        let data = &tar[data_start..data_end];
        let blocks = (size + 511) / 512;
        offset = data_start + blocks * 512;

        // Regular files only (NUL and '0'); skip directories, PAX headers, etc.
        if typeflag != 0 && typeflag != b'0' {
            continue;
        }
        let cleaned = full_name.trim_start_matches("./");
        let Some(base) = Path::new(cleaned).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if ARCHIVE_WHITELIST.contains(&base) && !files.iter().any(|(n, _)| n == base) {
            files.push((base.to_string(), data.to_vec()));
        }
    }
    if files.is_empty() {
        return Err(SelfUpdateError::Archive(
            "archive contains no Almari files".to_string(),
        ));
    }
    Ok(files)
}

fn write_atomic_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("almari");
    let tmp = parent.join(format!(".{file_name}.update-{}.tmp", std::process::id()));
    fs::write(&tmp, bytes)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

fn preserve_desktop_exec(existing: &str, new_content: &str) -> String {
    let Some(exec_line) = existing
        .lines()
        .find(|line| line.trim_start().starts_with("Exec="))
    else {
        return new_content.to_string();
    };
    let mut replaced = false;
    let mut out = String::new();
    for line in new_content.lines() {
        if !replaced && line.trim_start().starts_with("Exec=") {
            out.push_str(exec_line);
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Verify checksums and atomically install the extracted files.
///
/// `install_dir` receives `almari`, `almari-tui` and `almari-gui`.
/// `almari.desktop` / `almari.svg` are updated only when the target files
/// already exist (or when explicit desktop/icon directories are provided and
/// contain them).
pub fn install_verified_archive(
    archive_bytes: &[u8],
    archive_name: &str,
    checksums_text: &str,
    install_dir: &Path,
    desktop_dir: Option<&Path>,
    icon_dir: Option<&Path>,
) -> Result<SelfUpdateOutcome, SelfUpdateError> {
    let expected = parse_sha256sums(checksums_text, archive_name)
        .ok_or_else(|| SelfUpdateError::ChecksumMissing(archive_name.to_string()))?;
    verify_sha256_bytes(archive_bytes, &expected).map_err(|err| match err {
        SelfUpdateError::ChecksumMismatch {
            expected, actual, ..
        } => SelfUpdateError::ChecksumMismatch {
            file: archive_name.to_string(),
            expected,
            actual,
        },
        other => other,
    })?;

    let files = extract_update_archive(archive_bytes)?;
    let has_binary = files
        .iter()
        .any(|(name, _)| name == "almari" || name == "almari-tui" || name == "almari-gui");
    if !has_binary {
        return Err(SelfUpdateError::Archive(
            "archive does not contain any Almari binary".to_string(),
        ));
    }

    let mut replaced_files: Vec<PathBuf> = Vec::new();
    for (name, bytes) in &files {
        match name.as_str() {
            "almari" | "almari-tui" | "almari-gui" => {
                let target = install_dir.join(name);
                write_atomic_mode(&target, bytes, 0o755)?;
                replaced_files.push(target);
            }
            "almari.desktop" => {
                if let Some(dir) = desktop_dir {
                    let target = dir.join("almari.desktop");
                    if target.is_file() {
                        let content = match fs::read_to_string(&target) {
                            Ok(existing) => {
                                preserve_desktop_exec(&existing, &String::from_utf8_lossy(bytes))
                            }
                            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
                        };
                        write_atomic_mode(&target, content.as_bytes(), 0o644)?;
                        replaced_files.push(target);
                    }
                }
            }
            "almari.svg" => {
                if let Some(dir) = icon_dir {
                    let target = dir.join("almari.svg");
                    if target.is_file() {
                        write_atomic_mode(&target, bytes, 0o644)?;
                        replaced_files.push(target);
                    }
                }
            }
            _ => {}
        }
    }

    Ok(SelfUpdateOutcome::Updated {
        version: env!("CARGO_PKG_VERSION").to_string(),
        replaced_files,
        restart_required: true,
        message: "Almari self-update installed — restart to apply.".to_string(),
    })
}

fn url_file_name(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    without_query
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("almari-release.tar.gz")
        .to_string()
}

fn download_with_curl(
    runner: &dyn CommandRunner,
    url: &str,
    dest: &Path,
    version: &str,
) -> Result<(), SelfUpdateError> {
    let argv = vec![
        "curl".to_string(),
        "-fsSL".to_string(),
        "--max-time".to_string(),
        DOWNLOAD_MAX_TIME_SECS.to_string(),
        "-A".to_string(),
        format!("almari/{version}"),
        "-o".to_string(),
        dest.to_string_lossy().into_owned(),
        url.to_string(),
    ];
    let output: CommandOutput = runner
        .run(&argv, DOWNLOAD_TIMEOUT)
        .map_err(|err| SelfUpdateError::Http(err.to_string()))?;
    if !output.success {
        return Err(SelfUpdateError::Http(format!(
            "download failed: {}",
            output.error_summary()
        )));
    }
    if !dest.is_file() {
        return Err(SelfUpdateError::Http(format!(
            "download did not create {}",
            dest.display()
        )));
    }
    Ok(())
}

/// Apply a verified self-update. System package and Homebrew installs never
/// overwrite system files; they return the exact upgrade command instead.
pub fn apply_self_update(
    status: &SelfUpdateStatus,
    runner: Arc<dyn CommandRunner>,
) -> Result<SelfUpdateOutcome, SelfUpdateError> {
    if !matches!(status.install_method, InstallMethod::UserStandalone) {
        let command = status
            .install_method
            .upgrade_command()
            .unwrap_or_else(|| "use your package manager to upgrade almari".to_string());
        return Ok(SelfUpdateOutcome::ManualCommand {
            message: format!(
                "Almari is installed via {}. Upgrade it with: {command}",
                status.install_method.label()
            ),
            command,
        });
    }
    if !status.update_available {
        return Ok(SelfUpdateOutcome::Updated {
            version: status.current_version.clone(),
            replaced_files: Vec::new(),
            restart_required: false,
            message: format!("Almari v{} is already up to date.", status.current_version),
        });
    }
    let (Some(download_url), Some(checksum_url)) = (&status.download_url, &status.checksum_url)
    else {
        return Err(SelfUpdateError::NotSupported(
            "release metadata is missing the archive or SHA256SUMS download URL".to_string(),
        ));
    };

    let exe = env::current_exe().unwrap_or_else(|_| home_dir().join(".local/bin/almari"));
    let install_dir = exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home_dir().join(".local/bin"));

    let nonce = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let temp_dir = env::temp_dir().join(format!("almari-self-update-{nonce}"));
    fs::create_dir_all(&temp_dir)?;

    let result = (|| -> Result<SelfUpdateOutcome, SelfUpdateError> {
        let archive_name = url_file_name(download_url);
        let archive_path = temp_dir.join(&archive_name);
        let checksums_path = temp_dir.join("SHA256SUMS");
        download_with_curl(runner.as_ref(), download_url, &archive_path, &status.current_version)?;
        download_with_curl(
            runner.as_ref(),
            checksum_url,
            &checksums_path,
            &status.current_version,
        )?;
        let archive_bytes = fs::read(&archive_path)?;
        let checksums_text = fs::read_to_string(&checksums_path)?;
        let data_home = xdg_data_home();
        let desktop_dir = data_home.join("applications");
        let icon_dir = data_home.join("icons/hicolor/scalable/apps");
        let mut outcome = install_verified_archive(
            &archive_bytes,
            &archive_name,
            &checksums_text,
            &install_dir,
            Some(&desktop_dir),
            Some(&icon_dir),
        )?;
        if let SelfUpdateOutcome::Updated {
            version, message, ..
        } = &mut outcome
        {
            *version = status.latest_version.clone();
            *message = format!(
                "Almari v{} installed — restart to apply.",
                status.latest_version
            );
        }
        Ok(outcome)
    })();
    let _ = fs::remove_dir_all(&temp_dir);
    result
}

/// True when config + status allow silently applying a self-update.
pub fn should_auto_apply(config: &AlmariConfig, status: &SelfUpdateStatus) -> bool {
    config.auto_self_update && status.update_available && status.can_self_apply()
}

/// Background auto self-update helper. Returns a toast message when a new
/// version was installed; `None` when disabled, up to date or on any error.
pub fn auto_self_update_if_enabled() -> Option<String> {
    let config = crate::config::load_config();
    if !config.auto_self_update {
        return None;
    }
    match check_self_update(false) {
        Ok(status) if should_auto_apply(&config, &status) => {
            match apply_self_update(&status, Arc::new(SystemRunner)) {
                Ok(outcome) => Some(outcome.message().to_string()),
                Err(_) => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::ExecError;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use std::sync::Mutex;

    struct MockRunner {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        handler: Box<dyn Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync>,
    }

    impl CommandRunner for MockRunner {
        fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, ExecError> {
            self.calls.lock().unwrap().push(argv.to_vec());
            (self.handler)(argv)
        }
    }

    fn mock(
        handler: impl Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync + 'static,
    ) -> (Arc<MockRunner>, Arc<Mutex<Vec<Vec<String>>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(MockRunner {
                calls: calls.clone(),
                handler: Box::new(handler),
            }),
            calls,
        )
    }

    fn out(argv: &[String], success: bool, code: i32, stdout: &str) -> CommandOutput {
        CommandOutput {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            exit_code: Some(code),
            success,
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "almari-selfupdate-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Build a minimal ustar tar.gz containing the given files.
    fn make_archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data) in files {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size_octal = format!("{:011o}\0", data.len());
            header[124..136].copy_from_slice(size_octal.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            // Checksum field treated as spaces during calculation.
            for b in &mut header[148..156] {
                *b = b' ';
            }
            let sum: u32 = header.iter().map(|b| *b as u32).sum();
            let checksum = format!("{sum:06o}\0 ");
            header[148..156].copy_from_slice(checksum.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar.extend(std::iter::repeat(0).take(pad));
        }
        tar.extend(std::iter::repeat(0).take(1024));
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_prereleases() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("v0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.9.0", "0.10.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.3.0", "0.2.9"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer_version("not-a-version", "0.2.0"));
        assert_eq!(parse_version("v1.2.3").unwrap().major, 1);
    }

    #[test]
    fn sha256_verification_and_checksum_parsing() {
        // Known SHA-256 of "abc".
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), expected);
        verify_sha256_bytes(b"abc", expected).unwrap();
        verify_sha256_bytes(b"abc", &expected.to_uppercase()).unwrap();
        let err = verify_sha256_bytes(b"abd", expected).unwrap_err();
        assert!(matches!(err, SelfUpdateError::ChecksumMismatch { .. }));

        let sums = format!(
            "{}  almari-x86_64-unknown-linux-gnu.tar.gz\n{} *other.tar.gz\n",
            expected,
            "0".repeat(64)
        );
        assert_eq!(
            parse_sha256sums(&sums, "almari-x86_64-unknown-linux-gnu.tar.gz").as_deref(),
            Some(expected)
        );
        assert!(parse_sha256sums(&sums, "other.tar.gz").is_some());
        assert!(parse_sha256sums(&sums, "missing.tar.gz").is_none());
        // Malformed lines are ignored.
        assert!(parse_sha256sums("not-a-hash  file.tar.gz\n", "file.tar.gz").is_none());
    }

    #[test]
    fn release_json_parsing_detects_update_and_assets() {
        let arch = release_arch();
        let archive = format!("almari-{arch}-unknown-linux-{}.tar.gz", release_libc());
        let json = serde_json::json!({
            "tag_name": "v0.2.0",
            "name": "Almari v0.2.0",
            "body": "Release notes body",
            "html_url": "https://github.com/Snehishere/Almari/releases/tag/v0.2.0",
            "assets": [
                {"name": archive, "browser_download_url": "https://example.test/almari.tar.gz"},
                {"name": "SHA256SUMS", "browser_download_url": "https://example.test/SHA256SUMS"}
            ]
        })
        .to_string();
        let status = parse_release_json(&json, "0.1.0", InstallMethod::UserStandalone).unwrap();
        assert_eq!(status.current_version, "0.1.0");
        assert_eq!(status.latest_version, "0.2.0");
        assert!(status.update_available);
        assert_eq!(status.release_notes, "Release notes body");
        assert_eq!(status.download_url.as_deref(), Some("https://example.test/almari.tar.gz"));
        assert_eq!(status.checksum_url.as_deref(), Some("https://example.test/SHA256SUMS"));
        assert_eq!(status.install_method, InstallMethod::UserStandalone);
        assert!(status.can_self_apply());

        // Same version → no update.
        let same = parse_release_json(&json, "0.2.0", InstallMethod::Homebrew).unwrap();
        assert!(!same.update_available);
        assert!(!same.can_self_apply());
        assert_eq!(same.manual_upgrade_command().as_deref(), Some("brew upgrade almari"));

        // Invalid payloads produce parse errors.
        assert!(parse_release_json("{}", "0.1.0", InstallMethod::UserStandalone).is_err());
        assert!(parse_release_json("not json", "0.1.0", InstallMethod::UserStandalone).is_err());
    }

    #[test]
    fn install_method_detection_covers_package_managers_homebrew_and_user_paths() {
        // Homebrew prefix paths never invoke package-manager probes.
        let (runner, calls) = mock(|_| panic!("no command expected"));
        assert_eq!(
            detect_install_method_for(Path::new("/opt/homebrew/bin/almari"), runner.as_ref()),
            InstallMethod::Homebrew
        );
        assert_eq!(
            detect_install_method_for(Path::new("/home/linuxbrew/.linuxbrew/bin/almari"), runner.as_ref()),
            InstallMethod::Homebrew
        );
        let home_exe = home_dir().join(".local/bin/almari");
        assert_eq!(
            detect_install_method_for(&home_exe, runner.as_ref()),
            InstallMethod::UserStandalone
        );
        assert!(calls.lock().unwrap().is_empty());

        // System paths query rpm, dpkg, pacman and apk ownership.
        for (program, source) in [
            ("rpm", SourceKind::Dnf),
            ("dpkg", SourceKind::Apt),
            ("pacman", SourceKind::Pacman),
            ("apk", SourceKind::Apk),
        ] {
            let (runner, calls) = mock(move |argv| {
                let prog = argv.first().map(String::as_str).unwrap_or("");
                if prog == program {
                    Ok(out(argv, true, 0, &format!("{program}-pkg owns almari\n")))
                } else {
                    Err(ExecError::NotFound {
                        program: prog.to_string(),
                    })
                }
            });
            let method = detect_install_method_for(Path::new("/usr/bin/almari"), runner.as_ref());
            assert_eq!(method, InstallMethod::SystemPackage(source));
            let called: Vec<String> = calls
                .lock()
                .unwrap()
                .iter()
                .map(|argv| argv[0].clone())
                .collect();
            assert!(called.contains(&program.to_string()));
        }

        // Upgrade commands for system installs.
        assert_eq!(
            InstallMethod::SystemPackage(SourceKind::Dnf)
                .upgrade_command()
                .as_deref(),
            Some("sudo dnf upgrade almari")
        );
        assert_eq!(
            InstallMethod::SystemPackage(SourceKind::Apt)
                .upgrade_command()
                .as_deref(),
            Some("sudo apt-get install --only-upgrade almari")
        );
        assert_eq!(
            InstallMethod::SystemPackage(SourceKind::Pacman)
                .upgrade_command()
                .as_deref(),
            Some("yay -S almari-bin")
        );
        assert_eq!(
            InstallMethod::SystemPackage(SourceKind::Apk)
                .upgrade_command()
                .as_deref(),
            Some("sudo apk upgrade almari")
        );
        assert_eq!(InstallMethod::UserStandalone.upgrade_command(), None);
    }

    #[test]
    fn archive_extraction_is_safe_and_whitelisted() {
        let archive = make_archive(&[
            ("almari", b"#!/bin/sh\necho new\n"),
            ("./almari-tui", b"tui-binary"),
            ("../evil", b"bad"),
            ("almari.desktop", b"[Desktop Entry]\nExec=almari-gui\n"),
            ("README.md", b"ignored"),
        ]);
        let files = extract_update_archive(&archive).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"almari"));
        assert!(names.contains(&"almari-tui"));
        assert!(names.contains(&"almari.desktop"));
        assert!(!names.contains(&"evil"));
        assert!(!names.contains(&"README.md"));
        assert_eq!(
            files.iter().find(|(n, _)| n == "almari").unwrap().1,
            b"#!/bin/sh\necho new\n"
        );
        assert!(extract_update_archive(b"not gzip").is_err());
        let empty = make_archive(&[("README.md", b"only docs")]);
        assert!(extract_update_archive(&empty).is_err());
    }

    #[test]
    fn install_verified_archive_replaces_binaries_and_metadata_atomically() {
        let install_dir = temp_dir("install");
        let desktop_dir = temp_dir("desktop");
        let icon_dir = temp_dir("icon");
        fs::write(install_dir.join("almari"), b"old-binary").unwrap();
        fs::write(
            desktop_dir.join("almari.desktop"),
            b"[Desktop Entry]\nExec=\"/custom/bin/almari-gui\"\nIcon=almari\n",
        )
        .unwrap();
        fs::write(icon_dir.join("almari.svg"), b"<svg>old</svg>").unwrap();

        let archive = make_archive(&[
            ("almari", b"new-almari"),
            ("almari-tui", b"new-tui"),
            ("almari-gui", b"new-gui"),
            ("almari.desktop", b"[Desktop Entry]\nExec=almari-gui\nIcon=almari\n"),
            ("almari.svg", b"<svg>new</svg>"),
        ]);
        let archive_name = "almari-x86_64-unknown-linux-gnu.tar.gz";
        let sums = format!("{}  {}\n", sha256_hex(&archive), archive_name);
        let outcome = install_verified_archive(
            &archive,
            archive_name,
            &sums,
            &install_dir,
            Some(&desktop_dir),
            Some(&icon_dir),
        )
        .unwrap();
        assert!(outcome.updated());
        assert!(outcome.message().contains("restart"));
        assert_eq!(fs::read(install_dir.join("almari")).unwrap(), b"new-almari");
        assert_eq!(fs::read(install_dir.join("almari-tui")).unwrap(), b"new-tui");
        assert_eq!(fs::read(install_dir.join("almari-gui")).unwrap(), b"new-gui");
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(install_dir.join("almari")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        // Existing custom Exec line is preserved while the rest is updated.
        let desktop = fs::read_to_string(desktop_dir.join("almari.desktop")).unwrap();
        assert!(desktop.contains("Exec=\"/custom/bin/almari-gui\""));
        assert_eq!(fs::read(icon_dir.join("almari.svg")).unwrap(), b"<svg>new</svg>");
        // No temp files left behind.
        let leftovers: Vec<_> = fs::read_dir(&install_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());

        // Checksum mismatch aborts before modifying any installed file.
        fs::write(install_dir.join("almari"), b"old-binary").unwrap();
        let bad_sums = format!("{}  {}\n", "0".repeat(64), archive_name);
        let err = install_verified_archive(
            &archive,
            archive_name,
            &bad_sums,
            &install_dir,
            None,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, SelfUpdateError::ChecksumMismatch { .. }));
        assert_eq!(fs::read(install_dir.join("almari")).unwrap(), b"old-binary");

        // Missing checksum entry also aborts.
        let err = install_verified_archive(&archive, archive_name, "", &install_dir, None, None)
            .unwrap_err();
        assert!(matches!(err, SelfUpdateError::ChecksumMissing(_)));

        let _ = fs::remove_dir_all(&install_dir);
        let _ = fs::remove_dir_all(&desktop_dir);
        let _ = fs::remove_dir_all(&icon_dir);
    }

    #[test]
    fn system_package_self_update_returns_exact_command_without_writing() {
        let (runner, calls) = mock(|_| panic!("system self-update must not execute anything"));
        let status = SelfUpdateStatus {
            current_version: "0.1.0".into(),
            latest_version: "0.2.0".into(),
            release_notes: String::new(),
            download_url: None,
            checksum_url: None,
            install_method: InstallMethod::SystemPackage(SourceKind::Dnf),
            update_available: true,
            release_url: None,
        };
        let outcome = apply_self_update(&status, runner).unwrap();
        match outcome {
            SelfUpdateOutcome::ManualCommand { command, message } => {
                assert_eq!(command, "sudo dnf upgrade almari");
                assert!(message.contains("sudo dnf upgrade almari"));
            }
            other => panic!("expected manual command, got {other:?}"),
        }
        assert!(calls.lock().unwrap().is_empty());

        let mut config = AlmariConfig::default();
        assert!(!should_auto_apply(&config, &status));
        config.auto_self_update = true;
        // System packages are never auto-applied even when auto_self_update is on.
        assert!(!should_auto_apply(&config, &status));
        let mut user_status = status.clone();
        user_status.install_method = InstallMethod::UserStandalone;
        assert!(should_auto_apply(&config, &user_status));
    }

    #[test]
    fn check_self_update_respects_cooldown_and_records_timestamp() {
        let dir = temp_dir("cooldown");
        let state_path = dir.join("state.json");
        let json = serde_json::json!({
            "tag_name": "v9.9.9",
            "body": "notes",
            "assets": []
        })
        .to_string();
        let (runner, calls) = mock(move |argv| {
            assert!(argv.iter().any(|a| a == "-A"));
            assert!(argv.iter().any(|a| a.starts_with("almari/")));
            assert!(argv.iter().any(|a| a == "--max-time"));
            Ok(out(argv, true, 0, &json))
        });
        let status = check_self_update_with(
            true,
            runner.as_ref(),
            InstallMethod::UserStandalone,
            &state_path,
        )
        .unwrap();
        assert_eq!(status.latest_version, "9.9.9");
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(state::load_state_from(&state_path).last_self_update_check.is_some());

        // Non-forced check inside the cooldown window is rejected without HTTP.
        let err = check_self_update_with(
            false,
            runner.as_ref(),
            InstallMethod::UserStandalone,
            &state_path,
        )
        .unwrap_err();
        assert!(matches!(err, SelfUpdateError::Cooldown { .. }));
        assert_eq!(calls.lock().unwrap().len(), 1);

        // A forced check bypasses the cooldown.
        check_self_update_with(
            true,
            runner.as_ref(),
            InstallMethod::UserStandalone,
            &state_path,
        )
        .unwrap();
        assert_eq!(calls.lock().unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
