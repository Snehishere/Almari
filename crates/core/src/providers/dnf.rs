//! DNF / RPM provider (Fedora, RHEL, Alma, Rocky) with an rpm-ostree layer
//! fallback for immutable Fedora Silverblue / Bazzite / SteamOS systems.

use super::{run_update_check, strip_ansi, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, ExecError, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct DnfProvider {
    runner: Arc<dyn CommandRunner>,
}

impl DnfProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for DnfProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for DnfProvider {
    fn name(&self) -> &'static str {
        "DNF / RPM"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("dnf")
            || crate::exec::command_exists("dnf5")
            || crate::exec::command_exists("rpm-ostree")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        // Probe through the injected runner instead of the host PATH so
        // callers using a custom runner (verification, tests) are not
        // short-circuited by what happens to be installed on this machine.
        let mut dnf_error: Option<ProviderError> = None;
        let mut missing_error: Option<ProviderError> = None;

        for program in ["dnf", "dnf5"] {
            let command = argv(
                program,
                &[
                    "repoquery",
                    "--userinstalled",
                    "--qf",
                    "%{name}\\t%{version}\\t%{summary}\\n",
                ],
            );
            match self.runner.run(&command, crate::exec::DEFAULT_TIMEOUT) {
                Ok(output) => {
                    if output.success {
                        return Ok(parse_dnf_repoquery(&output.stdout, program));
                    }
                    let apps = parse_dnf_repoquery(&output.stdout, program);
                    if !apps.is_empty() {
                        return Ok(apps);
                    }
                    dnf_error = Some(ProviderError::command("dnf", &output));
                    break;
                }
                Err(err @ ExecError::NotFound { .. }) => {
                    missing_error = Some(ProviderError::from_exec(program, err));
                }
                Err(err) => {
                    dnf_error = Some(ProviderError::from_exec("dnf", err));
                    break;
                }
            }
        }

        // rpm-ostree layer fallback (immutable Fedora Silverblue / Bazzite /
        // SteamOS). A missing rpm-ostree is not an error if dnf already gave a
        // more specific failure.
        match scan_rpm_ostree(self.runner.as_ref()) {
            Ok(apps) => return Ok(apps),
            Err(err) if err.is_missing_program() => {
                if missing_error.is_none() {
                    missing_error = Some(err);
                }
            }
            Err(err) => return Err(err),
        }

        if let Some(err) = dnf_error {
            return Err(err);
        }
        Err(missing_error.unwrap_or_else(|| {
            ProviderError::unavailable("dnf", "neither dnf, dnf5 nor rpm-ostree was found")
        }))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        for program in ["dnf", "dnf5"] {
            let command = argv(program, &["check-update", "--quiet"]);
            match run_update_check(self.runner.as_ref(), "dnf", &command) {
                Ok(output) => {
                    // dnf exits 100 when updates are available and 0 when the
                    // system is up to date.
                    if output.exit_code == Some(100)
                        || output.success
                        || !output.stdout.trim().is_empty()
                    {
                        return Ok(parse_dnf_check_update(&output.stdout));
                    }
                    if output.stderr.trim().is_empty() {
                        return Ok(HashMap::new());
                    }
                    return Err(ProviderError::command("dnf", &output));
                }
                Err(err) if err.is_missing_program() => continue,
                Err(err) => return Err(err),
            }
        }
        // Missing dnf on an rpm-ostree system is not an update-check failure.
        Ok(HashMap::new())
    }
}

/// Parse the rows printed by `dnf check-update --quiet`:
///
/// ```text
/// bat.x86_64          0.27.0-1.fc45  updates
/// firefox.x86_64      134.0-1.fc45   updates
/// ```
///
/// dnf's `check-update` does not print the installed version, so
/// `current_version` is left empty and filled in from the scanned inventory by
/// [`crate::update::apply_update_map`].
pub fn parse_dnf_check_update(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in strip_ansi(output).lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("Last metadata")
            || line.starts_with("Security:")
            || line.starts_with("Obsoleting")
            || line.starts_with("Update")
            || line.starts_with("Loading")
        {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        let raw_name = tokens[0];
        if raw_name.starts_with('-')
            || raw_name.contains(':')
            || raw_name.contains('/')
            || raw_name.eq_ignore_ascii_case("package")
        {
            continue;
        }
        let name = strip_rpm_arch(raw_name);
        if !is_valid_package_name(&name) {
            continue;
        }
        let available = tokens[1].trim();
        if available.is_empty()
            || available.starts_with('-')
            || !available.chars().any(|c| c.is_ascii_digit())
        {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Dnf, &name, "", available, &[]) {
            updates.insert(name, info);
        }
    }
    updates
}

fn is_valid_package_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_whitespace)
}

/// Parse rows from `dnf repoquery --userinstalled --qf '%{name}\t%{version}\t%{summary}\n'`.
pub fn parse_dnf_repoquery(output: &str, program: &str) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for (name, version, summary) in parse_rpm_tsv(output) {
        if !seen.insert(name.clone()) {
            continue;
        }
        let app = InstalledApp::new(SourceKind::Dnf, &name, &name)
            .with_app_type(AppType::Cli)
            .with_optional_version(version)
            .with_optional_description(summary)
            .with_origin("dnf (user-installed)")
            .with_uninstall(vec![
                "pkexec".to_string(),
                program.to_string(),
                "remove".to_string(),
                "-y".to_string(),
                name.clone(),
            ])
            // Blueprint-specified dry run; the uninstall planner falls back to
            // `--assumeno` on dnf5 where this command requires root.
            .with_dry_run(Some(vec![
                program.to_string(),
                "remove".to_string(),
                "--setopt=tsflags=test".to_string(),
                name,
            ]));
        apps.push(app);
    }
    apps
}

fn parse_rpm_tsv(output: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let mut rows = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if !line.contains('\t') {
            continue;
        }
        let fields: Vec<&str> = line.splitn(3, '\t').collect();
        if fields.is_empty() {
            continue;
        }
        let name = fields[0].trim();
        if !is_valid_package_name(name) {
            continue;
        }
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
        rows.push((name.to_string(), version, summary));
    }
    rows
}

/// Parse layered package names from `rpm-ostree status --json`.
pub fn parse_rpm_ostree_status(json: &str) -> Result<Vec<String>, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|err| ProviderError::parse("rpm-ostree", err.to_string()))?;
    let Some(deployment) = value
        .get("deployments")
        .and_then(|d| d.as_array())
        .and_then(|d| d.first())
    else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for key in ["requested-packages", "requested-local-packages"] {
        if let Some(array) = deployment.get(key).and_then(|v| v.as_array()) {
            for item in array {
                if let Some(name) = item.as_str() {
                    if is_valid_package_name(name) && seen.insert(name.to_string()) {
                        names.push(name.to_string());
                    }
                }
            }
        }
    }
    Ok(names)
}

fn scan_rpm_ostree(runner: &dyn CommandRunner) -> Result<Vec<InstalledApp>, ProviderError> {
    let status_command = argv("rpm-ostree", &["status", "--json"]);
    let status = runner
        .run(&status_command, crate::exec::DEFAULT_TIMEOUT)
        .map_err(|err| ProviderError::from_exec("rpm-ostree", err))?;
    if !status.success && status.stdout.trim().is_empty() {
        return Err(ProviderError::command("rpm-ostree", &status));
    }
    let names = parse_rpm_ostree_status(&status.stdout)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }

    // Enrich versions/summaries with one batched rpm query.
    let mut metadata: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    let mut command = vec![
        "rpm".to_string(),
        "-q".to_string(),
        "--qf".to_string(),
        "%{name}\\t%{version}\\t%{summary}\\n".to_string(),
    ];
    command.extend(names.iter().cloned());
    if let Ok(output) = runner.run(&command, crate::exec::DEFAULT_TIMEOUT) {
        for (name, version, summary) in parse_rpm_tsv(&output.stdout) {
            metadata.insert(name, (version, summary));
        }
    }

    Ok(names
        .into_iter()
        .map(|name| {
            let (version, summary) = metadata.remove(&name).unwrap_or((None, None));
            InstalledApp::new(SourceKind::Dnf, &name, &name)
                .with_app_type(AppType::Cli)
                .with_optional_version(version)
                .with_optional_description(summary)
                .with_origin("rpm-ostree (layered)")
                .with_uninstall(vec![
                    "pkexec".to_string(),
                    "rpm-ostree".to_string(),
                    "override".to_string(),
                    "remove".to_string(),
                    name,
                ])
        })
        .collect())
}

fn strip_rpm_arch(token: &str) -> String {
    for suffix in [
        ".x86_64", ".i686", ".i586", ".noarch", ".aarch64", ".armv7hl", ".ppc64le", ".s390x",
        ".riscv64", ".src",
    ] {
        if let Some(stripped) = token.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    token.to_string()
}

/// Parse package names from the transaction preview printed by DNF
/// (`dnf remove --assumeno` or a test transaction).
pub fn parse_dnf_removals(output: &str) -> Vec<String> {
    let mut removals = Vec::new();
    let mut seen = HashSet::new();
    let mut in_block = false;

    for raw_line in strip_ansi(output).lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            in_block = false;
            continue;
        }
        if line == "Removing:"
            || line.starts_with("Removing unused dependencies:")
            || line.starts_with("Removing dependent packages:")
        {
            in_block = true;
            continue;
        }
        if line.starts_with("Transaction Summary")
            || line.starts_with("After this operation")
            || line.starts_with("Operation aborted")
            || line.starts_with("Is this ok")
            || line.starts_with("Total")
        {
            in_block = false;
            continue;
        }
        if !in_block {
            continue;
        }
        if line.starts_with("Package")
            || line.starts_with("Arch")
            || line.starts_with("---")
            || line.starts_with("===")
        {
            continue;
        }
        let Some(token) = line.split_whitespace().next() else {
            continue;
        };
        let name = strip_rpm_arch(token);
        if is_valid_package_name(&name) && seen.insert(name.clone()) {
            removals.push(name);
        }
    }
    removals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dnf_repoquery_rows() {
        let output = "7zip-standalone\t26.06\tStandalone version of 7-Zip\nbat\t0.26.1\tCat clone with wings\nbroken line without tabs\n";
        let apps = parse_dnf_repoquery(output, "dnf");
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].uid, "dnf:7zip-standalone");
        assert_eq!(apps[0].version.as_deref(), Some("26.06"));
        assert_eq!(apps[1].description.as_deref(), Some("Cat clone with wings"));
        assert_eq!(
            apps[1].uninstall_cmd,
            vec!["pkexec", "dnf", "remove", "-y", "bat"]
        );
        assert_eq!(
            apps[1].dry_run_cmd.as_ref().unwrap(),
            &vec!["dnf", "remove", "--setopt=tsflags=test", "bat"]
        );
    }

    #[test]
    fn parses_dnf5_assumeno_preview() {
        let output = "Package Arch   Version          Repository      Size
Removing:
 bat         x86_64 0:0.26.1-4.fc45  fedora       5.3 MiB
Removing unused dependencies:
 libgit2_1.9 x86_64 0:1.9.8-1.fc45   updates      1.4 MiB
 libssh2     x86_64 0:1.11.1-10.fc45 fedora     334.6 KiB

Transaction Summary:
 Removing:           4 packages

Operation aborted by the user.
";
        assert_eq!(
            parse_dnf_removals(output),
            vec!["bat", "libgit2_1.9", "libssh2"]
        );
    }

    #[test]
    fn parses_check_update_rows_with_arch_suffixes() {
        let fixture = include_str!("../../tests/fixtures/dnf_check_update.txt");
        let updates = parse_dnf_check_update(fixture);
        let bat = updates.get("bat").expect("bat update");
        assert_eq!(bat.available_version, "0.27.0-1.fc45");
        assert_eq!(
            bat.update_cmd,
            vec!["pkexec", "dnf", "upgrade", "-y", "bat"]
        );
        assert!(bat.requires_elevation);
        assert!(!bat.is_userspace);
        assert!(updates.contains_key("firefox"));
        assert_eq!(updates.len(), 2);
    }

    #[test]
    fn parses_rpm_ostree_status() {
        let json = r#"{"deployments":[{"requested-packages":["htop","vim"],"requested-local-packages":["mytool"]}]}"#;
        assert_eq!(
            parse_rpm_ostree_status(json).unwrap(),
            vec!["htop", "vim", "mytool"]
        );
    }
}
