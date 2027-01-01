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
        SourceKind::Mise,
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

/// Sort order for inventory lists shared by the CLI, TUI and GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// Name A–Z (case-insensitive), UID tie-break.
    #[default]
    Name,
    /// Installed size, largest first; unknown sizes last.
    Size,
    /// Install date, newest first; unknown dates last.
    Date,
    /// Primary source label, then name.
    Source,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Size, SortKey::Date, SortKey::Source];

    pub fn as_str(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Date => "date",
            SortKey::Source => "source",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name (A–Z)",
            SortKey::Size => "Size (Largest First)",
            SortKey::Date => "Install Date (Newest First)",
            SortKey::Source => "Source",
        }
    }

    /// Cycle to the next sort order (used by the TUI `s` key).
    pub fn next(self) -> SortKey {
        match self {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Date,
            SortKey::Date => SortKey::Source,
            SortKey::Source => SortKey::Name,
        }
    }
}

impl std::str::FromStr for SortKey {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "name" | "a-z" | "az" => Ok(SortKey::Name),
            "size" | "largest" => Ok(SortKey::Size),
            "date" | "installed" | "install-date" | "newest" => Ok(SortKey::Date),
            "source" => Ok(SortKey::Source),
            other => Err(format!(
                "unknown --sort value '{other}' (expected name, size, date or source)"
            )),
        }
    }
}

/// Sort applications in place according to `key`.
pub fn sort_apps(apps: &mut [InstalledApp], key: SortKey) {
    match key {
        SortKey::Name => apps.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
        }),
        SortKey::Size => apps.sort_by(|a, b| {
            let a_size = a.size_bytes();
            let b_size = b.size_bytes();
            b_size
                .cmp(&a_size)
                .then_with(|| (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid)))
        }),
        SortKey::Date => apps.sort_by(|a, b| {
            let a_date = a.install_date.as_deref().map(str::trim).filter(|v| !v.is_empty());
            let b_date = b.install_date.as_deref().map(str::trim).filter(|v| !v.is_empty());
            // Newest first; missing dates sort last.
            match (a_date, b_date) {
                (Some(left), Some(right)) => right
                    .cmp(left)
                    .then_with(|| (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid)),
            }
        }),
        SortKey::Source => apps.sort_by(|a, b| {
            (
                a.primary_source().label().to_lowercase(),
                a.name.to_lowercase(),
                &a.uid,
            )
                .cmp(&(
                    b.primary_source().label().to_lowercase(),
                    b.name.to_lowercase(),
                    &b.uid,
                ))
        }),
    }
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
    /// Only apps with an available update.
    pub only_updates: bool,
    /// Only apps flagged as orphaned/broken.
    pub only_broken: bool,
    /// Only apps pinned in configuration.
    pub only_pinned: bool,
    /// Pinned UIDs used when `only_pinned` is set.
    pub pinned_uids: Vec<String>,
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

    pub fn with_only_updates(mut self, only_updates: bool) -> Self {
        self.only_updates = only_updates;
        self
    }

    pub fn with_only_broken(mut self, only_broken: bool) -> Self {
        self.only_broken = only_broken;
        self
    }

    pub fn with_only_pinned(mut self, only_pinned: bool) -> Self {
        self.only_pinned = only_pinned;
        self
    }

    pub fn with_pinned_uids(mut self, pinned_uids: Vec<String>) -> Self {
        self.pinned_uids = pinned_uids;
        self
    }

    /// True when `app` satisfies every active constraint.
    pub fn matches(&self, app: &InstalledApp) -> bool {
        if app.is_other && !self.include_other {
            return false;
        }
        if self.only_updates && !app.has_update() {
            return false;
        }
        if self.only_broken && !app.is_broken {
            return false;
        }
        if self.only_pinned && !self.pinned_uids.iter().any(|uid| uid == &app.uid) {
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

    /// Return the matching apps sorted by `key`.
    pub fn apply_sorted(&self, apps: &[InstalledApp], key: SortKey) -> Vec<InstalledApp> {
        let mut matched = self.apply(apps);
        sort_apps(&mut matched, key);
        matched
    }

    /// True when any non-default filter (other than search) is active.
    pub fn has_active_filters(&self) -> bool {
        !self.sources.is_empty()
            || self.app_type.is_some()
            || self.only_updates
            || self.only_broken
            || self.only_pinned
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
        assert_eq!(parse_source_selector("dev").unwrap().len(), 5);
        assert!(parse_source_selector("dev").unwrap().contains(&SourceKind::Mise));
        assert_eq!(parse_source_selector("mise").unwrap(), vec![SourceKind::Mise]);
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

    #[test]
    fn updates_broken_and_pinned_filters_match_expected_apps() {
        use crate::model::UpdateInfo;
        let info = UpdateInfo {
            current_version: "1.0".into(),
            available_version: "2.0".into(),
            update_cmd: vec!["pkexec".into(), "dnf".into(), "upgrade".into(), "-y".into(), "firefox".into()],
            dry_run_cmd: None,
            requires_elevation: true,
            is_userspace: false,
        };
        let mut apps = sample_apps();
        apps[0].update_info = Some(info);
        apps[1].is_broken = true;
        apps[1].broken_reason = Some("Target executable not found: /missing".into());

        let updates = Filter::new().with_only_updates(true).apply(&apps);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id, "firefox");

        let broken = Filter::new().with_only_broken(true).apply(&apps);
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].id, "org.gnome.Files");

        let pinned = Filter::new()
            .with_only_pinned(true)
            .with_pinned_uids(vec!["cargo:ripgrep".into()])
            .apply(&apps);
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].id, "ripgrep");

        // Combined filters are ANDed.
        let combined = Filter::new()
            .with_only_updates(true)
            .with_only_broken(true)
            .apply(&apps);
        assert!(combined.is_empty());

        // only_updates still hides `is_other` unless explicitly included.
        let mut app_with_update = InstalledApp::new(SourceKind::Dnf, "font", "Font")
            .with_other(true)
            .with_update_info(UpdateInfo {
                current_version: "1".into(),
                available_version: "2".into(),
                update_cmd: vec!["pkexec".into(), "dnf".into(), "upgrade".into(), "-y".into(), "font".into()],
                dry_run_cmd: None,
                requires_elevation: true,
                is_userspace: false,
            });
        assert!(Filter::new().with_only_updates(true).matches(&app_with_update) == false);
        app_with_update.is_other = true;
        assert!(Filter::new()
            .with_only_updates(true)
            .with_include_other(true)
            .matches(&app_with_update));
    }

    #[test]
    fn sort_keys_order_by_name_size_date_and_source() {
        let mut apps = vec![
            InstalledApp::new(SourceKind::Dnf, "zeta", "Zeta")
                .with_size("10 MB")
                .with_install_date("2026-01-01"),
            InstalledApp::new(SourceKind::Flatpak, "alpha", "alpha")
                .with_size("2 GiB")
                .with_install_date("2026-12-01"),
            InstalledApp::new(SourceKind::Cargo, "mid", "Mid")
                .with_install_date("2026-06-01"),
            InstalledApp::new(SourceKind::Dnf, "beta", "Beta")
                .with_size("not-a-size"),
        ];
        let mut by_name = apps.clone();
        sort_apps(&mut by_name, SortKey::Name);
        let names: Vec<&str> = by_name.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Beta", "Mid", "Zeta"]);

        let mut by_size = apps.clone();
        sort_apps(&mut by_size, SortKey::Size);
        let names: Vec<&str> = by_size.iter().map(|a| a.name.as_str()).collect();
        // Largest known size first, unknown sizes last (alphabetical).
        assert_eq!(names, vec!["alpha", "Zeta", "Beta", "Mid"]);

        let mut by_date = apps.clone();
        sort_apps(&mut by_date, SortKey::Date);
        let names: Vec<&str> = by_date.iter().map(|a| a.name.as_str()).collect();
        // Newest date first, missing dates last.
        assert_eq!(names, vec!["alpha", "Mid", "Zeta", "Beta"]);

        let mut by_source = apps.clone();
        sort_apps(&mut by_source, SortKey::Source);
        let sources: Vec<&str> = by_source.iter().map(|a| a.primary_source().label()).collect();
        assert_eq!(sources, vec!["Cargo", "DNF", "DNF", "Flatpak"]);

        assert_eq!("name".parse::<SortKey>().unwrap(), SortKey::Name);
        assert_eq!("SIZE".parse::<SortKey>().unwrap(), SortKey::Size);
        assert_eq!("install-date".parse::<SortKey>().unwrap(), SortKey::Date);
        assert_eq!("source".parse::<SortKey>().unwrap(), SortKey::Source);
        assert!("bogus".parse::<SortKey>().is_err());
        assert_eq!(SortKey::Name.next(), SortKey::Size);
        assert_eq!(SortKey::Size.next(), SortKey::Date);
        assert_eq!(SortKey::Date.next(), SortKey::Source);
        assert_eq!(SortKey::Source.next(), SortKey::Name);

        let filtered = Filter::new()
            .with_sources(vec![SourceKind::Dnf])
            .apply_sorted(&apps, SortKey::Name);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].name, "Beta");
        apps.clear();
    }
}
