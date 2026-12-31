//! APT / dpkg provider (Debian, Ubuntu, Mint, Pop!_OS, ...).

use super::{run, run_checked, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::HashMap;
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

const INITIAL_STATUS_PATH: &str = "/var/log/installer/initial-status.gz";

pub struct AptProvider {
    runner: Arc<dyn CommandRunner>,
}

impl AptProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for AptProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for AptProvider {
    fn name(&self) -> &'static str {
        "APT / dpkg"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("apt-mark") && crate::exec::command_exists("dpkg-query")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let mark_command = argv("apt-mark", &["showmanual"]);
        let mark_output = run_checked(self.runner.as_ref(), "apt-mark", &mark_command)?;
        let mut manual = parse_apt_mark(&mark_output.stdout);
        if manual.is_empty() {
            return Ok(Vec::new());
        }

        // Hide packages that were already part of the installer's base system,
        // as recommended by the blueprint.
        let initial = read_initial_status_packages(Path::new(INITIAL_STATUS_PATH));
        if !initial.is_empty() {
            manual.retain(|name| !initial.contains(name));
        }
        if manual.is_empty() {
            return Ok(Vec::new());
        }

        let mut args: Vec<&str> = vec!["-W", "-f", r"${Package}\t${Version}\t${binary:Summary}\n"];
        args.extend(manual.iter().map(String::as_str));
        let query_command = argv("dpkg-query", &args);
        let output = run(self.runner.as_ref(), "dpkg-query", &query_command)?;
        if output.stdout.trim().is_empty() && !output.success {
            return Err(ProviderError::command("dpkg-query", &output));
        }
        // dpkg-query may emit warnings for missing packages on stderr while
        // still returning valid rows for the rest.
        Ok(parse_dpkg_query(&output.stdout))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("apt", &["list", "--upgradable"]);
        match run_update_check(self.runner.as_ref(), "apt", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_apt_upgradable(&output.stdout))
                } else if output.stderr.trim().is_empty() {
                    Ok(HashMap::new())
                } else {
                    Err(ProviderError::command("apt", &output))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `apt list --upgradable` rows:
///
/// ```text
/// firefox/noble-updates 129.0+build1-0ubuntu1 amd64 [upgradable from: 128.0+build1-0ubuntu1]
/// ```
pub fn parse_apt_upgradable(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("Listing")
            || line.starts_with("WARNING")
            || line.starts_with("NOTE")
        {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        let Some(name) = tokens[0].split('/').next() else {
            continue;
        };
        if name.is_empty() || name.contains(char::is_whitespace) || name.starts_with('-') {
            continue;
        }
        let available = tokens[1];
        let current = line
            .find("upgradable from:")
            .map(|pos| {
                let rest = line[pos + "upgradable from:".len()..].trim();
                rest.trim_end_matches(']').trim()
            })
            .unwrap_or("");
        if let Some(info) = make_update_info(SourceKind::Apt, name, current, available, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

/// Parse the newline-separated package names printed by `apt-mark showmanual`.
pub fn parse_apt_mark(output: &str) -> Vec<String> {
    let mut packages = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.contains(char::is_whitespace) {
            continue;
        }
        if seen.insert(line.to_string()) {
            packages.push(line.to_string());
        }
    }
    packages
}

/// Parse `dpkg-query -W -f='${Package}\t${Version}\t${binary:Summary}\n'` rows.
pub fn parse_dpkg_query(output: &str) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.splitn(3, '\t').collect();
        if fields.is_empty() {
            continue;
        }
        let name = fields[0].trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            continue;
        }
        if !seen.insert(name.to_string()) {
            continue;
        }
        let version = fields.get(1).map(|s| s.trim()).filter(|s| !s.is_empty());
        let summary = fields.get(2).map(|s| s.trim()).filter(|s| !s.is_empty());
        let app = InstalledApp::new(SourceKind::Apt, name, name)
            .with_app_type(AppType::Cli)
            .with_optional_version(version.map(str::to_string))
            .with_optional_description(summary.map(str::to_string))
            .with_origin("apt (manual)")
            .with_uninstall(vec![
                "pkexec".to_string(),
                "apt-get".to_string(),
                "remove".to_string(),
                "-y".to_string(),
                name.to_string(),
            ])
            .with_dry_run(Some(vec![
                "apt-get".to_string(),
                "remove".to_string(),
                "-s".to_string(),
                name.to_string(),
            ]));
        apps.push(app);
    }
    apps
}

/// Parse the package names contained in an Ubuntu/Debian installer
/// initial-status document (`Package: name` blocks).
pub fn parse_initial_status(text: &str) -> HashSet<String> {
    let mut packages = HashSet::new();
    let mut saw_field = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Package:") {
            saw_field = true;
            let name = rest.trim();
            if !name.is_empty() {
                packages.insert(name.to_string());
            }
        }
    }
    if !saw_field {
        // Defensive fallback for plain newline-separated lists.
        for line in text.lines() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') && !line.contains(char::is_whitespace) {
                packages.insert(line.to_string());
            }
        }
    }
    packages
}

fn read_initial_status_packages(path: &Path) -> HashSet<String> {
    let Ok(file) = File::open(path) else {
        return HashSet::new();
    };
    let mut decoder = GzDecoder::new(file);
    let mut text = String::new();
    if decoder.read_to_string(&mut text).is_err() {
        return HashSet::new();
    }
    parse_initial_status(&text)
}

/// Parse `apt-get remove -s` output (`Remv pkg [version]` / `Purg pkg ...`).
pub fn parse_apt_get_sim(output: &str) -> Vec<String> {
    let mut removals = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let rest = line
            .strip_prefix("Remv ")
            .or_else(|| line.strip_prefix("Purg "));
        if let Some(rest) = rest {
            if let Some(name) = rest.split_whitespace().next() {
                if seen.insert(name.to_string()) {
                    removals.push(name.to_string());
                }
            }
        }
    }
    if removals.is_empty() {
        // Fallback for outputs that only include the human-readable section.
        let mut in_list = false;
        for raw_line in output.lines() {
            let line = raw_line.trim();
            if line.contains("packages will be REMOVED") {
                in_list = true;
                continue;
            }
            if in_list {
                if line.is_empty() {
                    in_list = false;
                    continue;
                }
                for token in line.split_whitespace() {
                    let name = token.trim_matches(|c| c == '{' || c == '}');
                    if !name.is_empty() && !name.contains(':') && seen.insert(name.to_string()) {
                        removals.push(name.to_string());
                    }
                }
            }
        }
    }
    removals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apt_mark_output() {
        assert_eq!(
            parse_apt_mark("firefox\nvim\n\n# comment\n"),
            vec!["firefox", "vim"]
        );
    }

    #[test]
    fn parses_initial_status_blocks() {
        let text = "Package: adduser\nStatus: install ok installed\n\nPackage: apt\nStatus: install ok installed\n";
        let set = parse_initial_status(text);
        assert!(set.contains("adduser"));
        assert!(set.contains("apt"));
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn parses_dpkg_query_rows_into_apps() {
        let output = "firefox\t128.0-1\tSafe and easy web browser\nvim\t2:9.1\tVi IMproved\n";
        let apps = parse_dpkg_query(output);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].uid, "apt:firefox");
        assert_eq!(apps[0].version.as_deref(), Some("128.0-1"));
        assert_eq!(apps[0].description.as_deref(), Some("Safe and easy web browser"));
        assert_eq!(
            apps[0].dry_run_cmd.as_ref().unwrap(),
            &vec!["apt-get", "remove", "-s", "firefox"]
        );
        assert_eq!(
            apps[0].uninstall_cmd,
            vec!["pkexec", "apt-get", "remove", "-y", "firefox"]
        );
    }

    #[test]
    fn parses_upgradable_rows_with_current_and_available_versions() {
        let fixture = include_str!("../../tests/fixtures/apt_upgradable.txt");
        let updates = parse_apt_upgradable(fixture);
        let firefox = updates.get("firefox").expect("firefox update");
        assert_eq!(firefox.current_version, "128.0+build1-0ubuntu1");
        assert_eq!(firefox.available_version, "129.0+build1-0ubuntu1");
        assert_eq!(
            firefox.update_cmd,
            vec!["pkexec", "apt-get", "install", "--only-upgrade", "-y", "firefox"]
        );
        let curl = updates.get("curl").expect("curl update");
        assert_eq!(curl.current_version, "8.5.0-2ubuntu10.1");
        assert_eq!(curl.available_version, "8.5.0-2ubuntu10.6");
        assert_eq!(updates.len(), 2);
    }

    #[test]
    fn parses_apt_simulation_removals() {
        let output = "NOTE: This is only a simulation!\nRemv firefox [128.0-1]\nRemv libfoo [1.0]\n";
        assert_eq!(parse_apt_get_sim(output), vec!["firefox", "libfoo"]);
    }
}
