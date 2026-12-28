//! Nix provider (NixOS, nix-darwin, standalone Nix profile installs).
//!
//! Primary query: `nix profile list --json` (the JSON schema changed between
//! Nix releases, so several layouts are accepted). Fallback for classic
//! imperative `nix-env` profiles: `nix-env -q`.

use super::{AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

pub struct NixProvider {
    runner: Arc<dyn CommandRunner>,
}

impl NixProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for NixProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for NixProvider {
    fn name(&self) -> &'static str {
        "Nix"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("nix") || crate::exec::command_exists("nix-env")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let command = argv("nix", &["profile", "list", "--json"]);
        match self.runner.run(&command, crate::exec::DEFAULT_TIMEOUT) {
            Ok(output) if output.success => match parse_nix_profile_json(&output.stdout) {
                Ok(elements) => Ok(build_profile_apps(elements)),
                Err(parse_error) => self.scan_nix_env().map_err(|_| {
                    ProviderError::parse("nix", parse_error)
                }),
            },
            Ok(output) => {
                let profile_error = ProviderError::command("nix", &output);
                self.scan_nix_env().map_err(|_| profile_error)
            }
            Err(err) => {
                let profile_error = ProviderError::from_exec("nix", err);
                self.scan_nix_env().map_err(|_| profile_error)
            }
        }
    }
}

impl NixProvider {
    /// Classic `nix-env` profile fallback (`nix-env -q`).
    fn scan_nix_env(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let output = crate::providers::run_checked(
            self.runner.as_ref(),
            "nix-env",
            &argv("nix-env", &["-q"]),
        )?;
        Ok(build_nix_env_apps(&parse_nix_env_q(&output.stdout)))
    }
}

/// One normalized element from a Nix profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NixElement {
    /// Value passed to `nix profile remove`.
    pub selector: String,
    pub name: String,
    pub version: Option<String>,
    pub store_path: Option<String>,
    pub origin: Option<String>,
}

/// Parse `nix profile list --json`.
///
/// Supported shapes:
/// ```json
/// {"elements": {"hello": {"attrPath": "legacyPackages.x86_64-linux.hello",
///                          "storePaths": ["/nix/store/...-hello-2.12.1"],
///                          "url": "flake:nixpkgs"}}, "version": 3}
/// ```
/// Older releases omit `elements` (top-level map keyed by name) or store
/// `storePath` as a string; newer releases may also emit `elements` as an
/// array of objects.
pub fn parse_nix_profile_json(json: &str) -> Result<Vec<NixElement>, String> {
    let root: Value = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let container = root.get("elements").unwrap_or(&root);

    let mut elements = Vec::new();
    match container {
        Value::Object(map) => {
            for (key, value) in map {
                if let Some(element) = parse_nix_element(Some(key), value) {
                    elements.push(element);
                }
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                let key = value
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| value.get("attrPath").and_then(Value::as_str).map(str::to_string))
                    .or_else(|| {
                        store_paths_of(value)
                            .first()
                            .and_then(|p| derive_name_version(p))
                            .map(|(name, _)| name)
                    })
                    .unwrap_or_else(|| index.to_string());
                if let Some(element) = parse_nix_element(Some(&key), value) {
                    elements.push(element);
                }
            }
        }
        _ => return Err("missing elements object".to_string()),
    }
    elements.sort_by(|a, b| a.selector.cmp(&b.selector));
    Ok(elements)
}

fn store_paths_of(value: &Value) -> Vec<String> {
    if let Some(array) = value.get("storePaths").and_then(Value::as_array) {
        let paths: Vec<String> = array
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if !paths.is_empty() {
            return paths;
        }
    }
    if let Some(path) = value.get("storePath").and_then(Value::as_str) {
        if !path.is_empty() {
            return vec![path.to_string()];
        }
    }
    Vec::new()
}

fn parse_nix_element(key: Option<&str>, value: &Value) -> Option<NixElement> {
    if !value.is_object() {
        return None;
    }
    // Skip metadata-only top-level keys when there is no `elements` wrapper.
    if key.is_none() {
        return None;
    }
    let store_paths = store_paths_of(value);
    let attr_path = value
        .get("attrPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let store_path = store_paths
        .iter()
        .find(|path| {
            attr_leaf(attr_path)
                .map(|leaf| {
                    Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|base| base.contains(&format!("-{leaf}-")) || base.ends_with(&format!("-{leaf}")))
                        .unwrap_or(false)
                })
                .unwrap_or(false)
        })
        .or_else(|| store_paths.first())
        .cloned();

    let derived = store_path.as_deref().and_then(derive_name_version);
    let leaf = attr_leaf(attr_path).map(str::to_string);
    let name = leaf
        .clone()
        .or_else(|| derived.as_ref().map(|(name, _)| name.clone()))
        .or_else(|| key.map(str::to_string))?;
    let version = derived.as_ref().and_then(|(_, version)| version.clone());

    let selector = key
        .map(str::to_string)
        .or_else(|| attr_path.map(str::to_string))
        .unwrap_or_else(|| name.clone());

    let url = value
        .get("url")
        .and_then(Value::as_str)
        .or_else(|| value.get("originalUrl").and_then(Value::as_str))
        .map(|u| u.trim_start_matches("flake:").trim())
        .filter(|u| !u.is_empty())
        .map(str::to_string);

    // The flake ref (e.g. `nixpkgs` or `github:owner/repo`) is usually the
    // more stable origin; `url` may embed a revision.
    let origin = value
        .get("originalUrl")
        .and_then(Value::as_str)
        .or_else(|| value.get("url").and_then(Value::as_str))
        .map(|u| u.trim_start_matches("flake:").trim())
        .filter(|u| !u.is_empty())
        .map(str::to_string)
        .or(url);

    Some(NixElement {
        selector,
        name,
        version,
        store_path,
        origin,
    })
}

/// Last component of `legacyPackages.x86_64-linux.firefox` or `nixpkgs#hello`.
fn attr_leaf(attr_path: Option<&str>) -> Option<&str> {
    let attr = attr_path?;
    let after_hash = attr.rsplit('#').next().unwrap_or(attr);
    let leaf = after_hash.rsplit('.').next().unwrap_or(after_hash).trim();
    (!leaf.is_empty()).then_some(leaf)
}

/// Derive `(name, version)` from a Nix store path such as
/// `/nix/store/4q0...-firefox-133.0` or a bare `hello-2.12.1`.
pub fn derive_name_version(store_path: &str) -> Option<(String, Option<String>)> {
    let base = Path::new(store_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(store_path)
        .trim();
    if base.is_empty() {
        return None;
    }
    // Strip the Nix hash prefix: inside `/nix/store/` the portion before the
    // first `-` is always the hash (normally 32 characters); bare names (from
    // `nix-env -q`) only drop a prefix when it is a full 32-character hash.
    let is_store_path = store_path.contains("/nix/store/");
    let without_hash = match base.find('-') {
        Some(pos)
            if is_store_path
                || (pos >= 32 && base[..pos].chars().all(|c| c.is_ascii_alphanumeric())) =>
        {
            &base[pos + 1..]
        }
        _ => base,
    };
    if without_hash.is_empty() {
        return None;
    }
    // Version starts at the first `-` followed by a digit.
    let bytes = without_hash.as_bytes();
    let mut split = None;
    for i in 1..bytes.len() {
        if bytes[i] == b'-' && bytes.get(i + 1).map(|b| b.is_ascii_digit()).unwrap_or(false) {
            split = Some(i);
            break;
        }
    }
    match split {
        Some(pos) => {
            let name = &without_hash[..pos];
            let version = &without_hash[pos + 1..];
            if name.is_empty() {
                None
            } else {
                Some((name.to_string(), Some(version.to_string())))
            }
        }
        None => Some((without_hash.to_string(), None)),
    }
}

fn build_profile_apps(elements: Vec<NixElement>) -> Vec<InstalledApp> {
    elements
        .into_iter()
        .map(|element| {
            let origin = match &element.origin {
                Some(flake) => format!("nix profile (flake {flake})"),
                None => "nix profile".to_string(),
            };
            let exec_path = resolve_store_executable(&element);
            InstalledApp::new(SourceKind::Nix, &element.selector, &element.name)
                .with_app_type(AppType::Cli)
                .with_optional_version(element.version)
                .with_optional_exec_path(exec_path)
                .with_origin(origin)
                .with_uninstall(vec![
                    "nix".to_string(),
                    "profile".to_string(),
                    "remove".to_string(),
                    element.selector,
                ])
        })
        .collect()
}

/// If the store path exists locally, expose its primary binary so desktop
/// entries pointing into `/nix/store/.../bin/<name>` can be merged.
fn resolve_store_executable(element: &NixElement) -> Option<String> {
    let store_path = element.store_path.as_deref()?;
    let bin_dir = Path::new(store_path).join("bin");
    let entries = std::fs::read_dir(&bin_dir).ok()?;
    let mut candidates: Vec<std::path::PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| crate::exec::is_executable_file(path))
        .collect();
    candidates.sort();
    if candidates.is_empty() {
        return None;
    }
    if let Some(matching) = candidates.iter().find(|path| {
        path.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n == element.name)
            .unwrap_or(false)
    }) {
        return Some(matching.canonicalize().unwrap_or_else(|_| matching.clone()).to_string_lossy().into_owned());
    }
    if candidates.len() == 1 {
        let only = &candidates[0];
        return Some(only.canonicalize().unwrap_or_else(|_| only.clone()).to_string_lossy().into_owned());
    }
    None
}

/// Parse `nix-env -q` output (`hello-2.12.1`, one per line).
pub fn parse_nix_env_q(output: &str) -> Vec<(String, Option<String>)> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.contains(char::is_whitespace) {
            continue;
        }
        let Some((name, version)) = derive_name_version(line) else {
            continue;
        };
        if seen.insert(name.clone()) {
            rows.push((name, version));
        }
    }
    rows
}

fn build_nix_env_apps(rows: &[(String, Option<String>)]) -> Vec<InstalledApp> {
    rows.iter()
        .map(|(name, version)| {
            InstalledApp::new(SourceKind::Nix, name, name)
                .with_app_type(AppType::Cli)
                .with_optional_version(version.clone())
                .with_origin("nix-env (user profile)")
                .with_uninstall(vec![
                    "nix-env".to_string(),
                    "-e".to_string(),
                    name.clone(),
                ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modern_profile_json_with_elements_map() {
        let json = include_str!("../../tests/fixtures/nix_profile_list.json");
        let elements = parse_nix_profile_json(json).unwrap();
        assert_eq!(elements.len(), 3);

        let firefox = elements.iter().find(|e| e.selector == "firefox").unwrap();
        assert_eq!(firefox.name, "firefox");
        assert_eq!(firefox.version.as_deref(), Some("133.0"));
        assert_eq!(firefox.origin.as_deref(), Some("nixpkgs"));
        assert_eq!(
            firefox.store_path.as_deref(),
            Some("/nix/store/4q0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-firefox-133.0")
        );

        let path_elem = elements
            .iter()
            .find(|e| e.selector == "path:/nix/store/abc-hello-2.12.1")
            .unwrap();
        assert_eq!(path_elem.name, "hello");
        assert_eq!(path_elem.version.as_deref(), Some("2.12.1"));

        let rg = elements.iter().find(|e| e.selector == "ripgrep").unwrap();
        assert_eq!(rg.name, "ripgrep");
        assert_eq!(rg.version.as_deref(), Some("14.1.1"));
    }

    #[test]
    fn tolerates_legacy_schemas() {
        let legacy = r#"{
            "legacy": {"attrPath": "legacyPackages.x86_64-linux.htop", "storePath": "/nix/store/00000000000000000000000000000000-htop-3.3.0"}
        }"#;
        let elements = parse_nix_profile_json(legacy).unwrap();
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].selector, "legacy");
        assert_eq!(elements[0].name, "htop");
        assert_eq!(elements[0].version.as_deref(), Some("3.3.0"));

        let array = r#"{"elements": [
            {"attrPath": "legacyPackages.x86_64-linux.jq", "storePaths": ["/nix/store/11111111111111111111111111111111-jq-1.7.1"], "url": "flake:nixpkgs"}
        ]}"#;
        let elements = parse_nix_profile_json(array).unwrap();
        assert_eq!(elements[0].name, "jq");
        assert_eq!(elements[0].version.as_deref(), Some("1.7.1"));
    }

    #[test]
    fn derives_names_and_versions_from_store_paths() {
        assert_eq!(
            derive_name_version("/nix/store/4q0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-firefox-133.0"),
            Some(("firefox".to_string(), Some("133.0".to_string())))
        );
        assert_eq!(
            derive_name_version("hello-2.12.1"),
            Some(("hello".to_string(), Some("2.12.1".to_string())))
        );
        assert_eq!(
            derive_name_version("/nix/store/xxxx-python3-3.12.7"),
            Some(("python3".to_string(), Some("3.12.7".to_string())))
        );
        assert_eq!(
            derive_name_version("neovim-unwrapped"),
            Some(("neovim-unwrapped".to_string(), None))
        );
    }

    #[test]
    fn parses_nix_env_fallback() {
        let output = include_str!("../../tests/fixtures/nix_env_q.txt");
        let rows = parse_nix_env_q(output);
        assert_eq!(
            rows,
            vec![
                ("hello".to_string(), Some("2.12.1".to_string())),
                ("htop".to_string(), Some("3.3.0".to_string())),
                ("python3".to_string(), Some("3.12.7".to_string())),
            ]
        );
    }
}
