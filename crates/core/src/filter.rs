//! Filtering and search shared by the CLI, TUI and GUI.
//!
//! [`Filter`] implements exact source/type constraints; search uses
//! token-AND case-insensitive matching. [`fuzzy_score_app`] adds the
//! subsequence ranking used by interactive UIs.

use crate::model::{AppType, InstalledApp, SourceKind};
use std::collections::HashSet;

/// Source selector aliases accepted by `--source` and UI source groups.
pub fn native_sources() -> Vec<SourceKind> {
    vec![
        SourceKind::Dnf,
        SourceKind::Apt,
        SourceKind::Pacman,
        SourceKind::Zypper,
        SourceKind::Apk,
        SourceKind::Nix,
    ]
}

pub fn universal_sources() -> Vec<SourceKind> {
    vec![SourceKind::Flatpak, SourceKind::Snap, SourceKind::AppImage]
}

pub fn dev_sources() -> Vec<SourceKind> {
    vec![
        SourceKind::Cargo,
        SourceKind::Pipx,
        SourceKind::Npm,
        SourceKind::Homebrew,
    ]
}

/// Parse one `--source` selector: a source name (`flatpak`, `dnf`, …) or a
/// group alias (`native`, `universal`, `dev`, `local`, `containers`,
/// `desktop`, `all`). Unknown selectors return a descriptive error.
pub fn parse_source_selector(value: &str) -> Result<Vec<SourceKind>, String> {
    let normalized = value
        .trim()
        .to_ascii_lowercase()
        .replace(['_', ' ', '-'], "");
    let sources = match normalized.as_str() {
        "all" | "*" => SourceKind::ALL.to_vec(),
        "native" | "system" | "packages" | "natives" => native_sources(),
        "universal" | "universals" | "sandboxed" => universal_sources(),
        "dev" | "devtools" | "developer" => dev_sources(),
        "local" | "localbin" | "localbins" => vec![SourceKind::LocalBin],
        "containers" | "container" | "boxes" | "distrobox" => vec![SourceKind::Distrobox],
        "desktop" | "xdg" | "desktopentries" => vec![SourceKind::DesktopOnly],
        _ => {
            let source: SourceKind = value
                .parse()
                .map_err(|_| format!("unknown --source value '{value}' (expected a source name such as flatpak, dnf, cargo or a group: native, universal, dev, local, containers, desktop, all)"))?;
            vec![source]
        }
    };
    Ok(sources)
}

/// Parse multiple `--source` values (each may also be a comma-separated list)
/// into a deduplicated list preserving first-seen order.
pub fn parse_source_selectors<I, S>(values: I) -> Result<Vec<SourceKind>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        for part in value.as_ref().split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            for source in parse_source_selector(part)? {
                if seen.insert(source) {
                    sources.push(source);
                }
            }
        }
    }
    Ok(sources)
}

/// True when the application is a GUI app (including hybrid apps).
pub fn matches_gui(app_type: AppType) -> bool {
    app_type.matches_gui_filter()
}

/// True when the application has a CLI component (including hybrid apps).
pub fn matches_cli(app_type: AppType) -> bool {
    app_type.matches_cli_filter()
}

/// Apply the `--type` / type-chip semantics:
/// * `gui` → GUI and Hybrid
/// * `cli` → CLI and Hybrid
/// * `hybrid` → Hybrid only
/// * `container` → Container only
pub fn matches_type_filter(app_type: AppType, filter: AppType) -> bool {
    match filter {
        AppType::Gui => app_type.matches_gui_filter(),
        AppType::Cli => app_type.matches_cli_filter(),
        AppType::Container => app_type == AppType::Container,
        AppType::Hybrid => app_type == AppType::Hybrid,
    }
}

/// True when the app comes from a native system package manager.
pub fn is_native_app(app: &InstalledApp) -> bool {
    app.sources
        .iter()
        .any(|source| source.is_native_package_manager())
}

/// True when the app matches the Flatpak chip/source.
pub fn is_flatpak_app(app: &InstalledApp) -> bool {
    app.has_source(SourceKind::Flatpak)
}

/// True when the app matches the Distrobox chip/source.
pub fn is_distrobox_app(app: &InstalledApp) -> bool {
    app.has_source(SourceKind::Distrobox)
}

/// Lowercased haystack for substring search across all user-meaningful fields.
pub fn search_haystack(app: &InstalledApp) -> String {
    let mut parts: Vec<String> = vec![
        app.name.clone(),
        app.id.clone(),
        app.uid.clone(),
        app.app_type.as_str().to_string(),
        app.app_type.label().to_string(),
    ];
    if let Some(version) = &app.version {
        parts.push(version.clone());
    }
    if let Some(description) = &app.description {
        parts.push(description.clone());
    }
    if let Some(origin) = &app.origin_detail {
        parts.push(origin.clone());
    }
    if let Some(exec) = &app.exec_path {
        parts.push(exec.clone());
    }
    for source in &app.sources {
        parts.push(source.as_str().to_string());
        parts.push(source.label().to_string());
    }
    parts.join("\n").to_lowercase()
}

/// Case-insensitive token-AND substring search. An empty query matches all.
pub fn matches_search(app: &InstalledApp, query: &str) -> bool {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let haystack = search_haystack(app);
    tokens.iter().all(|token| haystack.contains(token))
}

/// Subsequence fuzzy score (higher is better). Every character of `needle`
/// must appear in `haystack` in order, case-insensitively. Contiguous matches
/// and matches at word boundaries score higher. Returns `None` when the
/// needle is not a subsequence.
pub fn fuzzy_score(needle: &str, haystack: &str) -> Option<i32> {
    let needle_chars: Vec<char> = needle
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .collect();
    if needle_chars.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = haystack.chars().flat_map(char::to_lowercase).collect();
    if hay.is_empty() {
        return None;
    }

    let mut score: i32 = 0;
    let mut search_from = 0usize;
    let mut previous_match: Option<usize> = None;
    for needle_char in needle_chars {
        let mut found: Option<usize> = None;
        for (index, hay_char) in hay.iter().enumerate().skip(search_from) {
            if *hay_char == needle_char {
                found = Some(index);
                break;
            }
        }
        let index = found?;
        score += 1;
        if previous_match == Some(index.saturating_sub(1)) && index > 0 {
            score += 4;
        }
        let word_start = index == 0 || !hay[index - 1].is_alphanumeric();
        if word_start {
            score += 6;
        }
        if previous_match.is_none() && index == 0 {
            score += 8;
        }
        previous_match = Some(index);
        search_from = index + 1;
    }
    Some(score)
}

/// Fuzzy score an application against a whitespace-separated multi-token
/// query. Each token must fuzzy-match at least one field. Higher is better.
pub fn fuzzy_score_app(app: &InstalledApp, query: &str) -> Option<i32> {
    let mut total: i32 = 0;
    let fields: [(&str, i32); 5] = [
        (app.name.as_str(), 12),
        (app.id.as_str(), 8),
        (app.app_type.label(), 4),
        (app.origin_detail.as_deref().unwrap_or(""), 2),
        (app.description.as_deref().unwrap_or(""), 1),
    ];
    for token in query.split_whitespace() {
        let best = fields
            .iter()
            .filter_map(|(text, weight)| fuzzy_score(token, text).map(|score| score + *weight))
            .max()?;
        total += best;
    }
    Some(total)
}

/// Structured filter applied to an inventory list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Empty means all sources; otherwise the app must be associated with at
    /// least one listed source (including merged desktop entries).
    pub sources: Vec<SourceKind>,
    /// Optional application type restriction.
    pub app_type: Option<AppType>,
    /// Case-insensitive token-AND search query.
    pub search: Option<String>,
    /// Include `is_other` packages (fonts, meta-packages without executables).
    pub include_other: bool,
}

impl Filter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_sources(mut self, sources: Vec<SourceKind>) -> Self {
        self.sources = sources;
        self
    }

    pub fn with_type(mut self, app_type: Option<AppType>) -> Self {
        self.app_type = app_type;
        self
    }

    pub fn with_search(mut self, search: Option<String>) -> Self {
        self.search = search.filter(|q| !q.trim().is_empty());
        self
    }

    pub fn with_include_other(mut self, include_other: bool) -> Self {
        self.include_other = include_other;
        self
    }

    /// True when `app` satisfies every active constraint.
    pub fn matches(&self, app: &InstalledApp) -> bool {
        if app.is_other && !self.include_other {
            return false;
        }
        if !self.sources.is_empty()
            && !app.sources.iter().any(|source| self.sources.contains(source))
        {
            return false;
        }
        if let Some(filter_type) = self.app_type {
            if !matches_type_filter(app.app_type, filter_type) {
                return false;
            }
        }
        if let Some(query) = &self.search {
            if !matches_search(app, query) {
                return false;
            }
        }
        true
    }

    /// Return the matching apps (cloned, order preserved).
    pub fn apply(&self, apps: &[InstalledApp]) -> Vec<InstalledApp> {
        apps.iter().filter(|app| self.matches(app)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AppType;

    fn sample_apps() -> Vec<InstalledApp> {
        vec![
            InstalledApp::new(SourceKind::Dnf, "firefox", "Mozilla Firefox")
                .with_app_type(AppType::Hybrid)
                .with_description("Fast, Private & Safe Web Browser")
                .with_origin("dnf (user-installed)"),
            InstalledApp::new(SourceKind::Flatpak, "org.gnome.Files", "Files")
                .with_app_type(AppType::Gui)
                .with_description("Access and organize your files"),
            InstalledApp::new(SourceKind::Cargo, "ripgrep", "ripgrep")
                .with_app_type(AppType::Cli)
                .with_description("Line-oriented search tool"),
            InstalledApp::new(SourceKind::Distrobox, "ubuntu-dev", "Ubuntu Dev")
                .with_app_type(AppType::Container),
            InstalledApp::new(SourceKind::Dnf, "fonts-demo", "Demo Fonts")
                .with_app_type(AppType::Cli)
                .with_other(true),
        ]
    }

    #[test]
    fn selector_aliases_groups_and_errors() {
        assert_eq!(parse_source_selector("flatpak").unwrap(), vec![SourceKind::Flatpak]);
        assert_eq!(parse_source_selector("Local-Bin").unwrap(), vec![SourceKind::LocalBin]);
        assert_eq!(parse_source_selector("all").unwrap().len(), SourceKind::ALL.len());
        assert_eq!(parse_source_selector("native").unwrap(), native_sources());
        assert_eq!(parse_source_selector("dev").unwrap().len(), 4);
        assert!(parse_source_selector("universal").unwrap().contains(&SourceKind::Flatpak));
        assert!(parse_source_selector("nonsense").is_err());

        let parsed = parse_source_selectors(["flatpak,snap", "snap", "dnf"]).unwrap();
        assert_eq!(parsed, vec![SourceKind::Flatpak, SourceKind::Snap, SourceKind::Dnf]);
    }

    #[test]
    fn filter_hides_other_by_default_and_supports_type_semantics() {
        let apps = sample_apps();
        let visible = Filter::new().apply(&apps);
        assert_eq!(visible.len(), 4);
        assert!(!visible.iter().any(|a| a.is_other));

        let all = Filter::new().with_include_other(true).apply(&apps);
        assert_eq!(all.len(), 5);

        let gui = Filter::new().with_type(Some(AppType::Gui)).apply(&apps);
        let gui_names: Vec<&str> = gui.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(gui_names, vec!["Mozilla Firefox", "Files"]);

        let cli = Filter::new().with_type(Some(AppType::Cli)).apply(&apps);
        let cli_names: Vec<&str> = cli.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(cli_names, vec!["firefox", "ripgrep"]);

        let hybrid = Filter::new().with_type(Some(AppType::Hybrid)).apply(&apps);
        assert_eq!(hybrid.len(), 1);

        let containers = Filter::new().with_type(Some(AppType::Container)).apply(&apps);
        assert_eq!(containers[0].id, "ubuntu-dev");
    }

    #[test]
    fn filter_by_source_and_search_tokens() {
        let apps = sample_apps();
        let native = Filter::new().with_sources(native_sources()).apply(&apps);
        assert_eq!(native.len(), 1);
        assert_eq!(native[0].id, "firefox");

        let search = Filter::new().with_search(Some("web browser".into())).apply(&apps);
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].name, "Mozilla Firefox");

        // Matches uid/source/type labels too.
        let by_source = Filter::new().with_search(Some("flatpak".into())).apply(&apps);
        assert_eq!(by_source.len(), 1);
        assert_eq!(by_source[0].id, "org.gnome.Files");

        // Empty query is ignored.
        let empty = Filter::new().with_search(Some("   ".into()));
        assert_eq!(empty.search, None);
    }

    #[test]
    fn fuzzy_matches_subsequences_and_ranks_names() {
        assert!(fuzzy_score("ffx", "Firefox").is_some());
        assert!(fuzzy_score("nope", "Firefox").is_none());
        assert!(fuzzy_score("", "anything").is_some());

        let apps = sample_apps();
        let ffx_scores: Vec<(i32, &str)> = apps
            .iter()
            .filter_map(|app| fuzzy_score_app(app, "ffx").map(|s| (s, app.name.as_str())))
            .collect();
        assert!(ffx_scores.iter().any(|(_, name)| *name == "Mozilla Firefox"));

        let files_score = fuzzy_score_app(&apps[1], "files").unwrap();
        let browser_score = fuzzy_score_app(&apps[1], "firefox");
        assert!(files_score > 0);
        assert!(browser_score.is_none());

        // Multi-token fuzzy: both tokens must match.
        assert!(fuzzy_score_app(&apps[0], "moz fire").is_some());
        assert!(fuzzy_score_app(&apps[0], "moz ripgrep").is_none());
    }
}
