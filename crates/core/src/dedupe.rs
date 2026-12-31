//! Multi-stage deduplication engine.
//!
//! Raw provider output contains one record per ecosystem: a Firefox Flatpak, a
//! Firefox `.desktop` file, a native `firefox` RPM and the `/usr/bin/firefox`
//! it owns are four different raw rows that describe one application. This
//! module merges them deterministically in four stages:
//!
//! 1. **Exact ID match (Flatpak & Snap):** desktop entries named after a
//!    Flatpak app ID (`org.mozilla.firefox.desktop`) or a Snap desktop ID
//!    (`firefox_firefox.desktop`) are folded into the Flatpak/Snap record.
//!    Records whose `desktop_file` was already claimed by an ecosystem that
//!    manages its own entries (Distrobox, AppImage) are dropped.
//! 2. **Executable ownership (native packages):** native packages of the same
//!    provider family are queried once per batch for their file lists
//!    (`rpm -q --filesbypkg`, `dpkg-query -L`, `pacman -Ql`). A desktop entry
//!    whose resolved `Exec=` path is owned by a user-installed package is
//!    folded into that package. Packages that also ship executables in
//!    `/usr/bin` or `/bin` become `Hybrid`, otherwise `Gui`.
//! 3. **Normalized name fallback:** desktop entries still unmatched (for
//!    example on systems where ownership queries are unavailable) are matched
//!    by normalized executable basename against normalized package names.
//! 4. **CLI / Other classification:** remaining native packages that own no
//!    executable in `/usr/bin` or `/bin` (fonts, firmware, stray meta-packages)
//!    are flagged `is_other` so UIs can hide them behind "Other / System".
//!    When ownership data is unavailable the package stays visible.

use crate::desktop::DesktopEntry;
use crate::exec::{CommandOutput, CommandRunner, DEFAULT_TIMEOUT};
use crate::model::{AppType, InstalledApp, SourceKind};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Maximum number of package names passed to one ownership / file-list call.
const OWNERSHIP_CHUNK_SIZE: usize = 120;

/// Run the full deduplication pipeline.
///
/// `desktop_entries` supplies the parsed `Exec=` metadata for raw desktop
/// records (used for Flatpak/Snap `Exec=` fallbacks and normalized-name
/// matching). It may be empty: ID-based matching then works from the raw
/// `DesktopOnly` records alone.
pub fn deduplicate(
    raw_apps: Vec<InstalledApp>,
    desktop_entries: &[DesktopEntry],
    runner: &dyn CommandRunner,
) -> Vec<InstalledApp> {
    let entry_by_id: HashMap<String, &DesktopEntry> = desktop_entries
        .iter()
        .map(|entry| (entry.id.to_ascii_lowercase(), entry))
        .collect();

    let mut desktop_records: Vec<InstalledApp> = Vec::new();
    let mut flatpaks: Vec<InstalledApp> = Vec::new();
    let mut snaps: Vec<InstalledApp> = Vec::new();
    let mut natives: Vec<InstalledApp> = Vec::new();
    let mut others: Vec<InstalledApp> = Vec::new();
    let mut seen_uids: HashSet<String> = HashSet::new();

    for app in raw_apps {
        if !seen_uids.insert(app.uid.clone()) {
            continue;
        }
        match app.primary_source() {
            SourceKind::DesktopOnly => desktop_records.push(app),
            SourceKind::Flatpak => flatpaks.push(app),
            SourceKind::Snap => snaps.push(app),
            source if source.is_native_package_manager() => natives.push(app),
            _ => others.push(app),
        }
    }

    let mut consumed_desktop: HashSet<String> = HashSet::new();
    let mut claimed_desktop_files: HashSet<String> = HashSet::new();

    // ------------------------------------------------------------------
    // Stage 1a: Flatpak exact desktop-ID merge (with Exec fallback)
    // ------------------------------------------------------------------
    for flatpak in &mut flatpaks {
        let app_lower = flatpak.id.to_ascii_lowercase();
        let mut matched: Vec<usize> = Vec::new();
        for (index, desktop) in desktop_records.iter().enumerate() {
            if consumed_desktop.contains(&desktop.uid) {
                continue;
            }
            let id = desktop.id.to_ascii_lowercase();
            if id == app_lower
                || id.starts_with(&format!("{app_lower}."))
                || id.starts_with(&format!("{app_lower}-"))
            {
                matched.push(index);
            }
        }
        if matched.is_empty() {
            // Fallback: desktop entry whose Exec runs this Flatpak app under a
            // different file name (`flatpak run ... <app-id>`).
            for (index, desktop) in desktop_records.iter().enumerate() {
                if consumed_desktop.contains(&desktop.uid) {
                    continue;
                }
                let Some(entry) = entry_by_id.get(&desktop.id.to_ascii_lowercase()) else {
                    continue;
                };
                if entry_flatpak_run_id(entry).as_deref() == Some(app_lower.as_str()) {
                    matched.push(index);
                    break;
                }
            }
        }
        let primary_index = matched
            .iter()
            .copied()
            .find(|&index| desktop_records[index].id.eq_ignore_ascii_case(&flatpak.id))
            .or_else(|| matched.first().copied());
        if let Some(primary_index) = primary_index {
            let desktop = &desktop_records[primary_index];
            let entry = entry_by_id.get(&desktop.id.to_ascii_lowercase()).copied();
            merge_desktop_metadata(flatpak, desktop, entry);
            flatpak.app_type = AppType::Gui;
            for &index in &matched {
                consumed_desktop.insert(desktop_records[index].uid.clone());
            }
        }
    }

    // ------------------------------------------------------------------
    // Stage 1b: Snap exact desktop-ID merge (with Exec fallback)
    // ------------------------------------------------------------------
    for snap in &mut snaps {
        let snap_lower = snap.id.to_ascii_lowercase();
        let mut matched: Vec<usize> = Vec::new();
        for (index, desktop) in desktop_records.iter().enumerate() {
            if consumed_desktop.contains(&desktop.uid) {
                continue;
            }
            let id = desktop.id.to_ascii_lowercase();
            // Snap desktop IDs are `<snap>_<app>.desktop` (or the bare snap
            // name for single-app snaps).
            if id == snap_lower || id.starts_with(&format!("{snap_lower}_")) {
                matched.push(index);
            }
        }
        if matched.is_empty() {
            for (index, desktop) in desktop_records.iter().enumerate() {
                if consumed_desktop.contains(&desktop.uid) {
                    continue;
                }
                let Some(entry) = entry_by_id.get(&desktop.id.to_ascii_lowercase()) else {
                    continue;
                };
                if entry_snap_name(entry).as_deref() == Some(snap_lower.as_str()) {
                    matched.push(index);
                    break;
                }
            }
        }
        let primary_index = matched
            .iter()
            .copied()
            .find(|&index| {
                desktop_records[index]
                    .id
                    .eq_ignore_ascii_case(&format!("{}_{}", snap.id, snap.id))
            })
            .or_else(|| matched.first().copied());
        if let Some(primary_index) = primary_index {
            let desktop = &desktop_records[primary_index];
            let entry = entry_by_id.get(&desktop.id.to_ascii_lowercase()).copied();
            merge_desktop_metadata(snap, desktop, entry);
            snap.app_type = AppType::Gui;
            for &index in &matched {
                consumed_desktop.insert(desktop_records[index].uid.clone());
            }
        }
    }

    // Desktop entries already claimed by ecosystems that manage their own
    // desktop integration (Distrobox launchers/exports, AppImages with
    // Gear Lever-style entries) are never shown as standalone records.
    for app in flatpaks
        .iter()
        .chain(snaps.iter())
        .chain(others.iter())
    {
        if let Some(path) = &app.desktop_file {
            claimed_desktop_files.insert(path_key(path));
        }
    }

    // ------------------------------------------------------------------
    // Ownership index for native packages (batched file lists)
    // ------------------------------------------------------------------
    let ownership = query_ownership(runner, &natives);
    let mut merged_native: Vec<bool> = vec![false; natives.len()];

    // Normalized names of every native record, used by stage 3.
    let native_name_keys: Vec<HashSet<String>> = natives
        .iter()
        .map(|app| {
            let mut keys = HashSet::new();
            let from_id = normalize_match_key(&app.id);
            if !from_id.is_empty() {
                keys.insert(from_id);
            }
            let from_name = normalize_match_key(&app.name);
            if !from_name.is_empty() {
                keys.insert(from_name);
            }
            keys
        })
        .collect();

    // Remaining desktop records in deterministic order.
    let mut desktop_order: Vec<usize> = (0..desktop_records.len())
        .filter(|&index| {
            let desktop = &desktop_records[index];
            if consumed_desktop.contains(&desktop.uid) {
                return false;
            }
            match &desktop.desktop_file {
                Some(path) => !claimed_desktop_files.contains(&path_key(path)),
                None => true,
            }
        })
        .collect();
    desktop_order.sort_by(|&a, &b| {
        let key = |index: usize| {
            (
                desktop_records[index].id.to_ascii_lowercase(),
                desktop_records[index].uid.clone(),
            )
        };
        key(a).cmp(&key(b))
    });

    // ------------------------------------------------------------------
    // Stage 2a: exact executable-path identity (e.g. Nix store binaries)
    // ------------------------------------------------------------------
    let mut natives_by_exec: HashMap<String, usize> = HashMap::new();
    for (index, native) in natives.iter().enumerate() {
        if let Some(exec) = &native.exec_path {
            natives_by_exec
                .entry(canonical_key(exec))
                .or_insert(index);
        }
    }
    for &desktop_index in &desktop_order {
        let desktop = &desktop_records[desktop_index];
        if consumed_desktop.contains(&desktop.uid) {
            continue;
        }
        let Some(exec) = &desktop.exec_path else {
            continue;
        };
        let Some(&native_index) = natives_by_exec.get(&canonical_key(exec)) else {
            continue;
        };
        if merged_native[native_index] {
            continue;
        }
        let entry = entry_by_id.get(&desktop.id.to_ascii_lowercase()).copied();
        apply_desktop_to_native(
            &mut natives[native_index],
            desktop,
            entry,
            &ownership,
        );
        merged_native[native_index] = true;
        consumed_desktop.insert(desktop.uid.clone());
    }

    // ------------------------------------------------------------------
    // Stage 2b: executable ownership lookup (RPM / dpkg / pacman)
    // ------------------------------------------------------------------
    for &desktop_index in &desktop_order {
        let desktop = &desktop_records[desktop_index];
        if consumed_desktop.contains(&desktop.uid) {
            continue;
        }
        let Some(exec) = desktop.exec_path.as_deref() else {
            continue;
        };
        let Some((owner_source, owner_package)) = ownership.owner_of(exec) else {
            continue;
        };
        let owner_package = owner_package.to_string();
        let Some(native_index) = natives.iter().position(|native| {
            native.primary_source() == owner_source && native.id == owner_package
        }) else {
            continue;
        };
        if merged_native[native_index] {
            continue;
        }
        let entry = entry_by_id.get(&desktop.id.to_ascii_lowercase()).copied();
        apply_desktop_to_native(&mut natives[native_index], desktop, entry, &ownership);
        merged_native[native_index] = true;
        consumed_desktop.insert(desktop.uid.clone());
    }

    // ------------------------------------------------------------------
    // Stage 3: normalized name fallback
    // ------------------------------------------------------------------
    for &desktop_index in &desktop_order {
        let desktop = &desktop_records[desktop_index];
        if consumed_desktop.contains(&desktop.uid) {
            continue;
        }
        let entry = entry_by_id.get(&desktop.id.to_ascii_lowercase()).copied();
        let mut keys: Vec<String> = Vec::new();
        if let Some(entry) = entry {
            for basename in desktop_exec_basenames(entry) {
                let key = normalize_match_key(&basename);
                if !key.is_empty() {
                    keys.push(key);
                }
            }
        }
        if let Some(exec) = desktop.exec_path.as_deref() {
            if let Some(basename) = Path::new(exec).file_name().and_then(|name| name.to_str()) {
                let key = normalize_match_key(basename);
                if !key.is_empty() {
                    keys.push(key);
                }
            }
        }
        let id_key = normalize_match_key(&desktop.id);
        if !id_key.is_empty() {
            keys.push(id_key);
        }
        keys.sort();
        keys.dedup();

        let mut candidate: Option<usize> = None;
        'keys: for key in &keys {
            let mut hits = natives
                .iter()
                .enumerate()
                .filter(|(index, _)| !merged_native[*index] && native_name_keys[*index].contains(key));
            if let Some((first, _)) = hits.next() {
                if hits.next().is_none() {
                    candidate = Some(first);
                    break 'keys;
                }
                // Ambiguous key: try the next key rather than guessing.
            }
        }
        if let Some(native_index) = candidate {
            apply_desktop_to_native(&mut natives[native_index], desktop, entry, &ownership);
            merged_native[native_index] = true;
            consumed_desktop.insert(desktop.uid.clone());
        }
    }

    // ------------------------------------------------------------------
    // Stage 4: CLI / Other classification for remaining native packages
    // ------------------------------------------------------------------
    for (index, native) in natives.iter_mut().enumerate() {
        if merged_native[index] {
            // A merged native app is a real GUI application.
            native.is_other = false;
            continue;
        }
        let source = native.primary_source();
        // Apk world packages and Nix profile entries are explicit top-level
        // selections whose binaries live outside /usr/bin; keep them visible.
        if matches!(source, SourceKind::Apk | SourceKind::Nix) {
            native.is_other = false;
            native.app_type = AppType::Cli;
            continue;
        }
        match ownership.has_usr_bin(source, &native.id) {
            Some(false) => {
                native.is_other = true;
                native.app_type = AppType::Cli;
            }
            _ => {
                native.is_other = false;
                native.app_type = AppType::Cli;
            }
        }
    }

    // ------------------------------------------------------------------
    // LocalBin cleanup: drop wrappers whose real target is owned elsewhere
    // ------------------------------------------------------------------
    let mut claimed_execs: HashSet<String> = HashSet::new();
    for app in flatpaks
        .iter()
        .chain(snaps.iter())
        .chain(natives.iter())
        .chain(others.iter().filter(|app| app.primary_source() != SourceKind::LocalBin))
    {
        if let Some(exec) = &app.exec_path {
            claimed_execs.insert(canonical_key(exec));
        }
    }
    others.retain(|app| {
        if app.primary_source() != SourceKind::LocalBin {
            return true;
        }
        let Some(exec) = &app.exec_path else {
            return true;
        };
        if claimed_execs.contains(&canonical_key(exec)) {
            return false;
        }
        if let Some((source, package)) = ownership.owner_of(exec) {
            if natives
                .iter()
                .any(|native| native.primary_source() == source && native.id == package)
            {
                return false;
            }
        }
        true
    });

    // ------------------------------------------------------------------
    // Assemble and sort
    // ------------------------------------------------------------------
    let mut output: Vec<InstalledApp> = Vec::new();
    output.extend(flatpaks);
    output.extend(snaps);
    output.extend(natives);
    output.extend(others);
    for desktop in desktop_records {
        if consumed_desktop.contains(&desktop.uid) {
            continue;
        }
        if let Some(path) = &desktop.desktop_file {
            if claimed_desktop_files.contains(&path_key(path)) {
                continue;
            }
        }
        output.push(desktop);
    }
    output.sort_by(|a, b| {
        let key = |app: &InstalledApp| {
            (
                app.is_other,
                app.name.to_lowercase(),
                app.uid.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    output
}

// ---------------------------------------------------------------------------
// Ownership index
// ---------------------------------------------------------------------------

/// File-ownership knowledge gathered from batched provider queries.
#[derive(Debug, Default)]
pub struct OwnershipIndex {
    /// Normalized file path → (provider source, package name).
    owners: HashMap<String, (SourceKind, String)>,
    /// Whether a package ships an executable under `/usr/bin` or `/bin`.
    /// Absent means "not queried / unknown".
    has_bin: HashMap<(SourceKind, String), bool>,
}

impl OwnershipIndex {
    /// Owning `(source, package)` for a path, if known.
    pub fn owner_of(&self, path: &str) -> Option<(SourceKind, &str)> {
        self.owners
            .get(&normalize_owner_path(path))
            .map(|(source, package)| (*source, package.as_str()))
    }

    /// `Some(true)` when the package owns an executable in `/usr/bin` or
    /// `/bin`, `Some(false)` when its file list is known and has none, and
    /// `None` when ownership was not available for this package.
    pub fn has_usr_bin(&self, source: SourceKind, package: &str) -> Option<bool> {
        self.has_bin
            .get(&(source, package.to_string()))
            .copied()
    }
}

/// Query file ownership for all native records. Failures are silent (the
/// index simply lacks data), so one missing package manager never breaks the
/// scan.
pub fn query_ownership(runner: &dyn CommandRunner, natives: &[InstalledApp]) -> OwnershipIndex {
    let mut index = OwnershipIndex::default();

    // --- RPM (DNF + Zypper) -------------------------------------------
    let rpm_packages: Vec<(SourceKind, String)> = natives
        .iter()
        .filter(|app| matches!(app.primary_source(), SourceKind::Dnf | SourceKind::Zypper))
        .map(|app| (app.primary_source(), app.id.clone()))
        .collect();
    for chunk in rpm_packages.chunks(OWNERSHIP_CHUNK_SIZE) {
        let mut argv = vec![
            "rpm".to_string(),
            "-q".to_string(),
            "--filesbypkg".to_string(),
        ];
        argv.extend(chunk.iter().map(|(_, name)| name.clone()));
        let Some(output) = run_quiet(runner, &argv) else {
            continue;
        };
        let chunk_sources: HashMap<&str, SourceKind> = chunk
            .iter()
            .map(|(source, name)| (name.as_str(), *source))
            .collect();
        // Only packages that actually appear in the output get a `has_bin`
        // entry. Packages omitted by a partial/failed query stay unknown
        // (`None`) instead of being silently classified as "no executable".
        let mut observed: HashSet<&str> = HashSet::new();
        for raw_line in output.lines() {
            let line = raw_line.trim_end();
            if line.is_empty() {
                continue;
            }
            let Some((package, path)) = split_first_field(line) else {
                continue;
            };
            let Some(&source) = chunk_sources.get(package) else {
                continue;
            };
            if observed.insert(package) {
                index
                    .has_bin
                    .entry((source, package.to_string()))
                    .or_insert(false);
            }
            let normalized = normalize_owner_path(path);
            index
                .owners
                .insert(normalized.clone(), (source, package.to_string()));
            if is_usr_bin_path(&normalized) {
                index
                    .has_bin
                    .insert((source, package.to_string()), true);
            }
        }
    }

    // --- APT / dpkg ----------------------------------------------------
    let apt_packages: Vec<String> = natives
        .iter()
        .filter(|app| app.primary_source() == SourceKind::Apt)
        .map(|app| app.id.clone())
        .collect();
    for chunk in apt_packages.chunks(OWNERSHIP_CHUNK_SIZE) {
        let mut argv = vec!["dpkg-query".to_string(), "-L".to_string()];
        argv.extend(chunk.iter().cloned());
        let Some(output) = run_quiet(runner, &argv) else {
            continue;
        };
        let blocks = split_blank_line_blocks(&output);
        if blocks.len() != chunk.len() {
            // Without a clean 1:1 mapping between packages and blocks we
            // cannot attribute files reliably; leave has_bin unknown.
            continue;
        }
        for (package, block) in chunk.iter().zip(blocks.iter()) {
            index
                .has_bin
                .insert((SourceKind::Apt, package.clone()), false);
            for raw_line in block {
                let line = raw_line.trim_end();
                if !line.starts_with('/') {
                    // Skip localized diversion notes.
                    continue;
                }
                let normalized = normalize_owner_path(line);
                index
                    .owners
                    .insert(normalized.clone(), (SourceKind::Apt, package.clone()));
                if is_usr_bin_path(&normalized) {
                    index
                        .has_bin
                        .insert((SourceKind::Apt, package.clone()), true);
                }
            }
        }
    }

    // --- Pacman ----------------------------------------------------------
    let pacman_packages: Vec<String> = natives
        .iter()
        .filter(|app| app.primary_source() == SourceKind::Pacman)
        .map(|app| app.id.clone())
        .collect();
    for chunk in pacman_packages.chunks(OWNERSHIP_CHUNK_SIZE) {
        let mut argv = vec!["pacman".to_string(), "-Ql".to_string()];
        argv.extend(chunk.iter().cloned());
        let Some(output) = run_quiet(runner, &argv) else {
            continue;
        };
        let chunk_set: HashSet<&str> = chunk.iter().map(String::as_str).collect();
        let mut observed: HashSet<&str> = HashSet::new();
        for raw_line in output.lines() {
            let line = raw_line.trim_end();
            if line.is_empty() {
                continue;
            }
            let Some((package, path)) = split_first_field(line) else {
                continue;
            };
            if !chunk_set.contains(package) {
                continue;
            }
            if observed.insert(package) {
                index
                    .has_bin
                    .entry((SourceKind::Pacman, package.to_string()))
                    .or_insert(false);
            }
            let normalized = normalize_owner_path(path);
            index
                .owners
                .insert(normalized.clone(), (SourceKind::Pacman, package.to_string()));
            if is_usr_bin_path(&normalized) {
                index
                    .has_bin
                    .insert((SourceKind::Pacman, package.to_string()), true);
            }
        }
    }

    index
}

/// Run a command and return stdout only when it produced usable output.
fn run_quiet(runner: &dyn CommandRunner, argv: &[String]) -> Option<String> {
    match runner.run(argv, DEFAULT_TIMEOUT) {
        Ok(output) if output.success || !output.stdout.trim().is_empty() => Some(output.stdout),
        _ => None,
    }
}

/// Split `"package   /path/with spaces"` into `("package", "/path/with spaces")`.
fn split_first_field(line: &str) -> Option<(&str, &str)> {
    let index = line.find(char::is_whitespace)?;
    let package = &line[..index];
    let path = line[index..].trim_start();
    if package.is_empty() || path.is_empty() {
        None
    } else {
        Some((package, path))
    }
}

/// Split output into blocks separated by blank lines (for `dpkg-query -L`).
fn split_blank_line_blocks(output: &str) -> Vec<Vec<&str>> {
    let mut blocks = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Normalize a path for ownership comparison across usrmerge layouts:
/// `/bin/x` ≡ `/usr/bin/x`, `/sbin/x` ≡ `/usr/sbin/x`, and so on.
pub fn normalize_owner_path(path: &str) -> String {
    let path = path.trim();
    for (prefix, replacement) in [
        ("/bin/", "/usr/bin/"),
        ("/sbin/", "/usr/sbin/"),
        ("/lib64/", "/usr/lib64/"),
        ("/lib/", "/usr/lib/"),
    ] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return format!("{replacement}{rest}");
        }
    }
    path.to_string()
}

/// True when a (normalized) path is a file entry inside `/usr/bin` or `/bin`.
fn is_usr_bin_path(normalized_path: &str) -> bool {
    normalized_path
        .strip_prefix("/usr/bin/")
        .map(|rest| !rest.is_empty() && !rest.ends_with('/'))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Metadata merging helpers
// ---------------------------------------------------------------------------

fn merge_desktop_metadata(
    app: &mut InstalledApp,
    desktop: &InstalledApp,
    entry: Option<&DesktopEntry>,
) {
    if let Some(entry) = entry {
        if !entry.name.trim().is_empty() {
            app.name = entry.name.clone();
        }
        if let Some(description) = entry
            .comment
            .clone()
            .or_else(|| entry.generic_name.clone())
            .filter(|text| !text.trim().is_empty())
        {
            app.description = Some(description);
        }
        if let Some(icon) = entry.icon.clone().filter(|icon| !icon.trim().is_empty()) {
            app.icon_name = Some(icon);
        }
        app.desktop_file = Some(entry.path.clone());
    } else {
        if !desktop.name.trim().is_empty() {
            app.name = desktop.name.clone();
        }
        if let Some(description) = desktop
            .description
            .clone()
            .filter(|text| !text.trim().is_empty())
        {
            app.description = Some(description);
        }
        if let Some(icon) = desktop.icon_name.clone() {
            app.icon_name = Some(icon);
        }
        if let Some(path) = &desktop.desktop_file {
            app.desktop_file = Some(path.clone());
        }
    }
    app.add_source(SourceKind::DesktopOnly);
}

fn apply_desktop_to_native(
    native: &mut InstalledApp,
    desktop: &InstalledApp,
    entry: Option<&DesktopEntry>,
    ownership: &OwnershipIndex,
) {
    merge_desktop_metadata(native, desktop, entry);
    native.is_other = false;
    native.app_type = match ownership.has_usr_bin(native.primary_source(), &native.id) {
        Some(true) => AppType::Hybrid,
        _ => AppType::Gui,
    };
}

/// Extract the Flatpak application ID from `flatpak run ... <app-id>`.
fn entry_flatpak_run_id(entry: &DesktopEntry) -> Option<String> {
    let argv = &entry.exec_argv;
    let flatpak_index = argv.iter().position(|token| {
        Path::new(token).file_name().and_then(|name| name.to_str()) == Some("flatpak")
    })?;
    let rest = &argv[flatpak_index + 1..];
    let run_index = rest.iter().position(|token| token == "run")?;
    for token in &rest[run_index + 1..] {
        if token == "--" {
            break;
        }
        if token.starts_with('-') || token.contains('=') || token.contains('/') {
            continue;
        }
        if token.contains('.') {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

/// Extract the snap name from `/snap/bin/<name> ...` or `snap run <name>`.
fn entry_snap_name(entry: &DesktopEntry) -> Option<String> {
    let argv = &entry.exec_argv;
    for token in argv {
        if let Some(rest) = token.strip_prefix("/snap/bin/") {
            let name = rest.split('/').next().unwrap_or("");
            if !name.is_empty() {
                return Some(name.to_ascii_lowercase());
            }
        }
    }
    for window in argv.windows(3) {
        if Path::new(&window[0]).file_name().and_then(|name| name.to_str()) == Some("snap")
            && window[1] == "run"
            && !window[2].starts_with('-')
        {
            return Some(window[2].to_ascii_lowercase());
        }
    }
    None
}

/// Executable names from a desktop entry's `Exec=` / `TryExec=` fields.
fn desktop_exec_basenames(entry: &DesktopEntry) -> Vec<String> {
    let mut names = Vec::new();
    let mut skip_next = false;
    for token in &entry.exec_argv {
        if skip_next {
            skip_next = false;
            continue;
        }
        if token == "env" || token.ends_with("/env") {
            continue;
        }
        if token.starts_with('-') {
            // Options such as `-u VAR` consume an argument; harmless to skip
            // only the flag itself for basename matching.
            continue;
        }
        if token.contains('=') && !token.starts_with('/') {
            // Environment assignment (`FOO=bar`).
            continue;
        }
        if let Some(basename) = Path::new(token).file_name().and_then(|name| name.to_str()) {
            if !basename.is_empty() {
                names.push(basename.to_string());
            }
        }
        break;
    }
    if let Some(try_exec) = &entry.try_exec {
        if let Some(basename) = Path::new(try_exec).file_name().and_then(|name| name.to_str()) {
            names.push(basename.to_string());
        }
    }
    names
}

/// Normalize a name for the stage-3 fallback: lowercase alphanumerics with
/// punctuation removed and trailing version-like numeric tokens dropped.
///
/// * `gnome-calculator` → `gnomecalculator`
/// * `gimp-3.0` → `gimp`
/// * `org.gnome.Nautilus` → `orggnomenautilus`
pub fn normalize_match_key(name: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    // Drop trailing pure-digit tokens (version suffixes split on `.`, `-`).
    while tokens.len() > 0 && tokens.last().map(|t| t.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) {
        tokens.pop();
    }
    tokens.concat()
}

fn path_key(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical.to_string_lossy().into_owned()
}

fn canonical_key(path: &str) -> String {
    let raw = Path::new(path);
    let canonical = std::fs::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
    canonical.to_string_lossy().into_owned()
}

/// Helper used in tests and integration tests: build a successful
/// `CommandOutput`.
#[doc(hidden)]
pub fn fixture_output(program: &str, stdout: &str) -> CommandOutput {
    CommandOutput {
        program: program.to_string(),
        args: Vec::new(),
        exit_code: Some(0),
        success: true,
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop;
    use std::path::PathBuf;
    use std::time::Duration;

    /// Runner returning canned stdout per program name; unknown programs fail.
    struct ProgramRunner {
        outputs: HashMap<String, String>,
    }

    impl ProgramRunner {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Self {
                outputs: pairs
                    .iter()
                    .map(|(program, stdout)| (program.to_string(), stdout.to_string()))
                    .collect(),
            }
        }
    }

    impl CommandRunner for ProgramRunner {
        fn run(
            &self,
            argv: &[String],
            _timeout: Duration,
        ) -> Result<CommandOutput, crate::exec::ExecError> {
            let program = argv.first().cloned().unwrap_or_default();
            if let Some(stdout) = self.outputs.get(&program) {
                Ok(fixture_output(&program, stdout))
            } else {
                Ok(CommandOutput {
                    program,
                    args: argv[1..].to_vec(),
                    exit_code: Some(1),
                    success: false,
                    stdout: String::new(),
                    stderr: "unavailable".to_string(),
                })
            }
        }
    }

    fn desktop_app(
        id: &str,
        name: &str,
        desktop_file: &str,
        exec_path: Option<&str>,
        icon: Option<&str>,
        description: Option<&str>,
    ) -> InstalledApp {
        let mut app = InstalledApp::new(SourceKind::DesktopOnly, id, name)
            .with_app_type(AppType::Gui)
            .with_desktop_file(PathBuf::from(desktop_file))
            .with_origin("XDG desktop entry");
        if let Some(exec) = exec_path {
            app = app.with_exec_path(exec);
        }
        if let Some(icon) = icon {
            app = app.with_icon(icon);
        }
        if let Some(description) = description {
            app = app.with_description(description);
        }
        app
    }

    #[test]
    fn normalizes_match_keys() {
        assert_eq!(normalize_match_key("gnome-calculator"), "gnomecalculator");
        assert_eq!(normalize_match_key("gimp-3.0"), "gimp");
        assert_eq!(normalize_match_key("org.gnome.Nautilus"), "orggnomenautilus");
        assert_eq!(normalize_match_key("python3.12"), "python3");
        assert_eq!(normalize_match_key("2048"), "");
        assert_eq!(normalize_owner_path("/bin/foo"), "/usr/bin/foo");
        assert_eq!(normalize_owner_path("/usr/sbin/bar"), "/usr/sbin/bar");
    }

    #[test]
    fn stage1_merges_flatpak_and_snap_desktop_entries() {
        let runner = ProgramRunner::new(&[]);
        let flatpak = InstalledApp::new(SourceKind::Flatpak, "org.example.Browser", "Browser")
            .with_version("128.0");
        let snap = InstalledApp::new(SourceKind::Snap, "notes", "notes").with_version("1.0");
        let raw = vec![
            desktop_app(
                "org.example.Browser",
                "Example Browser",
                "/usr/share/applications/org.example.Browser.desktop",
                None,
                Some("org.example.Browser"),
                Some("Browse the web"),
            ),
            desktop_app(
                "notes_notes",
                "Notes",
                "/var/lib/snapd/desktop/applications/notes_notes.desktop",
                None,
                Some("notes"),
                Some("Take notes"),
            ),
            desktop_app(
                "unowned",
                "Unowned App",
                "/usr/share/applications/unowned.desktop",
                None,
                Some("unowned"),
                None,
            ),
            flatpak,
            snap,
        ];
        let out = deduplicate(raw, &[], &runner);
        assert_eq!(out.len(), 3);

        let fp = out.iter().find(|a| a.uid == "flatpak:org.example.Browser").unwrap();
        assert_eq!(fp.name, "Example Browser");
        assert_eq!(fp.description.as_deref(), Some("Browse the web"));
        assert_eq!(fp.icon_name.as_deref(), Some("org.example.Browser"));
        assert_eq!(fp.app_type, AppType::Gui);
        assert!(fp.has_source(SourceKind::Flatpak));
        assert!(fp.has_source(SourceKind::DesktopOnly));
        assert!(fp.desktop_file.as_ref().unwrap().ends_with("org.example.Browser.desktop"));
        assert!(!out.iter().any(|a| a.uid == "desktoponly:org.example.Browser"));

        let snap_out = out.iter().find(|a| a.uid == "snap:notes").unwrap();
        assert_eq!(snap_out.name, "Notes");
        assert_eq!(snap_out.app_type, AppType::Gui);
        assert!(snap_out.has_source(SourceKind::DesktopOnly));
        assert!(!out.iter().any(|a| a.uid == "desktoponly:notes_notes"));

        assert!(out.iter().any(|a| a.uid == "desktoponly:unowned"));
    }

    #[test]
    fn stage1_exec_fallback_merges_flatpak_with_differently_named_desktop() {
        let runner = ProgramRunner::new(&[]);
        let content = "[Desktop Entry]\nType=Application\nName=Example Browser\nComment=Web\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=example org.example.Browser %u\nIcon=org.example.Browser\n";
        let entry = desktop::parse_desktop_file(
            Path::new("/usr/share/applications/example-browser.desktop"),
            content,
        )
        .unwrap();
        let flatpak = InstalledApp::new(SourceKind::Flatpak, "org.example.Browser", "Browser");
        let raw = vec![
            desktop_app(
                "example-browser",
                "Example Browser",
                "/usr/share/applications/example-browser.desktop",
                None,
                Some("org.example.Browser"),
                Some("Web"),
            ),
            flatpak,
        ];
        let out = deduplicate(raw, &[entry], &runner);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].uid, "flatpak:org.example.Browser");
        assert_eq!(out[0].name, "Example Browser");
        assert!(out[0].has_source(SourceKind::DesktopOnly));
    }

    #[test]
    fn stage2_rpm_ownership_merges_and_classifies() {
        let rpm = "\
firefox /usr/lib64/firefox/firefox\n\
firefox /usr/bin/firefox\n\
firefox /usr/share/applications/org.mozilla.firefox.desktop\n\
gimp /usr/lib64/gimp/2.0/plug-ins/file-png\n\
gimp /usr/bin/gimp\n\
simple-scan /usr/libexec/simple-scan\n\
fonts-demo /usr/share/fonts/demo/demo.ttf\n\
ripgrep /usr/bin/rg\n";
        let runner = ProgramRunner::new(&[("rpm", rpm)]);
        let dnf = |name: &str| {
            InstalledApp::new(SourceKind::Dnf, name, name)
                .with_origin("dnf (user-installed)")
                .with_uninstall(vec![
                    "pkexec".into(),
                    "dnf".into(),
                    "remove".into(),
                    "-y".into(),
                    name.to_string(),
                ])
        };
        let raw = vec![
            dnf("firefox"),
            dnf("gimp"),
            dnf("simple-scan"),
            dnf("fonts-demo"),
            dnf("ripgrep"),
            desktop_app(
                "firefox",
                "Mozilla Firefox",
                "/usr/share/applications/firefox.desktop",
                Some("/usr/bin/firefox"),
                Some("firefox"),
                Some("Web browser"),
            ),
            desktop_app(
                "gimp",
                "GNU Image Manipulation Program",
                "/usr/share/applications/gimp.desktop",
                Some("/usr/bin/gimp"),
                Some("gimp"),
                Some("Image editor"),
            ),
            desktop_app(
                "simple-scan",
                "Document Scanner",
                "/usr/share/applications/simple-scan.desktop",
                Some("/usr/libexec/simple-scan"),
                Some("simple-scan"),
                Some("Scan documents"),
            ),
        ];
        let out = deduplicate(raw, &[], &runner);

        let firefox = out.iter().find(|a| a.uid == "dnf:firefox").unwrap();
        assert_eq!(firefox.name, "Mozilla Firefox");
        assert_eq!(firefox.description.as_deref(), Some("Web browser"));
        assert_eq!(firefox.app_type, AppType::Hybrid);
        assert!(firefox.has_source(SourceKind::Dnf));
        assert!(firefox.has_source(SourceKind::DesktopOnly));
        assert_eq!(firefox.uninstall_cmd, vec!["pkexec", "dnf", "remove", "-y", "firefox"]);
        assert!(!firefox.is_other);

        let gimp = out.iter().find(|a| a.uid == "dnf:gimp").unwrap();
        assert_eq!(gimp.app_type, AppType::Hybrid);

        let scanner = out.iter().find(|a| a.uid == "dnf:simple-scan").unwrap();
        assert_eq!(scanner.name, "Document Scanner");
        assert_eq!(scanner.app_type, AppType::Gui);
        assert!(!scanner.is_other);

        let fonts = out.iter().find(|a| a.uid == "dnf:fonts-demo").unwrap();
        assert!(fonts.is_other, "font package owns no /usr/bin executable");

        let ripgrep = out.iter().find(|a| a.uid == "dnf:ripgrep").unwrap();
        assert!(!ripgrep.is_other);
        assert_eq!(ripgrep.app_type, AppType::Cli);

        // No standalone desktop entries remain for merged apps.
        assert!(!out.iter().any(|a| a.primary_source() == SourceKind::DesktopOnly));

        // Stage 2 output is sorted with hidden Other entries last.
        assert!(out.last().unwrap().is_other);
    }

    #[test]
    fn stage2_apt_dpkg_ownership_uses_blank_line_blocks() {
        let dpkg = "\
/.\n/usr\n/usr/bin\n/usr/bin/firefox\n/usr/lib/firefox/libx.so\n\n\
/.\n/usr\n/usr/bin\n/usr/bin/vim\n/usr/bin/vim.basic\n\n\
/.\n/usr\n/usr/share/fonts/demo.ttf\n";
        let runner = ProgramRunner::new(&[("dpkg-query", dpkg)]);
        let raw = vec![
            InstalledApp::new(SourceKind::Apt, "firefox", "firefox"),
            InstalledApp::new(SourceKind::Apt, "vim", "vim").with_origin("apt (manual)"),
            InstalledApp::new(SourceKind::Apt, "fonts-demo", "fonts-demo"),
            desktop_app(
                "firefox",
                "Firefox Web Browser",
                "/usr/share/applications/firefox.desktop",
                Some("/usr/bin/firefox"),
                Some("firefox"),
                Some("Browse the Web"),
            ),
        ];
        let out = deduplicate(raw, &[], &runner);
        let firefox = out.iter().find(|a| a.uid == "apt:firefox").unwrap();
        assert_eq!(firefox.name, "Firefox Web Browser");
        assert_eq!(firefox.app_type, AppType::Hybrid);
        let vim = out.iter().find(|a| a.uid == "apt:vim").unwrap();
        assert!(!vim.is_other);
        let fonts = out.iter().find(|a| a.uid == "apt:fonts-demo").unwrap();
        assert!(fonts.is_other);
        assert!(out.iter().all(|a| a.primary_source() != SourceKind::DesktopOnly));
    }

    #[test]
    fn stage2_pacman_ownership_merges_gui_without_usr_bin() {
        let pacman = "\
firefox /usr/\n\
firefox /usr/bin/\n\
firefox /usr/bin/firefox\n\
firefox /usr/lib/firefox/libx.so\n\
htop /usr/bin/htop\n\
kde-l10n /usr/share/locale/de/LC_MESSAGES/kde.mo\n";
        let runner = ProgramRunner::new(&[("pacman", pacman)]);
        let mut firefox = InstalledApp::new(SourceKind::Pacman, "firefox", "firefox");
        firefox.dry_run_cmd = Some(vec![
            "pacman".into(), "-Rns".into(), "--print".into(), "--print-format".into(), "%n".into(), "firefox".into(),
        ]);
        let raw = vec![
            firefox,
            InstalledApp::new(SourceKind::Pacman, "htop", "htop"),
            InstalledApp::new(SourceKind::Pacman, "kde-l10n", "kde-l10n"),
            desktop_app(
                "firefox",
                "Firefox",
                "/usr/share/applications/firefox.desktop",
                Some("/usr/bin/firefox"),
                Some("firefox"),
                None,
            ),
        ];
        let out = deduplicate(raw, &[], &runner);
        let firefox = out.iter().find(|a| a.uid == "pacman:firefox").unwrap();
        assert_eq!(firefox.app_type, AppType::Hybrid);
        assert!(firefox.has_source(SourceKind::DesktopOnly));
        let l10n = out.iter().find(|a| a.uid == "pacman:kde-l10n").unwrap();
        assert!(l10n.is_other, "package with only locale files is Other");
        let htop = out.iter().find(|a| a.uid == "pacman:htop").unwrap();
        assert!(!htop.is_other);
    }

    #[test]
    fn stage3_normalized_name_fallback_merges_without_ownership_data() {
        let runner = ProgramRunner::new(&[]);
        let nautilus_entry = desktop::parse_desktop_file(
            Path::new("/usr/share/applications/org.gnome.Nautilus.desktop"),
            "[Desktop Entry]\nType=Application\nName=Files\nComment=Access and organize files\nExec=nautilus --new-window %U\nIcon=org.gnome.Nautilus\n",
        )
        .unwrap();
        let gimp_entry = desktop::parse_desktop_file(
            Path::new("/usr/share/applications/gimp.desktop"),
            "[Desktop Entry]\nType=Application\nName=GNU Image Manipulation Program\nExec=/usr/bin/gimp-3.0 %U\nIcon=gimp\n",
        )
        .unwrap();
        let raw = vec![
            InstalledApp::new(SourceKind::Dnf, "nautilus", "nautilus").with_version("47.0"),
            InstalledApp::new(SourceKind::Dnf, "gimp", "gimp").with_version("2.10.38"),
            InstalledApp::new(SourceKind::Apt, "unrelated", "unrelated"),
            desktop_app(
                "org.gnome.Nautilus",
                "Files",
                "/usr/share/applications/org.gnome.Nautilus.desktop",
                None,
                Some("org.gnome.Nautilus"),
                Some("Access and organize files"),
            ),
            desktop_app(
                "gimp",
                "GNU Image Manipulation Program",
                "/usr/share/applications/gimp.desktop",
                None,
                Some("gimp"),
                None,
            ),
        ];
        let out = deduplicate(raw, &[nautilus_entry, gimp_entry], &runner);
        let files = out.iter().find(|a| a.uid == "dnf:nautilus").unwrap();
        assert_eq!(files.name, "Files");
        assert_eq!(files.app_type, AppType::Gui);
        assert!(files.has_source(SourceKind::DesktopOnly));
        assert_eq!(files.version.as_deref(), Some("47.0"));
        let gimp = out.iter().find(|a| a.uid == "dnf:gimp").unwrap();
        assert_eq!(gimp.name, "GNU Image Manipulation Program");
        assert!(gimp.has_source(SourceKind::DesktopOnly));
        assert!(!out.iter().any(|a| a.primary_source() == SourceKind::DesktopOnly));
        // Without ownership data nothing is hidden as Other.
        assert!(out.iter().all(|a| !a.is_other));
    }

    #[test]
    fn claimed_desktop_files_from_distrobox_are_not_duplicated() {
        let runner = ProgramRunner::new(&[]);
        let distrobox = InstalledApp::new(SourceKind::Distrobox, "ubuntu-dev:demo-viewer", "Demo Viewer")
            .with_desktop_file("/home/user/.local/share/applications/demo-viewer.desktop")
            .with_origin("distrobox: ubuntu-dev");
        let raw = vec![
            distrobox,
            desktop_app(
                "demo-viewer",
                "Demo Viewer",
                "/home/user/.local/share/applications/demo-viewer.desktop",
                None,
                Some("demo-viewer"),
                None,
            ),
        ];
        let out = deduplicate(raw, &[], &runner);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].primary_source(), SourceKind::Distrobox);
    }

    #[test]
    fn localbin_shadowed_by_other_provider_is_dropped() {
        let runner = ProgramRunner::new(&[]);
        let cargo = InstalledApp::new(SourceKind::Cargo, "ripgrep", "ripgrep")
            .with_exec_path("/home/user/.cargo/bin/rg");
        let local = InstalledApp::new(SourceKind::LocalBin, "rg", "rg")
            .with_exec_path("/home/user/.cargo/bin/rg");
        let kept = InstalledApp::new(SourceKind::LocalBin, "mytool", "mytool")
            .with_exec_path("/home/user/.local/bin/mytool");
        let out = deduplicate(vec![cargo, local, kept], &[], &runner);
        assert!(out.iter().any(|a| a.uid == "cargo:ripgrep"));
        assert!(out.iter().any(|a| a.uid == "localbin:mytool"));
        assert!(!out.iter().any(|a| a.uid == "localbin:rg"));
    }

    #[test]
    fn ownership_partial_output_leaves_unobserved_packages_unknown() {
        // rpm reported alpha and beta but omitted gamma entirely (e.g. a
        // package that disappeared between listing and the batched query).
        let runner = ProgramRunner::new(&[(
            "rpm",
            "alpha /usr/bin/alpha\nbeta /usr/share/doc/beta/README\n",
        )]);
        let natives = vec![
            InstalledApp::new(SourceKind::Dnf, "alpha", "alpha"),
            InstalledApp::new(SourceKind::Dnf, "beta", "beta"),
            InstalledApp::new(SourceKind::Dnf, "gamma", "gamma"),
        ];
        let index = query_ownership(&runner, &natives);
        assert_eq!(index.has_usr_bin(SourceKind::Dnf, "alpha"), Some(true));
        assert_eq!(index.has_usr_bin(SourceKind::Dnf, "beta"), Some(false));
        assert_eq!(index.has_usr_bin(SourceKind::Dnf, "gamma"), None);
        assert_eq!(index.owner_of("/usr/bin/alpha"), Some((SourceKind::Dnf, "alpha")));
        // Normalized ownership covers /bin → /usr/bin usrmerge paths.
        assert_eq!(index.owner_of("/bin/alpha"), Some((SourceKind::Dnf, "alpha")));

        // In the pipeline, beta (known, no executable) is hidden as Other
        // while gamma (unknown) stays visible.
        let runner_index = ProgramRunner::new(&[(
            "rpm",
            "alpha /usr/bin/alpha\nbeta /usr/share/doc/beta/README\n",
        )]);
        let out = deduplicate(natives.clone(), &[], &runner_index);
        let by_id = |id: &str| out.iter().find(|a| a.id == id).unwrap();
        assert!(!by_id("alpha").is_other);
        assert!(by_id("beta").is_other);
        assert!(!by_id("gamma").is_other);

        // Same guarantee for pacman's batched `-Ql`.
        let pacman_runner = ProgramRunner::new(&[("pacman", "alpha /usr/bin/alpha\n")]);
        let pacman = vec![
            InstalledApp::new(SourceKind::Pacman, "alpha", "alpha"),
            InstalledApp::new(SourceKind::Pacman, "beta", "beta"),
        ];
        let index = query_ownership(&pacman_runner, &pacman);
        assert_eq!(index.has_usr_bin(SourceKind::Pacman, "alpha"), Some(true));
        assert_eq!(index.has_usr_bin(SourceKind::Pacman, "beta"), None);
    }

    #[test]
    fn flatpak_records_for_both_scopes_survive_and_merge_one_desktop_entry() {
        let runner = ProgramRunner::new(&[]);
        let system = InstalledApp::new(SourceKind::Flatpak, "org.example.App", "Example")
            .with_app_type(AppType::Gui)
            .with_version("1.0");
        let mut user = InstalledApp::new(SourceKind::Flatpak, "org.example.App", "Example")
            .with_app_type(AppType::Gui)
            .with_version("1.1");
        user.uid = "flatpak:org.example.App@user".to_string();
        user.uninstall_cmd = vec![
            "flatpak".into(),
            "uninstall".into(),
            "-y".into(),
            "--user".into(),
            "org.example.App".into(),
        ];
        let desktop = desktop_app(
            "org.example.App",
            "Example App",
            "/usr/share/applications/org.example.App.desktop",
            None,
            Some("org.example.App"),
            Some("Example description"),
        );
        let out = deduplicate(vec![system, user, desktop], &[], &runner);
        let system = out.iter().find(|a| a.uid == "flatpak:org.example.App").unwrap();
        let user = out.iter().find(|a| a.uid == "flatpak:org.example.App@user").unwrap();
        assert_eq!(system.name, "Example App");
        assert!(system.has_source(SourceKind::DesktopOnly));
        assert_eq!(user.name, "Example");
        assert!(!user.has_source(SourceKind::DesktopOnly));
        assert_eq!(user.uninstall_cmd[3], "--user");
        assert_eq!(out.len(), 2);
        assert!(!out.iter().any(|a| a.primary_source() == SourceKind::DesktopOnly));
    }

    #[test]
    fn snap_desktop_id_merge_does_not_depend_on_directory_location() {
        let runner = ProgramRunner::new(&[]);
        let snap = InstalledApp::new(SourceKind::Snap, "notes", "notes");
        let desktop = desktop_app(
            "notes_notes",
            "Notes",
            "/home/user/.local/share/applications/notes_notes.desktop",
            None,
            None,
            None,
        );
        let out = deduplicate(vec![snap, desktop], &[], &runner);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].uid, "snap:notes");
        assert_eq!(out[0].name, "Notes");
        assert!(out[0].has_source(SourceKind::DesktopOnly));
    }

    #[test]
    fn appimage_from_desktop_and_dir_scan_deduplicates_preserving_metadata_and_size() {
        let runner = ProgramRunner::new(&[]);
        // DesktopProvider runs first and emits an AppImage record with rich
        // desktop metadata + binary size.
        let mut from_desktop = InstalledApp::new(
            SourceKind::AppImage,
            "CoolApp-1.0.0.AppImage",
            "Cool App",
        )
        .with_app_type(AppType::Gui)
        .with_version("1.0.0")
        .with_size("48.2 MiB")
        .with_description("Friendly portable app")
        .with_icon("coolapp")
        .with_exec_path("/home/user/AppImages/CoolApp-1.0.0.AppImage")
        .with_desktop_file(PathBuf::from("/home/user/.local/share/applications/coolapp.desktop"));
        from_desktop.add_source(SourceKind::DesktopOnly);

        // AppImageProvider discovers the same canonical file.
        let from_dir = InstalledApp::new(
            SourceKind::AppImage,
            "CoolApp-1.0.0.AppImage",
            "CoolApp",
        )
        .with_app_type(AppType::Gui)
        .with_version("1.0.0")
        .with_size("48.2 MiB")
        .with_exec_path("/home/user/AppImages/CoolApp-1.0.0.AppImage");

        let out = deduplicate(vec![from_desktop, from_dir], &[], &runner);
        assert_eq!(out.len(), 1);
        let app = &out[0];
        assert_eq!(app.primary_source(), SourceKind::AppImage);
        assert_eq!(app.name, "Cool App");
        assert_eq!(app.description.as_deref(), Some("Friendly portable app"));
        assert_eq!(app.icon_name.as_deref(), Some("coolapp"));
        assert_eq!(app.size.as_deref(), Some("48.2 MiB"));
        assert!(app.has_source(SourceKind::DesktopOnly));
    }
}
