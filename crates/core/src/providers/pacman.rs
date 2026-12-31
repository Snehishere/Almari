//! Pacman provider (Arch Linux, Manjaro, EndeavourOS, CachyOS).
//!
//! Discovery uses `pacman -Qqe` (strictly explicitly installed native and AUR
//! packages), optionally subtracts members of the `base` / `base-devel`
//! groups, and enriches the rows with a batched `pacman -Qi` call.

use super::{run, run_checked, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct PacmanProvider {
    runner: Arc<dyn CommandRunner>,
}

impl PacmanProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for PacmanProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for PacmanProvider {
    fn name(&self) -> &'static str {
        "Pacman"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("pacman")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let explicit_out =
            run_checked(self.runner.as_ref(), "pacman", &argv("pacman", &["-Qqe"]))?;
        let mut names = parse_pacman_qqe(&explicit_out.stdout);

        // Subtract packages that belong to the `base` / `base-devel` groups:
        // they are explicitly installed but form the distribution's base
        // system rather than user applications.
        let base_out = run(
            self.runner.as_ref(),
            "pacman",
            &argv("pacman", &["-Qgq", "base", "base-devel"]),
        );
        if let Ok(output) = base_out {
            let base = parse_pacman_group_members(&output.stdout);
            if !base.is_empty() {
                names.retain(|name| !base.contains(name));
            }
        }
        if names.is_empty() {
            return Ok(Vec::new());
        }

        // Batched metadata lookup. Failure is non-fatal: rows still list.
        let mut args: Vec<&str> = vec!["-Qi"];
        args.extend(names.iter().map(String::as_str));
        let info_out = run(self.runner.as_ref(), "pacman", &argv("pacman", &args)).ok();
        let info = info_out
            .as_ref()
            .map(|out| parse_pacman_qi(&out.stdout))
            .unwrap_or_default();

        let mut apps = Vec::with_capacity(names.len());
        for name in &names {
            let meta = info.iter().find(|row| &row.name == name);
            let app = InstalledApp::new(SourceKind::Pacman, name, name)
                .with_app_type(AppType::Cli)
                .with_optional_version(meta.and_then(|m| m.version.clone()))
                .with_optional_description(meta.and_then(|m| m.description.clone()))
                .with_optional_install_date(meta.and_then(|m| m.install_date.clone()))
                .with_origin("pacman (explicit)")
                .with_uninstall(vec![
                    "pkexec".to_string(),
                    "pacman".to_string(),
                    "-Rns".to_string(),
                    name.clone(),
                ])
                // `--print-format %n` makes the transaction preview parseable
                // as package names instead of raw file paths.
                .with_dry_run(Some(vec![
                    "pacman".to_string(),
                    "-Rns".to_string(),
                    "--print".to_string(),
                    "--print-format".to_string(),
                    "%n".to_string(),
                    name.clone(),
                ]));
            apps.push(app);
        }
        Ok(apps)
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        // Prefer `checkupdates` from pacman-contrib (works without touching
        // the sync database); fall back to the read-only `pacman -Qu`.
        let primary = run_update_check(self.runner.as_ref(), "checkupdates", &argv("checkupdates", &[]));
        let use_fallback = match primary {
            Ok(output) => {
                if output.success && !output.stdout.trim().is_empty() {
                    return Ok(parse_pacman_updates(&output.stdout));
                }
                // checkupdates exits 2 when there are no updates.
                if output.exit_code == Some(0) || output.exit_code == Some(2) {
                    return Ok(HashMap::new());
                }
                true
            }
            Err(err) if err.is_missing_program() => true,
            Err(err) => return Err(err),
        };
        if !use_fallback {
            return Ok(HashMap::new());
        }

        let command = argv("pacman", &["-Qu"]);
        match run_update_check(self.runner.as_ref(), "pacman", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_pacman_updates(&output.stdout))
                } else if output.exit_code == Some(1) && output.stderr.trim().is_empty() {
                    // `pacman -Qu` exits 1 with no output when up to date.
                    Ok(HashMap::new())
                } else {
                    Err(ProviderError::command("pacman", &output))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `checkupdates` / `pacman -Qu` rows:
///
/// ```text
/// firefox 133.0-1 -> 134.0-1
/// ```
pub fn parse_pacman_updates(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("::") || line.starts_with("==>") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 4 || tokens[2] != "->" {
            continue;
        }
        let name = tokens[0];
        if name.starts_with('-') || name.contains('/') {
            continue;
        }
        let old = tokens[1];
        let new = tokens[3];
        if let Some(info) = make_update_info(SourceKind::Pacman, name, old, new, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

/// Parse `pacman -Qqe` output: one explicit package name per line.
pub fn parse_pacman_qqe(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let name = raw_line.trim();
        if name.is_empty() || name.starts_with('#') || name.contains(char::is_whitespace) {
            continue;
        }
        if seen.insert(name.to_string()) {
            names.push(name.to_string());
        }
    }
    names
}

/// Parse `pacman -Qgq <group>...`: one package name per line.
pub fn parse_pacman_group_members(output: &str) -> HashSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.contains(char::is_whitespace))
        .map(str::to_string)
        .collect()
}

/// Metadata extracted from one `pacman -Qi` block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PacmanInfo {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub install_date: Option<String>,
}

/// Parse the blocks printed by `pacman -Qi` (English labels under `LC_ALL=C`).
pub fn parse_pacman_qi(output: &str) -> Vec<PacmanInfo> {
    let mut rows = Vec::new();
    let mut current = PacmanInfo::default();

    let flush = |current: &mut PacmanInfo, rows: &mut Vec<PacmanInfo>| {
        if !current.name.is_empty() {
            rows.push(std::mem::take(current));
        } else {
            *current = PacmanInfo::default();
        }
    };

    for raw_line in output.lines() {
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            flush(&mut current, &mut rows);
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Name" => current.name = value.to_string(),
            "Version" => {
                if !value.is_empty() {
                    current.version = Some(value.to_string());
                }
            }
            "Description" => {
                if !value.is_empty() && value != "None" {
                    current.description = Some(value.to_string());
                }
            }
            "Install Date" => {
                if !value.is_empty() && value != "None" {
                    current.install_date = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    flush(&mut current, &mut rows);
    rows
}

/// Parse the package names printed by
/// `pacman -Rns --print --print-format %n <pkg>`.
///
/// Plain `pacman -Rns --print` prints file paths; those are skipped so the
/// parser degrades gracefully if a caller supplies file-list output.
pub fn parse_pacman_print(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('/') {
            continue;
        }
        let Some(token) = line.split_whitespace().next() else {
            continue;
        };
        if token.contains('/') || token.starts_with('-') {
            continue;
        }
        if seen.insert(token.to_string()) {
            names.push(token.to_string());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qqe_and_subtracts_groups() {
        let explicit = "firefox\nvim\nbase\nbase-devel\npacman\nhyprland-git\n";
        let names = parse_pacman_qqe(explicit);
        assert_eq!(names, vec!["firefox", "vim", "base", "base-devel", "pacman", "hyprland-git"]);
        let base = parse_pacman_group_members("base\nbase-devel\n");
        assert_eq!(base.len(), 2);
        assert!(base.contains("base"));
        assert!(base.contains("base-devel"));
    }

    #[test]
    fn parses_qi_blocks() {
        let output = include_str!("../../tests/fixtures/pacman_qi.txt");
        let rows = parse_pacman_qi(output);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "firefox");
        assert_eq!(rows[0].version.as_deref(), Some("133.0-1"));
        assert_eq!(rows[0].description.as_deref(), Some("Fast, Private & Safe Web Browser"));
        assert_eq!(rows[1].name, "vim");
        assert_eq!(rows[2].description.as_deref(), Some("Command line editor"));
    }

    #[test]
    fn parses_update_rows_from_checkupdates_and_pacman_qu() {
        let fixture = include_str!("../../tests/fixtures/pacman_updates.txt");
        let updates = parse_pacman_updates(fixture);
        let firefox = updates.get("firefox").expect("firefox update");
        assert_eq!(firefox.current_version, "133.0-1");
        assert_eq!(firefox.available_version, "134.0-1");
        assert_eq!(
            firefox.update_cmd,
            vec!["pkexec", "pacman", "-S", "--needed", "--noconfirm", "firefox"]
        );
        assert!(updates.contains_key("linux"));
        assert_eq!(updates.len(), 2);
    }

    #[test]
    fn parses_print_package_names_and_ignores_file_paths() {
        let fixture = include_str!("../../tests/fixtures/pacman_print.txt");
        assert_eq!(parse_pacman_print(fixture), vec!["firefox", "libfoo", "libbar"]);
        assert_eq!(
            parse_pacman_print("/usr/bin/firefox\n/usr/lib/firefox/libx.so\n"),
            Vec::<String>::new()
        );
    }
}
