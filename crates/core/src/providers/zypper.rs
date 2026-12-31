//! Zypper provider (openSUSE Tumbleweed & Leap, SLES).
//!
//! `zypper search --installed-only --type package` prints a table whose `S`
//! column is `i+` for packages the user explicitly requested and `i` for
//! automatic dependencies. Only `i+` rows are user-facing applications; the
//! `--type package` filter already excludes patterns and products.

use super::{run, run_checked, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, find_in_path, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct ZypperProvider {
    runner: Arc<dyn CommandRunner>,
}

impl ZypperProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for ZypperProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for ZypperProvider {
    fn name(&self) -> &'static str {
        "Zypper"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("zypper")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let command = argv(
            "zypper",
            &[
                "--non-interactive",
                "search",
                "--installed-only",
                "--type",
                "package",
            ],
        );
        let output = run_checked(self.runner.as_ref(), "zypper", &command)?;
        let rows = parse_zypper_search(&output.stdout);
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        // openSUSE systems are RPM based; enrich versions and summaries from
        // the local RPM database in one tolerant batched call.
        let mut rpm_meta: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        if find_in_path("rpm").is_some() {
            let mut args: Vec<String> = vec![
                "-q".to_string(),
                "--qf".to_string(),
                "%{name}\t%{version}\t%{summary}\n".to_string(),
            ];
            args.extend(rows.iter().map(|row| row.name.clone()));
            let mut full = vec!["rpm".to_string()];
            full.extend(args);
            if let Ok(out) = run(self.runner.as_ref(), "rpm", &full) {
                for line in out.stdout.lines() {
                    let fields: Vec<&str> = line.splitn(3, '\t').collect();
                    let Some(name) = fields.first().map(|s| s.trim()).filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let version = fields
                        .get(1)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let summary = fields
                        .get(2)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    rpm_meta.insert(name.to_string(), (version, summary));
                }
            }
        }

        Ok(rows
            .into_iter()
            .map(|row| {
                let (version, rpm_summary) = rpm_meta.remove(&row.name).unwrap_or((None, None));
                let summary = row.summary.clone().or(rpm_summary);
                InstalledApp::new(SourceKind::Zypper, &row.name, &row.name)
                    .with_app_type(AppType::Cli)
                    .with_optional_version(version)
                    .with_optional_description(summary)
                    .with_origin("zypper (user-installed)")
                    .with_uninstall(vec![
                        "pkexec".to_string(),
                        "zypper".to_string(),
                        "remove".to_string(),
                        "-y".to_string(),
                        row.name.clone(),
                    ])
                    .with_dry_run(Some(vec![
                        "zypper".to_string(),
                        "--non-interactive".to_string(),
                        "remove".to_string(),
                        "--dry-run".to_string(),
                        row.name,
                    ]))
            })
            .collect())
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("zypper", &["--non-interactive", "list-updates"]);
        match run_update_check(self.runner.as_ref(), "zypper", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_zypper_list_updates(&output.stdout))
                } else if output.stderr.trim().is_empty() {
                    Ok(HashMap::new())
                } else {
                    Err(ProviderError::command("zypper", &output))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `zypper --non-interactive list-updates` table rows.
///
/// ```text
/// S | Repository | Name    | Current Version | Available Version | Arch
/// --+------------+---------+-----------------+-------------------+-------
/// v | repo-oss   | firefox | 128.0-1         | 129.0-1           | x86_64
/// ```
pub fn parse_zypper_list_updates(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    let mut name_idx = 2usize;
    let mut current_idx = 3usize;
    let mut available_idx = 4usize;
    for raw_line in output.lines() {
        let line = raw_line.trim_end();
        if !line.contains('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.iter().any(|cell| cell.eq_ignore_ascii_case("Name"))
            && cells
                .iter()
                .any(|cell| cell.eq_ignore_ascii_case("Current Version"))
        {
            for (idx, cell) in cells.iter().enumerate() {
                if cell.eq_ignore_ascii_case("Name") {
                    name_idx = idx;
                } else if cell.eq_ignore_ascii_case("Current Version") {
                    current_idx = idx;
                } else if cell.eq_ignore_ascii_case("Available Version") {
                    available_idx = idx;
                }
            }
            continue;
        }
        if cells.len() <= available_idx.max(name_idx).max(current_idx) {
            continue;
        }
        if cells.iter().all(|cell| cell.is_empty() || cell.starts_with('-')) {
            continue;
        }
        let name = cells[name_idx];
        if name.is_empty()
            || name.eq_ignore_ascii_case("Name")
            || name.contains(char::is_whitespace)
        {
            continue;
        }
        let current = cells[current_idx];
        let available = cells[available_idx];
        if available.is_empty() || available == current {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Zypper, name, current, available, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

/// One user-installed package row from the zypper search table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZypperRow {
    pub name: String,
    pub summary: Option<String>,
}

/// Parse `zypper search --installed-only --type package` table output.
///
/// ```text
/// S  | Name        | Summary                       | Type
/// ---+-------------+-------------------------------+--------
/// i+ | firefox     | Mozilla Firefox Web Browser   | package
/// i  | libfoo      | Automatic dependency          | package
/// ```
pub fn parse_zypper_search(output: &str) -> Vec<ZypperRow> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end();
        if !line.contains('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() < 3 {
            continue;
        }
        // Locked packages may render as `i+` with a lock marker suffix; the
        // leading status token is what matters.
        let status = cells[0].split_whitespace().next().unwrap_or("");
        if status != "i+" {
            continue;
        }
        let name = cells[1];
        if name.is_empty()
            || name.eq_ignore_ascii_case("Name")
            || name.contains(char::is_whitespace)
            || name.starts_with('-')
        {
            continue;
        }
        let kind = cells.get(3).copied().unwrap_or("package");
        if !kind.is_empty() && !kind.eq_ignore_ascii_case("package") {
            continue;
        }
        if !seen.insert(name.to_string()) {
            continue;
        }
        let summary = cells[2].trim();
        rows.push(ZypperRow {
            name: name.to_string(),
            summary: (!summary.is_empty() && summary != "None").then(|| summary.to_string()),
        });
    }
    rows
}

/// Parse the package names listed by `zypper remove --dry-run <pkg>`:
///
/// ```text
/// The following 3 packages are going to be REMOVED:
///   firefox  libfoo  libbar
///
/// 3 packages to remove.
/// ```
pub fn parse_zypper_remove_sim(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut in_block = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if in_block {
                break;
            }
            continue;
        }
        if !in_block {
            let lower = line.to_ascii_lowercase();
            if lower.contains("going to be removed") && lower.starts_with("the following") {
                in_block = true;
            }
            continue;
        }
        // End of the list: summary sentence or interactive prompt.
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("continue?")
            || lower.ends_with("to remove.")
            || lower.ends_with("to remove")
            || lower.contains("packages to remove")
            || lower.contains("package to remove")
            || lower.starts_with("after the operation")
        {
            break;
        }
        if line.starts_with('-') || line.starts_with('>') {
            continue;
        }
        for token in line.split_whitespace() {
            let name = token.trim_matches(|c| c == ',' || c == ';');
            if name.is_empty() || name.contains('/') {
                continue;
            }
            if seen.insert(name.to_string()) {
                names.push(name.to_string());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_search_table_and_keeps_only_user_requested() {
        let output = include_str!("../../tests/fixtures/zypper_search.txt");
        let rows = parse_zypper_search(output);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["firefox", "htop", "nano"]);
        assert_eq!(rows[0].summary.as_deref(), Some("Mozilla Firefox Web Browser"));
        assert!(rows[1].summary.is_none());
    }

    #[test]
    fn parses_list_updates_table() {
        let fixture = include_str!("../../tests/fixtures/zypper_list_updates.txt");
        let updates = parse_zypper_list_updates(fixture);
        let firefox = updates.get("firefox").expect("firefox update");
        assert_eq!(firefox.current_version, "128.0-1");
        assert_eq!(firefox.available_version, "129.0-1");
        assert_eq!(
            firefox.update_cmd,
            vec!["pkexec", "zypper", "--non-interactive", "update", "firefox"]
        );
        assert_eq!(updates.len(), 2);
        assert!(updates.contains_key("curl"));
    }

    #[test]
    fn parses_remove_simulation_block() {
        let output = include_str!("../../tests/fixtures/zypper_remove_sim.txt");
        let names = parse_zypper_remove_sim(output);
        assert_eq!(names, vec!["firefox", "libfoo", "libbar"]);
    }

    #[test]
    fn handles_singular_and_abbreviated_simulation() {
        let output = "Loading repository data...\nThe following 1 package is going to be REMOVED:\n  nano\n\n1 package to remove.\n";
        assert_eq!(parse_zypper_remove_sim(output), vec!["nano"]);
    }

    #[test]
    fn scan_builds_non_interactive_dry_run_and_pkexec_uninstall() {
        use crate::exec::{CommandOutput, ExecError};
        use std::sync::Mutex;
        use std::time::Duration;

        struct Mock {
            calls: Arc<Mutex<Vec<Vec<String>>>>,
        }
        impl CommandRunner for Mock {
            fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, ExecError> {
                self.calls.lock().unwrap().push(argv.to_vec());
                let stdout = match argv.first().map(String::as_str) {
                    Some("zypper") => include_str!("../../tests/fixtures/zypper_search.txt").to_string(),
                    Some("rpm") => "firefox\t128.0\tMozilla Firefox Web Browser\n".to_string(),
                    _ => String::new(),
                };
                Ok(CommandOutput {
                    program: argv.first().cloned().unwrap_or_default(),
                    args: argv.iter().skip(1).cloned().collect(),
                    exit_code: Some(0),
                    success: true,
                    stdout,
                    stderr: String::new(),
                })
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let provider = ZypperProvider::with_runner(Arc::new(Mock { calls: calls.clone() }));
        let apps = provider.scan().unwrap();
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["firefox", "htop", "nano"]);

        let firefox = &apps[0];
        assert_eq!(firefox.version.as_deref(), Some("128.0"));
        assert_eq!(firefox.description.as_deref(), Some("Mozilla Firefox Web Browser"));
        assert_eq!(
            firefox.uninstall_cmd,
            vec!["pkexec", "zypper", "remove", "-y", "firefox"]
        );
        assert_eq!(
            firefox.dry_run_cmd.as_ref().unwrap(),
            &vec!["zypper", "--non-interactive", "remove", "--dry-run", "firefox"]
        );
        // nano kept the summary from the search table; htop had none.
        assert_eq!(apps[1].description, None);
        assert_eq!(apps[2].description.as_deref(), Some("Command line editor"));

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded[0], vec!["zypper", "--non-interactive", "search", "--installed-only", "--type", "package"]);
        assert_eq!(recorded[1][0], "rpm");
        assert!(recorded[1].contains(&"firefox".to_string()));
    }
}
