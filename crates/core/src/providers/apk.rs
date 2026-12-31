//! APK provider (Alpine Linux).
//!
//! `/etc/apk/world` lists exactly the packages the user (or the installer)
//! explicitly requested; everything else is pulled in as a dependency. Reading
//! the file directly needs no subprocess; `apk info -v` is only used as an
//! optional, tolerant version enrichment.

use super::{run, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct ApkProvider {
    runner: Arc<dyn CommandRunner>,
    world_path: PathBuf,
}

impl ApkProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            world_path: PathBuf::from("/etc/apk/world"),
        }
    }

    /// Override the world file location (used by tests).
    pub fn with_world_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.world_path = path.into();
        self
    }
}

impl Default for ApkProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for ApkProvider {
    fn name(&self) -> &'static str {
        "APK"
    }

    fn is_available(&self) -> bool {
        self.world_path.is_file() || crate::exec::command_exists("apk")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let text = std::fs::read_to_string(&self.world_path).map_err(|err| {
            ProviderError::io(
                "apk",
                format!("cannot read {}: {err}", self.world_path.display()),
            )
        })?;
        let names = parse_apk_world(&text);
        if names.is_empty() {
            return Ok(Vec::new());
        }

        let versions = fetch_apk_versions(self.runner.as_ref(), &names);

        Ok(names
            .into_iter()
            .map(|name| {
                let version = versions.get(&name).cloned();
                InstalledApp::new(SourceKind::Apk, &name, &name)
                    .with_app_type(AppType::Cli)
                    .with_optional_version(version)
                    .with_origin("apk (world)")
                    .with_uninstall(vec![
                        "pkexec".to_string(),
                        "apk".to_string(),
                        "del".to_string(),
                        name.clone(),
                    ])
                    .with_dry_run(Some(vec![
                        "apk".to_string(),
                        "del".to_string(),
                        "-s".to_string(),
                        name,
                    ]))
            })
            .collect())
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("apk", &["version", "-l", "<"]);
        match run_update_check(self.runner.as_ref(), "apk", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_apk_updates(&output.stdout))
                } else {
                    Err(ProviderError::command("apk", &output))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Split an installed APK token such as `gtk+3.0-3.24.43-r1` into its package
/// name and full version (`3.24.43-r1`).
fn split_apk_installed(token: &str) -> Option<(&str, &str)> {
    let rev_pos = token.rfind("-r")?;
    let rev = &token[rev_pos + 2..];
    if rev.is_empty() || !rev.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let before = &token[..rev_pos];
    let mut split_at = None;
    for (index, ch) in before.char_indices() {
        if ch == '-' {
            let next = before[index + 1..].chars().next();
            if next.map(|c| c.is_ascii_digit()).unwrap_or(false) {
                split_at = Some(index);
            }
        }
    }
    let index = split_at?;
    let name = &before[..index];
    let version = &token[index + 1..];
    if name.is_empty() || version.is_empty() {
        return None;
    }
    Some((name, version))
}

/// Parse `apk version -l '<'` rows:
///
/// ```text
/// Installed:                                Available:
/// busybox-1.36.1-r29                       < 1.36.1-r32
/// ```
pub fn parse_apk_updates(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || !line.contains('<') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(lt_pos) = tokens.iter().position(|token| *token == "<") else {
            continue;
        };
        if lt_pos == 0 || lt_pos + 1 >= tokens.len() {
            continue;
        }
        let installed_token = tokens[lt_pos - 1];
        let Some((name, current)) = split_apk_installed(installed_token) else {
            continue;
        };
        let raw_available = tokens[lt_pos + 1];
        let available = raw_available
            .strip_prefix(&format!("{name}-"))
            .unwrap_or(raw_available);
        if available.is_empty() {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Apk, name, current, available, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

fn fetch_apk_versions(runner: &dyn CommandRunner, names: &[String]) -> HashMap<String, String> {
    let mut versions = HashMap::new();
    let Ok(output) = run(runner, "apk", &argv("apk", &["info", "-v"])) else {
        return versions;
    };
    if output.stdout.trim().is_empty() {
        return versions;
    }
    parse_apk_versions(&output.stdout, names, &mut versions);
    versions
}

/// Extract version strings for `names` from the installed-package list printed
/// by `apk info -v` (or `apk info`, which prints `name-version-rN` entries),
/// accepting both the `name-version-rN` and `name-version-rN description...`
/// layouts.
pub fn parse_apk_versions(
    output: &str,
    names: &[String],
    versions: &mut HashMap<String, String>,
) {
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let token = line.split_whitespace().next().unwrap_or("");
        let Some((pkg_name, version)) = split_apk_full_name(token, names) else {
            continue;
        };
        versions.entry(pkg_name).or_insert_with(|| version.to_string());
    }
}

/// Match `<name>-<version>-r<rev>` against the known world package names.
/// The longest matching name wins (e.g. `gtk+3.0` over `gtk`).
fn split_apk_full_name<'a>(token: &'a str, names: &[String]) -> Option<(String, &'a str)> {
    let mut best: Option<&String> = None;
    for name in names {
        let Some(rest) = token.strip_prefix(name.as_str()) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix('-') else {
            continue;
        };
        if !rest.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            continue;
        }
        if best.map(|b| name.len() > b.len()).unwrap_or(true) {
            best = Some(name);
        }
    }
    let name = best?;
    let version = token.strip_prefix(name.as_str())?.strip_prefix('-')?;
    Some((name.clone(), version))
}

/// Parse `/etc/apk/world` into clean package names.
///
/// Handles version constraints (`foo=1.2`, `foo>1.0`, `foo~1.2`), repository
/// tags (`foo@edge`) and skips dependency pseudo-packages such as `cmd:sh`,
/// `so:libc.musl-x86_64.so.1`, `pc:zlib` and absolute paths.
pub fn parse_apk_world(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.contains(char::is_whitespace) {
            continue;
        }
        if line.starts_with('/') || line.starts_with('!') || line.contains(':') {
            continue;
        }
        let name = line
            .split(['=', '<', '>', '~'])
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            continue;
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        {
            continue;
        }
        if seen.insert(name.to_string()) {
            names.push(name.to_string());
        }
    }
    names
}

/// Parse the package names from `apk del -s <pkg>` simulation output:
/// `(1/2) Purging libfoo (1.0-r0)`.
pub fn parse_apk_del_sim(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some(pos) = line.find("Purging ") else {
            continue;
        };
        let rest = &line[pos + "Purging ".len()..];
        let name = match rest.find(" (") {
            Some(end) => rest[..end].trim(),
            None => rest.split_whitespace().next().unwrap_or("").trim(),
        };
        if name.is_empty() || name.contains('/') {
            continue;
        }
        if seen.insert(name.to_string()) {
            names.push(name.to_string());
        }
    }
    names
}

/// Read a world file path without requiring the provider (test helper).
pub fn read_world(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_world_file_constraints_and_skips_virtuals() {
        let text = include_str!("../../tests/fixtures/apk_world.txt");
        assert_eq!(
            parse_apk_world(text),
            vec!["alpine-base", "nano", "curl", "firefox", "gtk+3.0", "htop"]
        );
    }

    #[test]
    fn splits_version_from_installed_list() {
        let output = include_str!("../../tests/fixtures/apk_info_v.txt");
        let names: Vec<String> = vec![
            "nano".into(),
            "curl".into(),
            "firefox".into(),
            "gtk+3.0".into(),
            "htop".into(),
            "alpine-base".into(),
        ];
        let mut versions = HashMap::new();
        parse_apk_versions(output, &names, &mut versions);
        assert_eq!(versions.get("nano").map(String::as_str), Some("7.2-r0"));
        assert_eq!(versions.get("firefox").map(String::as_str), Some("132.0.2-r0"));
        assert_eq!(versions.get("gtk+3.0").map(String::as_str), Some("3.24.43-r1"));
        assert!(!versions.contains_key("htop"));
    }

    #[test]
    fn parses_apk_version_update_rows() {
        let fixture = include_str!("../../tests/fixtures/apk_updates.txt");
        let updates = parse_apk_updates(fixture);
        let busybox = updates.get("busybox").expect("busybox update");
        assert_eq!(busybox.current_version, "1.36.1-r29");
        assert_eq!(busybox.available_version, "1.36.1-r32");
        assert_eq!(
            busybox.update_cmd,
            vec!["pkexec", "apk", "upgrade", "busybox"]
        );
        let gtk = updates.get("gtk+3.0").expect("gtk update");
        assert_eq!(gtk.current_version, "3.24.43-r1");
        assert_eq!(gtk.available_version, "3.24.43-r2");
        assert_eq!(updates.len(), 2);
    }

    #[test]
    fn parses_del_simulation() {
        let output = include_str!("../../tests/fixtures/apk_del_sim.txt");
        assert_eq!(parse_apk_del_sim(output), vec!["nano", "libfoo"]);
    }
}
