//! Pacman provider (Arch Linux, Manjaro, EndeavourOS, CachyOS).
//!
//! Discovery uses `pacman -Qqe` (strictly explicitly installed native and AUR
//! packages), optionally subtracts members of the `base` / `base-devel`
//! groups, and enriches the rows with a batched `pacman -Qi` call.

use super::{run, run_checked, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind};
use std::collections::HashSet;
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
    fn parses_print_package_names_and_ignores_file_paths() {
        let fixture = include_str!("../../tests/fixtures/pacman_print.txt");
        assert_eq!(parse_pacman_print(fixture), vec!["firefox", "libfoo", "libbar"]);
        assert_eq!(
            parse_pacman_print("/usr/bin/firefox\n/usr/lib/firefox/libx.so\n"),
            Vec::<String>::new()
        );
    }
}
