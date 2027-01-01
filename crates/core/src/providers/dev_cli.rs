//! Developer-ecosystem CLI providers: Cargo, pipx, npm (global), Homebrew and
//! mise.
//!
//! All five expose one explicitly-installed package list with no dependency
//! noise, so discovery is a single command per tool plus tolerant parsing of
//! the documented output format.

use super::{run, run_checked, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, find_in_path, is_executable_file, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use crate::paths::home_dir;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Cargo
// ---------------------------------------------------------------------------

pub struct CargoProvider {
    runner: Arc<dyn CommandRunner>,
}

impl CargoProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for CargoProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for CargoProvider {
    fn name(&self) -> &'static str {
        "Cargo"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("cargo")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let output = run_checked(
            self.runner.as_ref(),
            "cargo",
            &argv("cargo", &["install", "--list"]),
        )?;
        Ok(build_cargo_apps(&parse_cargo_install_list(&output.stdout)))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        // `cargo install-update -l` comes from the optional cargo-update
        // helper; when it is absent or fails we degrade gracefully to "no
        // updates known" instead of surfacing an error.
        let command = argv("cargo", &["install-update", "-l"]);
        match run_update_check(self.runner.as_ref(), "cargo", &command) {
            Ok(output) => {
                if output.success || !output.stdout.trim().is_empty() {
                    Ok(parse_cargo_install_update_list(&output.stdout))
                } else {
                    Ok(HashMap::new())
                }
            }
            Err(ProviderError::Timeout { .. }) => Err(ProviderError::Timeout {
                provider: "cargo".to_string(),
                seconds: crate::providers::UPDATE_CHECK_TIMEOUT.as_secs(),
            }),
            Err(_) => Ok(HashMap::new()),
        }
    }
}

/// Parse the table printed by `cargo install-update -l`:
///
/// ```text
/// Package  Installed  Latest  Needs update
/// bat      0.26.1     0.27.0  Yes
/// ```
pub fn parse_cargo_install_update_list(output: &str) -> HashMap<String, UpdateInfo> {
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('-')
            || line.starts_with("Polling")
            || line.starts_with("Fetching")
        {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let name = tokens[0];
        if name.eq_ignore_ascii_case("Package") || name.eq_ignore_ascii_case("Name") {
            continue;
        }
        let installed = tokens[1].trim_start_matches('v');
        let latest = tokens[2].trim_start_matches('v');
        let needs_update = tokens
            .get(3)
            .map(|value| value.eq_ignore_ascii_case("yes"))
            .unwrap_or_else(|| latest != installed);
        if !needs_update || latest.is_empty() {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Cargo, name, installed, latest, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    updates
}

/// One crate from `cargo install --list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoCrate {
    pub name: String,
    pub version: Option<String>,
    pub binaries: Vec<String>,
}

/// Parse `cargo install --list`:
///
/// ```text
/// bat v0.26.1:
///     bat
/// cargo-edit v0.12.3 (/home/user/cargo-edit):
///     cargo-add
///     cargo-rm
/// ```
pub fn parse_cargo_install_list(output: &str) -> Vec<CargoCrate> {
    let mut crates: Vec<CargoCrate> = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            // Continuation line: binary installed by the current crate.
            if let Some(current) = crates.last_mut() {
                let bin = line.trim();
                // Skip metadata fragments such as `(url#rev)` if wrapped.
                if !bin.is_empty()
                    && !bin.starts_with('(')
                    && !bin.contains(char::is_whitespace)
                {
                    current.binaries.push(bin.to_string());
                }
            }
            continue;
        }
        // Header line: `<crate> v<version>:` (possibly followed by source).
        let header = line.trim().trim_end_matches(':').trim_end();
        let mut tokens = header.split_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let second = tokens.next().unwrap_or("");
        let version = second
            .strip_prefix('v')
            .filter(|v| v.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false))
            .map(str::to_string);
        crates.push(CargoCrate {
            name: name.to_string(),
            version,
            binaries: Vec::new(),
        });
    }
    crates
}

fn cargo_bin_dir() -> PathBuf {
    match std::env::var_os("CARGO_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join("bin"),
        _ => home_dir().join(".cargo/bin"),
    }
}

fn build_cargo_apps(crates: &[CargoCrate]) -> Vec<InstalledApp> {
    let bin_dir = cargo_bin_dir();
    crates
        .iter()
        .map(|krate| {
            let exec_candidate = krate
                .binaries
                .iter()
                .map(|bin| bin_dir.join(bin))
                .find(|path| is_executable_file(path))
                .map(|path| path.to_string_lossy().into_owned());
            InstalledApp::new(SourceKind::Cargo, &krate.name, &krate.name)
                .with_app_type(AppType::Cli)
                .with_optional_version(krate.version.clone())
                .with_optional_exec_path(exec_candidate)
                .with_origin("cargo (installed)")
                .with_uninstall(vec![
                    "cargo".to_string(),
                    "uninstall".to_string(),
                    krate.name.clone(),
                ])
        })
        .collect()
}

// ---------------------------------------------------------------------------
// pipx
// ---------------------------------------------------------------------------

pub struct PipxProvider {
    runner: Arc<dyn CommandRunner>,
}

impl PipxProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for PipxProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for PipxProvider {
    fn name(&self) -> &'static str {
        "pipx"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("pipx")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        // Preferred: structured JSON from `pipx list --json`.
        let json_command = argv("pipx", &["list", "--json"]);
        if let Ok(output) = self.runner.run(&json_command, crate::exec::DEFAULT_TIMEOUT) {
            if output.success && !output.stdout.trim().is_empty() {
                if let Ok(entries) = parse_pipx_json(&output.stdout) {
                    return Ok(build_pipx_apps(&entries));
                }
            }
        }
        // Fallback for old pipx versions: `pipx list --short`.
        let output = run_checked(
            self.runner.as_ref(),
            "pipx",
            &argv("pipx", &["list", "--short"]),
        )?;
        Ok(build_pipx_apps(&parse_pipx_short(&output.stdout)))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        // pipx has no built-in "outdated" command, so read the installed
        // tools from `pipx list --json` and compare each against the PyPI
        // JSON API via curl. Everything is best-effort: missing curl, no
        // network, parse failures or timeouts degrade to "no updates known".
        let command = argv("pipx", &["list", "--json"]);
        let output = match run_update_check(self.runner.as_ref(), "pipx", &command) {
            Ok(output) if output.success => output,
            Ok(_) | Err(_) => return Ok(HashMap::new()),
        };
        let entries = match parse_pipx_json(&output.stdout) {
            Ok(entries) => entries,
            Err(_) => return Ok(HashMap::new()),
        };
        if entries.is_empty() || !crate::exec::command_exists("curl") {
            return Ok(HashMap::new());
        }
        let mut updates = HashMap::new();
        for entry in entries.iter().take(64) {
            let Some(current) = entry.version.as_deref().filter(|v| !v.is_empty()) else {
                continue;
            };
            if !entry
                .package_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                continue;
            }
            let url = format!(
                "https://pypi.org/pypi/{}/json",
                entry.package_name
            );
            let curl = vec![
                "curl".to_string(),
                "-fsSL".to_string(),
                "--max-time".to_string(),
                "8".to_string(),
                url,
            ];
            let Ok(response) = self
                .runner
                .run(&curl, std::time::Duration::from_secs(8))
            else {
                continue;
            };
            if !response.success {
                continue;
            }
            let Some(latest) = parse_pypi_latest_version(&response.stdout) else {
                continue;
            };
            if latest == current {
                continue;
            }
            if let Some(info) = make_update_info(
                SourceKind::Pipx,
                &entry.venv,
                current,
                latest,
                &[],
            ) {
                updates.insert(entry.venv.clone(), info);
            }
        }
        Ok(updates)
    }
}

/// Extract `info.version` from the PyPI JSON API payload.
pub fn parse_pypi_latest_version(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    value
        .get("info")
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

/// One pipx-managed virtual environment / tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipxEntry {
    /// Name of the virtualenv (used for `pipx uninstall`).
    pub venv: String,
    pub package_name: String,
    pub version: Option<String>,
    pub apps: Vec<String>,
    pub app_paths: Vec<String>,
}

/// Parse `pipx list --json` across the schema versions pipx has shipped:
/// `{"venvs": {"<venv>": {"metadata": {"main_package": {...}}}}}` and the
/// flatter `{"<venv>": {"main_package": {...}}}` shape.
pub fn parse_pipx_json(json: &str) -> Result<Vec<PipxEntry>, String> {
    let root: Value = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let containers: Vec<&serde_json::Map<String, Value>> = match root.get("venvs").and_then(Value::as_object) {
        Some(map) => vec![map],
        None => root
            .as_object()
            .map(|map| vec![map])
            .unwrap_or_default(),
    };

    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for map in containers {
        for (venv_name, value) in map {
            if !value.is_object() || venv_name == "environment" {
                continue;
            }
            let main = value
                .get("metadata")
                .and_then(|meta| meta.get("main_package"))
                .or_else(|| value.get("main_package"))
                .unwrap_or(value);
            let package_name = main
                .get("package_name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(venv_name);
            let version = main
                .get("package_version")
                .and_then(Value::as_str)
                .or_else(|| value.get("package_version").and_then(Value::as_str))
                .filter(|version| !version.is_empty())
                .map(str::to_string);
            let apps = string_array(main.get("apps").or_else(|| value.get("apps")));
            let app_paths = string_array(
                main.get("app_paths")
                    .or_else(|| value.get("app_paths")),
            );
            if !seen.insert(venv_name.clone()) {
                continue;
            }
            entries.push(PipxEntry {
                venv: venv_name.clone(),
                package_name: package_name.to_string(),
                version,
                apps,
                app_paths,
            });
        }
    }
    entries.sort_by(|a, b| a.venv.cmp(&b.venv));
    Ok(entries)
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Parse `pipx list --short`: one tool per line, `<name> <version>`.
pub fn parse_pipx_short(output: &str) -> Vec<PipxEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        if name.starts_with('-') || name.eq_ignore_ascii_case("venvs") {
            continue;
        }
        if !seen.insert(name.to_string()) {
            continue;
        }
        let version = tokens
            .next()
            .map(|v| v.trim_start_matches('v'))
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        entries.push(PipxEntry {
            venv: name.to_string(),
            package_name: name.to_string(),
            version,
            apps: Vec::new(),
            app_paths: Vec::new(),
        });
    }
    entries.sort_by(|a, b| a.venv.cmp(&b.venv));
    entries
}

fn pipx_data_dir() -> PathBuf {
    match std::env::var_os("PIPX_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => home_dir().join(".local/share/pipx"),
    }
}

fn build_pipx_apps(entries: &[PipxEntry]) -> Vec<InstalledApp> {
    let data_dir = pipx_data_dir();
    let local_bin = home_dir().join(".local/bin");
    entries
        .iter()
        .map(|entry| {
            // Prefer the real venv executable (that is what pipx shims point
            // at); fall back to the shim in ~/.local/bin.
            let mut candidates: Vec<PathBuf> = entry.app_paths.iter().map(PathBuf::from).collect();
            let bin_names: Vec<String> = if entry.apps.is_empty() {
                vec![entry.venv.clone()]
            } else {
                entry.apps.clone()
            };
            for app in &bin_names {
                candidates.push(local_bin.join(app));
                candidates.push(data_dir.join("venvs").join(&entry.venv).join("bin").join(app));
            }
            let exec_candidate = candidates
                .iter()
                .find(|path| is_executable_file(path))
                .map(|path| path.to_string_lossy().into_owned());
            InstalledApp::new(SourceKind::Pipx, &entry.venv, &entry.package_name)
                .with_app_type(AppType::Cli)
                .with_optional_version(entry.version.clone())
                .with_optional_exec_path(exec_candidate)
                .with_origin("pipx (isolated venv)")
                .with_uninstall(vec![
                    "pipx".to_string(),
                    "uninstall".to_string(),
                    entry.venv.clone(),
                ])
        })
        .collect()
}

// ---------------------------------------------------------------------------
// npm (global)
// ---------------------------------------------------------------------------

pub struct NpmProvider {
    runner: Arc<dyn CommandRunner>,
}

impl NpmProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for NpmProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for NpmProvider {
    fn name(&self) -> &'static str {
        "npm"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("npm")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let command = argv("npm", &["list", "-g", "--depth=0", "--json"]);
        let output = run(self.runner.as_ref(), "npm", &command)?;
        // `npm list -g` often exits non-zero when unrelated peer/global
        // dependency warnings exist, while still printing valid JSON.
        let parsed = parse_npm_global_json(&output.stdout);
        match parsed {
            Ok(packages) => Ok(build_npm_apps(&packages)),
            Err(parse_error) => {
                if !output.success {
                    Err(ProviderError::command("npm", &output))
                } else {
                    Err(ProviderError::parse("npm", parse_error))
                }
            }
        }
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("npm", &["outdated", "-g", "--json"]);
        match run_update_check(self.runner.as_ref(), "npm", &command) {
            Ok(output) => {
                // npm exits 1 when outdated packages exist; the JSON on stdout
                // is still valid.
                if output.stdout.trim().is_empty() {
                    if output.success || output.exit_code == Some(1) {
                        Ok(HashMap::new())
                    } else if output.stderr.trim().is_empty() {
                        Ok(HashMap::new())
                    } else {
                        Err(ProviderError::command("npm", &output))
                    }
                } else {
                    parse_npm_outdated_json(&output.stdout)
                        .map_err(|err| ProviderError::parse("npm", err))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `npm outdated -g --json`:
///
/// ```json
/// {"typescript": {"current": "5.4.0", "wanted": "5.5.0", "latest": "5.6.2"}}
/// ```
pub fn parse_npm_outdated_json(output: &str) -> Result<HashMap<String, UpdateInfo>, String> {
    let value: Value = serde_json::from_str(output).map_err(|err| err.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("expected a JSON object of outdated packages".to_string());
    };
    let mut updates = HashMap::new();
    for (name, info) in object {
        if name.is_empty() || matches!(name.as_str(), "npm" | "corepack") {
            continue;
        }
        let current = info
            .get("current")
            .and_then(Value::as_str)
            .unwrap_or("");
        let available = info
            .get("latest")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .or_else(|| info.get("wanted").and_then(Value::as_str))
            .unwrap_or("");
        if available.is_empty() || available == current {
            continue;
        }
        if let Some(update) = make_update_info(SourceKind::Npm, name, current, available, &[]) {
            updates.insert(name.clone(), update);
        }
    }
    Ok(updates)
}

/// One globally installed npm package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpmPackage {
    pub name: String,
    pub version: Option<String>,
    /// Global `bin` directory derived from npm's reported library `path`.
    pub bin_dir: Option<PathBuf>,
}

/// Parse `npm list -g --depth=0 --json`, skipping npm's bundled `npm` and
/// `corepack` entries.
pub fn parse_npm_global_json(output: &str) -> Result<Vec<NpmPackage>, String> {
    let value: Value = serde_json::from_str(output).map_err(|err| err.to_string())?;
    let global_bin_dir = value
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
        .map(npm_bin_dir);

    let mut packages = Vec::new();
    let mut seen = HashSet::new();
    if let Some(deps) = value.get("dependencies").and_then(Value::as_object) {
        for (name, info) in deps {
            if matches!(name.as_str(), "npm" | "corepack") {
                continue;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            let version = info
                .get("version")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            packages.push(NpmPackage {
                name: name.clone(),
                version,
                bin_dir: global_bin_dir.clone(),
            });
        }
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(packages)
}

/// Derive the global executable directory from the library path reported by
/// `npm list -g --json` (`"path"`).
///
/// npm reports the global `node_modules` directory, for example
/// `/home/user/.nvm/versions/node/v22.11.0/lib/node_modules` or
/// `/usr/local/lib/node_modules`. Global binaries live in the prefix's `bin`
/// directory (`.../v22.11.0/bin`, `/usr/local/bin`), so strip the trailing
/// `node_modules` and its `lib`/`lib64` parent before appending `bin`.
pub fn npm_bin_dir(reported: &str) -> PathBuf {
    let path = Path::new(reported);
    let mut prefix = path;
    if path.file_name().and_then(|name| name.to_str()) == Some("node_modules") {
        if let Some(parent) = path.parent() {
            prefix = parent;
            if matches!(
                parent.file_name().and_then(|name| name.to_str()),
                Some("lib" | "lib64")
            ) {
                if let Some(root) = parent.parent() {
                    prefix = root;
                }
            }
        }
    }
    prefix.join("bin")
}

fn npm_exec_candidate(package: &NpmPackage) -> Option<String> {
    let leaf = package.name.rsplit('/').next().unwrap_or(&package.name);
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(bin_dir) = &package.bin_dir {
        roots.push(bin_dir.clone());
    }
    if let Some(nvm_bin) = std::env::var_os("NVM_BIN") {
        roots.push(PathBuf::from(nvm_bin));
    }
    roots.push(home_dir().join(".npm-global/bin"));
    roots.push(PathBuf::from("/usr/local/bin"));
    roots.push(PathBuf::from("/usr/bin"));
    for root in roots {
        for candidate_name in [leaf, package.name.as_str()] {
            if candidate_name.contains('/') {
                continue;
            }
            let path = root.join(candidate_name);
            if is_executable_file(&path) {
                return Some(path.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn build_npm_apps(packages: &[NpmPackage]) -> Vec<InstalledApp> {
    packages
        .iter()
        .map(|package| {
            InstalledApp::new(SourceKind::Npm, &package.name, &package.name)
                .with_app_type(AppType::Cli)
                .with_optional_version(package.version.clone())
                .with_optional_exec_path(npm_exec_candidate(package))
                .with_origin("npm (global)")
                .with_uninstall(vec![
                    "npm".to_string(),
                    "uninstall".to_string(),
                    "-g".to_string(),
                    package.name.clone(),
                ])
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Homebrew (Linuxbrew)
// ---------------------------------------------------------------------------

pub struct HomebrewProvider {
    runner: Arc<dyn CommandRunner>,
}

impl HomebrewProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for HomebrewProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for HomebrewProvider {
    fn name(&self) -> &'static str {
        "Homebrew"
    }

    fn is_available(&self) -> bool {
        brew_program().is_some()
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let program = brew_program().unwrap_or_else(|| "brew".to_string());
        let rows = self.scan_rows(&program)?;
        let prefix = Path::new(&program)
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        Ok(build_brew_apps(&rows, &program, prefix.as_deref()))
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let program = brew_program().unwrap_or_else(|| "brew".to_string());
        let command = vec![
            program,
            "outdated".to_string(),
            "--json=v2".to_string(),
        ];
        match run_update_check(self.runner.as_ref(), "brew", &command) {
            Ok(output) => {
                if output.stdout.trim().is_empty() {
                    if output.success || output.stderr.trim().is_empty() {
                        Ok(HashMap::new())
                    } else {
                        Err(ProviderError::command("brew", &output))
                    }
                } else {
                    parse_brew_outdated_json(&output.stdout)
                        .map_err(|err| ProviderError::parse("brew", err))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }
}

/// Parse `brew outdated --json=v2`:
///
/// ```json
/// {"formulae": [{"name": "bat", "installed_versions": ["0.26.1"], "current_version": "0.27.0"}], "casks": []}
/// ```
pub fn parse_brew_outdated_json(output: &str) -> Result<HashMap<String, UpdateInfo>, String> {
    let value: Value = serde_json::from_str(output).map_err(|err| err.to_string())?;
    let Some(formulae) = value
        .get("formulae")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
    else {
        return Ok(HashMap::new());
    };
    let mut updates = HashMap::new();
    for formula in formulae {
        let Some(name) = formula.get("name").and_then(Value::as_str) else {
            continue;
        };
        let current = formula
            .get("installed_versions")
            .and_then(Value::as_array)
            .and_then(|versions| versions.first())
            .and_then(Value::as_str)
            .unwrap_or("");
        let available = formula
            .get("current_version")
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.is_empty() || available.is_empty() {
            continue;
        }
        if let Some(info) = make_update_info(SourceKind::Homebrew, name, current, available, &[]) {
            updates.insert(name.to_string(), info);
        }
    }
    Ok(updates)
}

impl HomebrewProvider {
    /// Discover explicitly installed top-level formulae and their versions.
    ///
    /// Homebrew's `brew leaves --installed-on-request` returns only formulae
    /// the user asked for (no dependencies). Versions are joined from
    /// `brew list --versions`. Homebrew releases without that `leaves` option
    /// fall back to `brew list --versions --formula`, then to the older plain
    /// `brew list --versions` (which also works on releases predating
    /// `--formula`).
    fn scan_rows(&self, program: &str) -> Result<Vec<(String, Option<String>)>, ProviderError> {
        let leaves_cmd = vec![
            program.to_string(),
            "leaves".to_string(),
            "--installed-on-request".to_string(),
        ];
        if let Ok(out) = self.runner.run(&leaves_cmd, crate::exec::DEFAULT_TIMEOUT) {
            if out.success {
                let leaves = parse_brew_leaves(&out.stdout);
                if leaves.is_empty() {
                    return Ok(Vec::new());
                }
                let versions_cmd = vec![
                    program.to_string(),
                    "list".to_string(),
                    "--versions".to_string(),
                ];
                let mut versions: HashMap<String, Option<String>> = HashMap::new();
                if let Ok(vout) = self.runner.run(&versions_cmd, crate::exec::DEFAULT_TIMEOUT) {
                    if vout.success || !vout.stdout.trim().is_empty() {
                        for (name, version) in parse_brew_list_versions(&vout.stdout) {
                            versions.insert(name, version);
                        }
                    }
                }
                return Ok(leaves
                    .into_iter()
                    .map(|name| {
                        let version = versions.get(&name).cloned().flatten();
                        (name, version)
                    })
                    .collect());
            }
        }

        // Fallback path for older Homebrew releases.
        let mut last_error: Option<ProviderError> = None;
        for args in [
            ["list", "--versions", "--formula"].as_slice(),
            ["list", "--versions"].as_slice(),
        ] {
            let mut cmd = vec![program.to_string()];
            cmd.extend(args.iter().map(|arg| (*arg).to_string()));
            match self.runner.run(&cmd, crate::exec::DEFAULT_TIMEOUT) {
                Ok(out) if out.success || !out.stdout.trim().is_empty() => {
                    return Ok(parse_brew_list_versions(&out.stdout));
                }
                Ok(out) => last_error = Some(ProviderError::command("brew", &out)),
                Err(err) => last_error = Some(ProviderError::from_exec("brew", err)),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ProviderError::unavailable("brew", "Homebrew returned no package list")
        }))
    }
}

/// Resolve the `brew` executable: `$PATH` first, then the standard Linuxbrew
/// prefixes that login shells sometimes omit from non-interactive `$PATH`.
pub fn brew_program() -> Option<String> {
    if let Some(path) = find_in_path("brew") {
        return Some(path.to_string_lossy().into_owned());
    }
    let mut fallbacks = vec![
        PathBuf::from("/home/linuxbrew/.linuxbrew/bin/brew"),
        home_dir().join(".linuxbrew/bin/brew"),
    ];
    if let Some(prefix) = std::env::var_os("HOMEBREW_PREFIX") {
        fallbacks.insert(0, PathBuf::from(prefix).join("bin/brew"));
    }
    fallbacks
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
}

/// Parse `brew leaves --installed-on-request`: one formula name per line.
pub fn parse_brew_leaves(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let name = raw_line.trim();
        if name.is_empty()
            || name.starts_with('-')
            || name.contains('/')
            || name.contains(char::is_whitespace)
        {
            continue;
        }
        if seen.insert(name.to_string()) {
            names.push(name.to_string());
        }
    }
    names
}

/// Parse `brew list --versions --formula`:
///
/// ```text
/// bat 0.24.0
/// python@3.12 3.12.7 3.12.8
/// ```
pub fn parse_brew_list_versions(output: &str) -> Vec<(String, Option<String>)> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        if name.contains('/') || name.starts_with('-') || !seen.insert(name.to_string()) {
            continue;
        }
        let version = tokens.next().map(str::to_string);
        rows.push((name.to_string(), version));
    }
    rows
}

fn build_brew_apps(
    rows: &[(String, Option<String>)],
    program: &str,
    prefix: Option<&Path>,
) -> Vec<InstalledApp> {
    rows.iter()
        .map(|(name, version)| {
            let exec_candidate = prefix.and_then(|prefix| {
                [
                    prefix.join("bin").join(name),
                    prefix.join("opt").join(name).join("bin").join(name),
                    prefix.join("opt").join(name).join("libexec").join("bin").join(name),
                ]
                .into_iter()
                .find(|path| is_executable_file(path))
                .map(|path| path.to_string_lossy().into_owned())
            });
            InstalledApp::new(SourceKind::Homebrew, name, name)
                .with_app_type(AppType::Cli)
                .with_optional_version(version.clone())
                .with_optional_exec_path(exec_candidate)
                .with_origin("Homebrew (formula)")
                .with_uninstall(vec![
                    program.to_string(),
                    "uninstall".to_string(),
                    name.clone(),
                ])
        })
        .collect()
}

// ---------------------------------------------------------------------------
// mise
// ---------------------------------------------------------------------------

pub struct MiseProvider {
    runner: Arc<dyn CommandRunner>,
}

impl MiseProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for MiseProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for MiseProvider {
    fn name(&self) -> &'static str {
        "mise"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("mise")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        // Global config is the mise equivalent of the explicitly-installed
        // lists exposed by the other developer tool providers. Older mise
        // releases that reject `--global` fall back to every installed version.
        match self.scan_with(&["ls", "--global", "--installed", "--json"]) {
            Ok(apps) => Ok(apps),
            Err(_) => self.scan_with(&["ls", "--installed", "--json"]),
        }
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        match self.check_updates_with(&["outdated", "--global", "--json"]) {
            Ok(updates) => Ok(updates),
            Err(err @ ProviderError::Timeout { .. }) => Err(err),
            Err(_) => self.check_updates_with(&["outdated", "--json"]),
        }
    }
}

impl MiseProvider {
    fn check_updates_with(
        &self,
        args: &[&str],
    ) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        let command = argv("mise", args);
        match run_update_check(self.runner.as_ref(), "mise", &command) {
            Ok(output) => {
                if output.stdout.trim().is_empty() {
                    if output.success || output.stderr.trim().is_empty() {
                        Ok(HashMap::new())
                    } else {
                        Err(ProviderError::command("mise", &output))
                    }
                } else {
                    parse_mise_outdated_json(&output.stdout)
                        .map_err(|err| ProviderError::parse("mise", err))
                }
            }
            Err(err) if err.is_missing_program() => Ok(HashMap::new()),
            Err(err) => Err(err),
        }
    }

    fn scan_with(&self, args: &[&str]) -> Result<Vec<InstalledApp>, ProviderError> {
        let command = argv("mise", args);
        let output = run(self.runner.as_ref(), "mise", &command)?;
        if output.stdout.trim().is_empty() {
            return if output.success {
                Ok(Vec::new())
            } else {
                Err(ProviderError::command("mise", &output))
            };
        }
        match parse_mise_ls_json(&output.stdout) {
            Ok(tools) => Ok(build_mise_apps(&tools)),
            Err(parse_error) => {
                if output.success {
                    Err(ProviderError::parse("mise", parse_error))
                } else {
                    Err(ProviderError::command("mise", &output))
                }
            }
        }
    }
}

/// One `mise`-managed tool from `mise ls --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiseTool {
    pub name: String,
    pub version: Option<String>,
    /// Every installed version reported for this tool.
    pub versions: Vec<String>,
    pub install_path: Option<PathBuf>,
    pub source_path: Option<String>,
}

/// Parse `mise ls --json` (an object keyed by tool name):
///
/// ```json
/// {"node": [{"version": "24.21.0", "install_path": "…", "installed": true, "active": true}]}
/// ```
///
/// The active installed version is preferred for display; records explicitly
/// marked `"installed": false` are ignored, and both array and single-object
/// per-tool shapes are accepted for compatibility with older releases.
pub fn parse_mise_ls_json(output: &str) -> Result<Vec<MiseTool>, String> {
    let value: Value = serde_json::from_str(output).map_err(|err| err.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("expected a JSON object keyed by tool name".to_string());
    };
    let mut tools = Vec::new();
    for (raw_name, entries) in object {
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }
        let records: Vec<&Value> = match entries {
            Value::Array(items) => items.iter().collect(),
            Value::Object(_) => vec![entries],
            _ => continue,
        };
        let mut chosen: Option<(&Value, bool)> = None;
        let mut versions: Vec<String> = Vec::new();
        for record in records {
            if record.get("installed").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            if let Some(version) = record
                .get("version")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|version| !version.is_empty())
            {
                if !versions.iter().any(|existing| existing == version) {
                    versions.push(version.to_string());
                }
            }
            let active = record
                .get("active")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match chosen {
                None => chosen = Some((record, active)),
                Some((_, false)) if active => chosen = Some((record, true)),
                _ => {}
            }
        }
        let Some((record, _)) = chosen else {
            continue;
        };
        let version = record
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .map(str::to_string)
            .or_else(|| versions.first().cloned());
        let install_path = record
            .get("install_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        let source_path = mise_source_path(record.get("source"));
        tools.push(MiseTool {
            name: name.to_string(),
            version,
            versions,
            install_path,
            source_path,
        });
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tools)
}

fn mise_source_path(source: Option<&Value>) -> Option<String> {
    match source? {
        Value::String(path) => non_empty_trimmed(path),
        Value::Object(map) => map
            .get("path")
            .and_then(Value::as_str)
            .and_then(non_empty_trimmed),
        _ => None,
    }
}

fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Parse `mise outdated --json`:
///
/// ```json
/// {"node": {"requested": "24", "current": "24.21.0", "latest": "24.22.0"}}
/// ```
pub fn parse_mise_outdated_json(output: &str) -> Result<HashMap<String, UpdateInfo>, String> {
    let value: Value = serde_json::from_str(output).map_err(|err| err.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("expected a JSON object of outdated tools".to_string());
    };
    let mut updates = HashMap::new();
    for (name, info) in object {
        if name.is_empty() {
            continue;
        }
        let current = info
            .get("current")
            .and_then(Value::as_str)
            .unwrap_or("");
        let available = info
            .get("latest")
            .and_then(Value::as_str)
            .unwrap_or("");
        if available.is_empty() || available == current {
            continue;
        }
        if let Some(update) = make_update_info(SourceKind::Mise, name, current, available, &[]) {
            updates.insert(name.clone(), update);
        }
    }
    Ok(updates)
}

fn mise_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MISE_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("mise");
        }
    }
    home_dir().join(".local/share/mise")
}

fn mise_binary_name(tool: &str) -> &str {
    tool.rsplit([':', '/']).next().unwrap_or(tool)
}

fn mise_exec_candidate(tool: &MiseTool, data_dir: &Path) -> Option<String> {
    let bin_name = mise_binary_name(&tool.name);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(install_path) = &tool.install_path {
        candidates.push(install_path.join("bin").join(&tool.name));
        candidates.push(install_path.join("bin").join(bin_name));
        candidates.push(install_path.join(bin_name));
    }
    candidates.push(data_dir.join("shims").join(&tool.name));
    candidates.push(data_dir.join("shims").join(bin_name));
    candidates
        .iter()
        .find(|path| is_executable_file(path))
        .map(|path| path.to_string_lossy().into_owned())
}

fn build_mise_apps(tools: &[MiseTool]) -> Vec<InstalledApp> {
    let data_dir = mise_data_dir();
    tools
        .iter()
        .map(|tool| {
            InstalledApp::new(SourceKind::Mise, &tool.name, &tool.name)
                .with_app_type(AppType::Cli)
                .with_optional_version(tool.version.clone())
                .with_optional_exec_path(mise_exec_candidate(tool, &data_dir))
                .with_origin("mise (global)")
                .with_uninstall(vec![
                    "mise".to_string(),
                    "uninstall".to_string(),
                    "--all".to_string(),
                    tool.name.clone(),
                ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_install_list() {
        let output = include_str!("../../tests/fixtures/cargo_install_list.txt");
        let crates = parse_cargo_install_list(output);
        assert_eq!(crates.len(), 4);
        assert_eq!(crates[0].name, "bat");
        assert_eq!(crates[0].version.as_deref(), Some("0.26.1"));
        assert_eq!(crates[0].binaries, vec!["bat"]);
        assert_eq!(crates[1].name, "cargo-edit");
        assert_eq!(crates[1].version.as_deref(), Some("0.12.3"));
        assert_eq!(crates[1].binaries, vec!["cargo-add", "cargo-rm"]);
        // Path and git installs keep the trailing source annotation ignored.
        assert_eq!(crates[2].name, "my-tool");
        assert_eq!(crates[2].version.as_deref(), Some("0.1.0"));
        assert_eq!(crates[2].binaries, vec!["mytool"]);
        assert_eq!(crates[3].name, "ripgrep");
        assert_eq!(crates[3].version.as_deref(), Some("14.1.1"));
        assert_eq!(crates[3].binaries, vec!["rg"]);
    }

    #[test]
    fn parses_pipx_json_modern_and_legacy_shapes() {
        let json = include_str!("../../tests/fixtures/pipx_list.json");
        let entries = parse_pipx_json(json).unwrap();
        assert_eq!(entries.len(), 2);
        let black = entries.iter().find(|e| e.venv == "black").unwrap();
        assert_eq!(black.package_name, "black");
        assert_eq!(black.version.as_deref(), Some("24.10.0"));
        assert_eq!(black.apps, vec!["black", "blackd"]);
        assert_eq!(black.app_paths.len(), 2);
        let tool = entries.iter().find(|e| e.venv == "my-tool").unwrap();
        assert_eq!(tool.version.as_deref(), Some("1.2.3"));
        assert_eq!(tool.apps, vec!["mytool"]);

        let legacy = r#"{"venvs":{"httpie":{"main_package":{"package_name":"httpie","package_version":"3.2.4","apps":["http","https"]}}}}"#;
        let entries = parse_pipx_json(legacy).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].package_name, "httpie");
        assert_eq!(entries[0].version.as_deref(), Some("3.2.4"));
        assert!(parse_pipx_json("not json").is_err());
    }

    #[test]
    fn parses_pypi_latest_version() {
        let json = r#"{"info":{"name":"black","version":"25.1.0"},"releases":{}}"#;
        assert_eq!(parse_pypi_latest_version(json).as_deref(), Some("25.1.0"));
        assert_eq!(parse_pypi_latest_version("{\"info\":{}}"), None);
        assert_eq!(parse_pypi_latest_version("not json"), None);
    }

    #[test]
    fn parses_pipx_short_fallback() {
        let output = include_str!("../../tests/fixtures/pipx_list_short.txt");
        let entries = parse_pipx_short(output);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].venv, "black");
        assert_eq!(entries[0].version.as_deref(), Some("24.10.0"));
        assert_eq!(entries[1].venv, "httpie");
        assert_eq!(entries[1].version.as_deref(), Some("3.2.4"));
    }

    #[test]
    fn parses_npm_global_json_and_skips_bundled_tools() {
        let json = include_str!("../../tests/fixtures/npm_list.json");
        let packages = parse_npm_global_json(json).unwrap();
        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["@angular/cli", "pnpm", "typescript"]);
        let ts = packages.iter().find(|p| p.name == "typescript").unwrap();
        assert_eq!(ts.version.as_deref(), Some("5.6.3"));
        assert!(parse_npm_global_json("{broken").is_err());

        // npm reports `<prefix>/lib/node_modules`; the global bin directory
        // is the sibling `bin` of the prefix, not `<prefix>/lib/bin`.
        let expected_bin = PathBuf::from("/home/user/.nvm/versions/node/v22.11.0/bin");
        assert_eq!(ts.bin_dir.as_deref(), Some(expected_bin.as_path()));
        for package in &packages {
            assert_eq!(package.bin_dir.as_deref(), Some(expected_bin.as_path()));
        }
    }

    #[test]
    fn npm_bin_dir_handles_standard_global_layouts() {
        assert_eq!(
            npm_bin_dir("/usr/local/lib/node_modules"),
            PathBuf::from("/usr/local/bin")
        );
        assert_eq!(
            npm_bin_dir("/usr/lib64/node_modules"),
            PathBuf::from("/usr/bin")
        );
        assert_eq!(
            npm_bin_dir("/home/user/.npm-global/lib/node_modules"),
            PathBuf::from("/home/user/.npm-global/bin")
        );
        // Already a prefix or no node_modules suffix.
        assert_eq!(npm_bin_dir("/opt/node"), PathBuf::from("/opt/node/bin"));
        assert_eq!(
            npm_bin_dir("/home/user/.nvm/versions/node/v22.11.0/lib"),
            PathBuf::from("/home/user/.nvm/versions/node/v22.11.0/lib/bin")
        );
    }

    struct BrewMock {
        calls: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
        handler: Box<dyn Fn(&[String]) -> Result<crate::exec::CommandOutput, crate::exec::ExecError> + Send + Sync>,
    }

    impl CommandRunner for BrewMock {
        fn run(
            &self,
            argv: &[String],
            _timeout: std::time::Duration,
        ) -> Result<crate::exec::CommandOutput, crate::exec::ExecError> {
            self.calls.lock().unwrap().push(argv.to_vec());
            (self.handler)(argv)
        }
    }

    fn brew_out(argv: &[String], success: bool, stdout: &str) -> crate::exec::CommandOutput {
        crate::exec::CommandOutput {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            exit_code: Some(if success { 0 } else { 1 }),
            success,
            stdout: stdout.to_string(),
            stderr: if success { String::new() } else { "error".to_string() },
        }
    }

    fn brew_provider(
        handler: impl Fn(&[String]) -> Result<crate::exec::CommandOutput, crate::exec::ExecError>
            + Send
            + Sync
            + 'static,
    ) -> (HomebrewProvider, Arc<std::sync::Mutex<Vec<Vec<String>>>>) {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            HomebrewProvider::with_runner(Arc::new(BrewMock {
                calls: calls.clone(),
                handler: Box::new(handler),
            })),
            calls,
        )
    }

    #[test]
    fn brew_leaves_excludes_dependencies_and_joins_versions() {
        let (provider, calls) = brew_provider(|argv| {
            let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
            match args.as_slice() {
                ["leaves", "--installed-on-request"] => Ok(brew_out(argv, true, "bat\nripgrep\n")),
                ["list", "--versions"] => Ok(brew_out(
                    argv,
                    true,
                    "bat 0.24.0\nlibgit2 1.9.0\nripgrep 14.1.1\n",
                )),
                other => panic!("unexpected command: {other:?}"),
            }
        });
        let rows = provider.scan_rows("brew").unwrap();
        assert_eq!(
            rows,
            vec![
                ("bat".to_string(), Some("0.24.0".to_string())),
                ("ripgrep".to_string(), Some("14.1.1".to_string())),
            ]
        );
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], vec!["brew", "leaves", "--installed-on-request"]);
        assert_eq!(recorded[1], vec!["brew", "list", "--versions"]);
    }

    #[test]
    fn brew_leaves_with_no_formulae_is_success_not_an_error() {
        let (provider, calls) = brew_provider(|argv| {
            if argv.get(1).map(String::as_str) == Some("leaves") {
                Ok(brew_out(argv, true, ""))
            } else {
                panic!("versions should not be queried when there are no leaves");
            }
        });
        assert!(provider.scan_rows("brew").unwrap().is_empty());
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn brew_falls_back_when_leaves_or_formula_flags_are_unsupported() {
        // Old Homebrew without `leaves --installed-on-request` AND without
        // `list --versions --formula`: both fail, plain `--versions` works.
        let (provider, calls) = brew_provider(|argv| {
            if argv.get(1).map(String::as_str) == Some("leaves") {
                Ok(brew_out(argv, false, ""))
            } else if argv.iter().any(|a| a == "--formula") {
                Ok(brew_out(argv, false, ""))
            } else {
                Ok(brew_out(argv, true, "bat 0.24.0\nripgrep 14.1.1\n"))
            }
        });
        let rows = provider.scan_rows("brew").unwrap();
        assert_eq!(
            rows,
            vec![
                ("bat".to_string(), Some("0.24.0".to_string())),
                ("ripgrep".to_string(), Some("14.1.1".to_string())),
            ]
        );
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[1], vec!["brew", "list", "--versions", "--formula"]);
        assert_eq!(recorded[2], vec!["brew", "list", "--versions"]);

        // Mid-version Homebrew: no `leaves`, but `--formula` works.
        let (provider, calls) = brew_provider(|argv| {
            if argv.get(1).map(String::as_str) == Some("leaves") {
                Ok(brew_out(argv, false, ""))
            } else if argv.iter().any(|a| a == "--formula") {
                Ok(brew_out(argv, true, "bat 0.24.0\n"))
            } else {
                panic!("plain --versions should not be needed");
            }
        });
        let rows = provider.scan_rows("brew").unwrap();
        assert_eq!(rows, vec![("bat".to_string(), Some("0.24.0".to_string()))]);
        assert_eq!(calls.lock().unwrap().len(), 2);

        // All variants fail: the provider reports an error instead of
        // silently returning an empty inventory.
        let (provider, _) = brew_provider(|argv| Ok(brew_out(argv, false, "")));
        assert!(provider.scan_rows("brew").is_err());
    }

    #[test]
    fn parses_brew_leaves_output() {
        assert_eq!(
            parse_brew_leaves("bat\n  ripgrep  \n\n--flag\nfoo/bar\nbat\n"),
            vec!["bat", "ripgrep"]
        );
    }

    #[test]
    fn parses_brew_versions_and_builds_commands() {
        let output = include_str!("../../tests/fixtures/brew_list_versions.txt");
        let rows = parse_brew_list_versions(output);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ("bat".to_string(), Some("0.24.0".to_string())));
        assert_eq!(rows[1].0, "python@3.12");
        assert_eq!(rows[1].1.as_deref(), Some("3.12.7"));
        assert_eq!(rows[2], ("ripgrep".to_string(), None));

        let apps = build_brew_apps(&rows, "/home/linuxbrew/.linuxbrew/bin/brew", None);
        assert_eq!(apps[0].uid, "homebrew:bat");
        assert_eq!(
            apps[0].uninstall_cmd,
            vec!["/home/linuxbrew/.linuxbrew/bin/brew", "uninstall", "bat"]
        );
        assert_eq!(apps[0].app_type, AppType::Cli);
    }
    #[test]
    fn parses_cargo_install_update_table() {
        let fixture = include_str!("../../tests/fixtures/cargo_install_update_list.txt");
        let updates = parse_cargo_install_update_list(fixture);
        let bat = updates.get("bat").expect("bat update");
        assert_eq!(bat.current_version, "0.26.1");
        assert_eq!(bat.available_version, "0.27.0");
        assert_eq!(bat.update_cmd, vec!["cargo", "install", "bat"]);
        assert!(!updates.contains_key("ripgrep"));
        assert_eq!(updates.len(), 1);
    }

    #[test]
    fn parses_npm_outdated_json() {
        let fixture = include_str!("../../tests/fixtures/npm_outdated.json");
        let updates = parse_npm_outdated_json(fixture).unwrap();
        let ts = updates.get("typescript").expect("typescript update");
        assert_eq!(ts.current_version, "5.4.0");
        assert_eq!(ts.available_version, "5.6.2");
        assert_eq!(ts.update_cmd, vec!["npm", "update", "-g", "typescript"]);
        assert!(updates.contains_key("@angular/cli"));
        assert_eq!(updates.len(), 2);
        assert!(parse_npm_outdated_json("not json").is_err());
    }

    #[test]
    fn parses_brew_outdated_json() {
        let fixture = include_str!("../../tests/fixtures/brew_outdated.json");
        let updates = parse_brew_outdated_json(fixture).unwrap();
        let bat = updates.get("bat").expect("bat update");
        assert_eq!(bat.current_version, "0.26.1");
        assert_eq!(bat.available_version, "0.27.0");
        assert_eq!(bat.update_cmd, vec!["brew", "upgrade", "bat"]);
        assert_eq!(updates.len(), 2);
        assert!(updates.contains_key("ripgrep"));
        assert!(parse_brew_outdated_json("{broken").is_err());
    }

    fn mise_provider(
        handler: impl Fn(&[String]) -> Result<crate::exec::CommandOutput, crate::exec::ExecError>
            + Send
            + Sync
            + 'static,
    ) -> (MiseProvider, Arc<std::sync::Mutex<Vec<Vec<String>>>>) {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            MiseProvider::with_runner(Arc::new(BrewMock {
                calls: calls.clone(),
                handler: Box::new(handler),
            })),
            calls,
        )
    }

    #[test]
    fn parses_mise_ls_json_and_prefers_active_version() {
        let fixture = include_str!("../../tests/fixtures/mise_ls.json");
        let tools = parse_mise_ls_json(fixture).unwrap();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["legacy", "node", "python"]);

        let node = tools.iter().find(|tool| tool.name == "node").unwrap();
        assert_eq!(node.version.as_deref(), Some("24.21.0"));
        assert_eq!(node.versions, vec!["22.11.0", "24.21.0"]);
        assert_eq!(
            node.install_path.as_deref(),
            Some(Path::new("/home/user/.local/share/mise/installs/node/24.21.0"))
        );
        assert_eq!(
            node.source_path.as_deref(),
            Some("/home/user/.config/mise/config.toml")
        );

        // Records marked installed=false are ignored even if present.
        assert!(!tools.iter().any(|tool| tool.name == "missing-tool"));
        // Legacy records without installed/active flags and with string sources.
        let legacy = tools.iter().find(|tool| tool.name == "legacy").unwrap();
        assert_eq!(legacy.version.as_deref(), Some("0.9.0"));
        assert_eq!(legacy.source_path.as_deref(), Some("/home/user/.tool-versions"));

        // Single-object per-tool shape is accepted too.
        let single = r#"{"uv":{"version":"0.5.0","install_path":"/opt/mise/uv/0.5.0"}}"#;
        let tools = parse_mise_ls_json(single).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].version.as_deref(), Some("0.5.0"));

        assert!(parse_mise_ls_json("not json").is_err());
        assert!(parse_mise_ls_json("[]").is_err());
    }

    #[test]
    fn builds_mise_apps_with_uninstall_command() {
        let fixture = include_str!("../../tests/fixtures/mise_ls.json");
        let tools = parse_mise_ls_json(fixture).unwrap();
        let apps = build_mise_apps(&tools);
        let node = apps.iter().find(|app| app.id == "node").unwrap();
        assert_eq!(node.uid, "mise:node");
        assert_eq!(node.name, "node");
        assert_eq!(node.version.as_deref(), Some("24.21.0"));
        assert_eq!(node.app_type, AppType::Cli);
        assert_eq!(node.origin_detail.as_deref(), Some("mise (global)"));
        assert_eq!(
            node.uninstall_cmd,
            vec!["mise", "uninstall", "--all", "node"]
        );
    }

    #[test]
    fn mise_provider_scans_global_list_and_falls_back_to_all_installed() {
        let fixture = include_str!("../../tests/fixtures/mise_ls.json").to_string();
        let fixture_for_handler = fixture.clone();
        let (provider, calls) = mise_provider(move |argv| {
            assert_eq!(
                argv,
                vec!["mise", "ls", "--global", "--installed", "--json"]
            );
            Ok(brew_out(argv, true, &fixture_for_handler))
        });
        let apps = provider.scan().unwrap();
        assert_eq!(apps.len(), 3);
        assert_eq!(calls.lock().unwrap().len(), 1);

        // Primary command fails -> fallback to all installed versions.
        let fixture_for_handler = fixture.clone();
        let (provider, calls) = mise_provider(move |argv| {
            if argv.iter().any(|arg| arg == "--global") {
                Ok(brew_out(argv, false, ""))
            } else {
                Ok(brew_out(argv, true, &fixture_for_handler))
            }
        });
        let apps = provider.scan().unwrap();
        assert_eq!(apps.len(), 3);
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1], vec!["mise", "ls", "--installed", "--json"]);

        // Both fail -> error instead of an empty inventory.
        let (provider, _) = mise_provider(|argv| Ok(brew_out(argv, false, "")));
        assert!(provider.scan().is_err());
    }

    #[test]
    fn parses_mise_outdated_json() {
        let fixture = include_str!("../../tests/fixtures/mise_outdated.json");
        let updates = parse_mise_outdated_json(fixture).unwrap();
        let node = updates.get("node").expect("node update");
        assert_eq!(node.current_version, "24.21.0");
        assert_eq!(node.available_version, "24.22.0");
        assert_eq!(node.update_cmd, vec!["mise", "upgrade", "node"]);
        let ruff = updates.get("ruff").expect("ruff update");
        assert_eq!(ruff.current_version, "0.6.0");
        assert_eq!(ruff.available_version, "0.7.1");
        assert_eq!(ruff.update_cmd, vec!["mise", "upgrade", "ruff"]);
        // Tools whose current version equals latest are skipped.
        assert!(!updates.contains_key("python"));
        assert_eq!(updates.len(), 2);
        assert!(parse_mise_outdated_json("not json").is_err());
        assert!(parse_mise_outdated_json("[]").is_err());
    }

    #[test]
    fn mise_provider_checks_updates_via_outdated_json() {
        let fixture = include_str!("../../tests/fixtures/mise_outdated.json").to_string();
        let (provider, calls) = mise_provider(move |argv| {
            assert_eq!(argv, vec!["mise", "outdated", "--global", "--json"]);
            Ok(brew_out(argv, true, &fixture))
        });
        let updates = provider.check_updates().unwrap();
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates["node"].update_cmd,
            vec!["mise", "upgrade", "node"]
        );
        assert_eq!(calls.lock().unwrap().len(), 1);

        // Older mise releases reject `--global` on `outdated`; fall back to
        // the unscoped list instead of surfacing a provider error.
        let fixture = include_str!("../../tests/fixtures/mise_outdated.json").to_string();
        let (provider, calls) = mise_provider(move |argv| {
            if argv.iter().any(|arg| arg == "--global") {
                Ok(brew_out(argv, false, ""))
            } else {
                Ok(brew_out(argv, true, &fixture))
            }
        });
        let updates = provider.check_updates().unwrap();
        assert_eq!(updates.len(), 2);
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1], vec!["mise", "outdated", "--json"]);
    }
}
