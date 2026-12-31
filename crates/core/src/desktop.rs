//! Freedesktop.org `.desktop` entry parser, XDG scanner and icon resolver.

use crate::exec::{find_in_path, is_executable_file};
use crate::paths::{desktop_application_dirs, icon_search_dirs};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// A parsed `[Desktop Entry]` application entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub path: PathBuf,
    /// Desktop file ID (file name without `.desktop`).
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub exec: Option<String>,
    pub exec_argv: Vec<String>,
    pub try_exec: Option<String>,
    pub icon: Option<String>,
    pub terminal: bool,
    pub categories: Vec<String>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
}

impl DesktopEntry {
    /// Canonical executable path for this entry, if resolvable to a real file.
    pub fn resolved_exec_path(&self) -> Option<String> {
        if let Some(try_exec) = &self.try_exec {
            if let Some(resolved) = resolve_command_path(try_exec) {
                return Some(resolved);
            }
        }
        self.exec.as_deref().and_then(resolve_exec_path)
    }

    /// True if this desktop file launches a Distrobox container/export.
    pub fn is_distrobox_launcher(&self) -> bool {
        self.exec
            .as_deref()
            .map(|exec| exec_launches_distrobox(&parse_exec_argv(exec)))
            .unwrap_or(false)
    }
}

/// Parse a `.desktop` file's content. Returns `None` when the entry is not a
/// visible application (`Type != Application`, `NoDisplay=true`,
/// `Hidden=true`, or excluded by `OnlyShowIn`/`NotShowIn` for the current
/// `XDG_CURRENT_DESKTOP`).
pub fn parse_desktop_file(path: &Path, content: &str) -> Option<DesktopEntry> {
    let raw = parse_desktop_raw(path, content)?;
    let current = env::var("XDG_CURRENT_DESKTOP").ok();
    visible_entry(raw, current.as_deref())
}

fn visible_entry(raw: RawDesktopEntry, current_desktop: Option<&str>) -> Option<DesktopEntry> {
    if raw.entry_type != "Application" || raw.no_display || raw.hidden {
        return None;
    }
    if !shown_in_desktop(&raw.only_show_in, &raw.not_show_in, current_desktop) {
        return None;
    }
    Some(raw.into_entry())
}

/// Evaluate the `OnlyShowIn` / `NotShowIn` keys against an
/// `XDG_CURRENT_DESKTOP` value (a colon-separated list such as
/// `ubuntu:GNOME`). Matching is case-insensitive.
///
/// When `current_desktop` is unset or empty the session type is unknown and
/// the entry is treated as shown, so CLI/headless inventories stay complete.
pub fn shown_in_desktop(
    only_show_in: &[String],
    not_show_in: &[String],
    current_desktop: Option<&str>,
) -> bool {
    let Some(current) = current_desktop.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let current: Vec<String> = current
        .split(':')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    let matches = |names: &[String]| {
        names.iter().any(|name| {
            let name = name.trim().to_ascii_lowercase();
            !name.is_empty() && current.iter().any(|active| *active == name)
        })
    };
    if !only_show_in.is_empty() && !matches(only_show_in) {
        return false;
    }
    if !not_show_in.is_empty() && matches(not_show_in) {
        return false;
    }
    true
}

/// Parse the raw fields of a `.desktop` file, including hidden entries.
pub fn parse_desktop_raw(path: &Path, content: &str) -> Option<RawDesktopEntry> {
    let mut in_desktop_entry = false;
    let mut saw_group = false;
    let mut fields: HashMap<String, String> = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if saw_group && in_desktop_entry {
                // We reached the next group (e.g. [Desktop Action ...]);
                // only the [Desktop Entry] group is relevant.
                break;
            }
            saw_group = true;
            in_desktop_entry = trimmed == "[Desktop Entry]";
            if in_desktop_entry {
                continue;
            }
            continue;
        }
        if !in_desktop_entry {
            // Some malformed files omit groups; be forgiving only if the key
            // is a known desktop entry key and we have not seen a group yet.
            if saw_group {
                continue;
            }
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        fields
            .entry(key.to_string())
            .or_insert_with(|| unescape_value(value.trim()));
    }

    if fields.is_empty() {
        return None;
    }

    let id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string());

    let name = pick_localized(&fields, "Name")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| id.clone());
    let generic_name = pick_localized(&fields, "GenericName").filter(|v| !v.trim().is_empty());
    let comment = pick_localized(&fields, "Comment").filter(|v| !v.trim().is_empty());
    let exec = fields
        .get("Exec")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let try_exec = fields
        .get("TryExec")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let icon = fields
        .get("Icon")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    Some(RawDesktopEntry {
        path: path.to_path_buf(),
        id,
        name,
        generic_name,
        comment,
        exec,
        try_exec,
        icon,
        terminal: parse_bool(fields.get("Terminal")),
        no_display: parse_bool(fields.get("NoDisplay")),
        hidden: parse_bool(fields.get("Hidden")),
        entry_type: fields.get("Type").cloned().unwrap_or_default(),
        categories: split_list(fields.get("Categories")),
        only_show_in: split_list(fields.get("OnlyShowIn")),
        not_show_in: split_list(fields.get("NotShowIn")),
    })
}

/// Intermediate representation before visibility filtering.
#[derive(Debug, Clone)]
pub struct RawDesktopEntry {
    pub path: PathBuf,
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    pub icon: Option<String>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub entry_type: String,
    pub categories: Vec<String>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
}

impl RawDesktopEntry {
    pub fn into_entry(self) -> DesktopEntry {
        let exec_argv = self
            .exec
            .as_deref()
            .map(parse_exec_argv)
            .unwrap_or_default();
        DesktopEntry {
            path: self.path,
            id: self.id,
            name: self.name,
            generic_name: self.generic_name,
            comment: self.comment,
            exec: self.exec,
            exec_argv,
            try_exec: self.try_exec,
            icon: self.icon,
            terminal: self.terminal,
            categories: self.categories,
            only_show_in: self.only_show_in,
            not_show_in: self.not_show_in,
        }
    }
}

fn parse_bool(value: Option<&String>) -> bool {
    value
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn split_list(value: Option<&String>) -> Vec<String> {
    value
        .map(|v| {
            v.split(';')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Read a key like `Name`, preferring a localization matching the user's
/// locale, and always falling back to the unlocalized value.
fn pick_localized(fields: &HashMap<String, String>, base: &str) -> Option<String> {
    pick_localized_with_candidates(fields, base, &locale_candidates())
}

fn pick_localized_with_candidates(
    fields: &HashMap<String, String>,
    base: &str,
    candidates: &[String],
) -> Option<String> {
    for locale in candidates {
        let key = format!("{base}[{locale}]");
        if let Some(value) = fields.get(&key) {
            return Some(value.clone());
        }
    }
    fields.get(base).cloned()
}

fn locale_candidates() -> Vec<String> {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = env::var(var) else {
            continue;
        };
        if value.is_empty() || value == "C" || value == "POSIX" {
            continue;
        }
        return locale_candidates_for(&value);
    }
    Vec::new()
}

fn locale_candidates_for(value: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let without_encoding = value.split('.').next().unwrap_or(value);
    let without_modifier = without_encoding
        .split('@')
        .next()
        .unwrap_or(without_encoding);
    for candidate in [value, without_encoding, without_modifier] {
        if !candidate.is_empty() && !candidates.iter().any(|c| c == candidate) {
            candidates.push(candidate.to_string());
        }
    }
    if let Some((lang, _)) = without_modifier.split_once('_') {
        if !candidates.iter().any(|c| c == lang) {
            candidates.push(lang.to_string());
        }
    }
    candidates
}

/// Unescape desktop entry string values per the Desktop Entry specification.
pub fn unescape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(';') => out.push(';'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Split an `Exec=` value into argv, honoring single/double quotes and
/// backslash escapes. This mirrors the quoting rules used by GLib's
/// `g_shell_parse_argv`, which desktop environments use to launch entries.
pub fn parse_exec_argv(exec: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = exec.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        in_token = true;
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                c => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token || !current.is_empty() {
        tokens.push(current);
    }

    let mut argv = Vec::with_capacity(tokens.len());
    for token in tokens {
        let expanded = expand_field_codes(&token);
        if !expanded.is_empty() {
            argv.push(expanded);
        }
    }
    argv
}

/// Remove desktop entry field codes (`%f`, `%U`, ...). `%%` becomes `%`.
fn expand_field_codes(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some(code) if "fFuUdDnNickvm".contains(code) => {}
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// True if an Exec argv launches something through Distrobox.
pub fn exec_launches_distrobox(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let base = Path::new(first)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if base.starts_with("distrobox") {
        return true;
    }
    // Desktops sometimes wrap commands in `sh -c "distrobox-enter ..."`.
    argv.iter().any(|arg| {
        arg.contains("distrobox-enter")
            || arg.contains("distrobox enter")
            || arg.contains("distrobox-export")
    })
}

/// Extract the container name from a Distrobox command line.
///
/// Recognizes `distrobox-enter -n box -- cmd`, `distrobox enter --name box --`,
/// `distrobox-enter box -- cmd`, and the container launcher form
/// `distrobox enter box`.
pub fn distrobox_container_from_argv(argv: &[String]) -> Option<String> {
    let mut args: Vec<&str> = argv.iter().map(String::as_str).collect();
    // Unwrap simple `sh -c "..."` wrappers.
    if args.len() >= 3 && matches!(Path::new(args[0]).file_name().and_then(|s| s.to_str()), Some("sh" | "bash" | "dash")) && args[1] == "-c" {
        let inner = parse_exec_argv(args[2].trim_matches('"'));
        return distrobox_container_from_argv(&inner);
    }
    if args.is_empty() {
        return None;
    }
    let first_base = Path::new(args[0])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(args[0]);
    let is_distrobox = first_base.starts_with("distrobox");
    if !is_distrobox {
        return None;
    }
    // Drop program and subcommand tokens (`enter`, `run`, `export`).
    let mut i = 1;
    while i < args.len() {
        let a = args[i];
        if a == "--" {
            break;
        }
        if matches!(a, "enter" | "run" | "export" | "distrobox-enter" | "distrobox-export") {
            i += 1;
            continue;
        }
        if a == "-n" || a == "--name" {
            return args.get(i + 1).map(|s| (*s).to_string());
        }
        if let Some(value) = a.strip_prefix("--name=") {
            return Some(value.to_string());
        }
        if let Some(value) = a.strip_prefix("-n=") {
            return Some(value.to_string());
        }
        if a.starts_with('-') {
            // Skip option and possibly its value for common flags.
            i += 1;
            continue;
        }
        if first_base == "distrobox" && a == "enter" {
            continue;
        }
        // First positional argument is the container name (for `enter <box>`
        // or `-n` omitted). For `distrobox-enter box -- cmd` this is the box.
        return Some(a.to_string());
    }
    // Compactly attached `-nbox` is not standard; nothing else to try.
    args.clear();
    None
}

/// True if an `Exec=` argv runs a command *inside* Distrobox (an exported
/// application), as opposed to the container's own launcher entry
/// (`distrobox enter <box>` with no command). Exported GUI apps look like
/// `distrobox-enter -n <box> -- bash -ic "app"`.
pub fn distrobox_argv_has_command(argv: &[String]) -> bool {
    let unwrapped = if argv.len() >= 3 {
        let first = Path::new(&argv[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if matches!(first, "sh" | "bash" | "dash" | "zsh") && argv[1] == "-c" {
            parse_exec_argv(argv[2].trim_matches('"'))
        } else {
            argv.to_vec()
        }
    } else {
        argv.to_vec()
    };
    match unwrapped.iter().position(|arg| arg == "--") {
        Some(pos) => pos + 1 < unwrapped.len(),
        None => false,
    }
}

/// Resolve the first real executable in an `Exec=` string. Returns `None` for
/// wrappers such as Flatpak, Distrobox or `sh -c`.
pub fn resolve_exec_path(exec: &str) -> Option<String> {
    resolve_argv_exec_path(&parse_exec_argv(exec))
}

fn resolve_argv_exec_path(argv: &[String]) -> Option<String> {
    let mut index = 0;
    // Strip `env [flags] VAR=value ...`.
    if argv
        .first()
        .map(|p| Path::new(p).file_name().and_then(|s| s.to_str()) == Some("env"))
        .unwrap_or(false)
    {
        index += 1;
        while index < argv.len() {
            let token = &argv[index];
            if token == "-u" || token == "-C" || token == "-S" {
                index += 2;
            } else if token.starts_with('-') || token.contains('=') {
                index += 1;
            } else {
                break;
            }
        }
    }
    let command = argv.get(index)?;
    let base = Path::new(command)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if base == "flatpak" || base == "snap" || base.starts_with("distrobox") {
        return None;
    }
    if matches!(base.as_str(), "sh" | "bash" | "dash" | "zsh" | "fish") {
        return None;
    }
    resolve_command_path(command)
}

fn resolve_command_path(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let raw = if command.contains('/') {
        let path = PathBuf::from(command);
        is_executable_file(&path).then_some(path)?
    } else {
        find_in_path(command)?
    };
    let canonical = fs::canonicalize(&raw).unwrap_or(raw);
    Some(canonical.to_string_lossy().into_owned())
}

/// Extract the primary executable token from an `Exec=` argv, stripping a
/// leading `env [flags] VAR=value ...` wrapper when present.
pub(crate) fn primary_exec_command(argv: &[String]) -> Option<String> {
    let mut index = 0;
    if argv
        .first()
        .map(|p| Path::new(p).file_name().and_then(|s| s.to_str()) == Some("env"))
        .unwrap_or(false)
    {
        index += 1;
        while index < argv.len() {
            let token = &argv[index];
            if token == "-u" || token == "-C" || token == "-S" {
                index += 2;
            } else if token.starts_with('-') || token.contains('=') {
                index += 1;
            } else {
                break;
            }
        }
    }
    argv.get(index).cloned()
}

/// Check whether a desktop entry is orphaned: its `Exec=` target is an
/// absolute path that no longer exists, or a command not found in `$PATH`
/// (or its `TryExec=` program is missing).
///
/// Wrapper commands (`flatpak`, `snap`, `distrobox*`, shells) are never
/// flagged because the launched application lives in another provider.
pub fn orphaned_desktop_reason(entry: &DesktopEntry) -> Option<String> {
    if let Some(try_exec) = entry
        .try_exec
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if resolve_command_path(try_exec).is_none() {
            return Some(format!("Target executable not found: {try_exec}"));
        }
    }
    let argv: Vec<String> = if !entry.exec_argv.is_empty() {
        entry.exec_argv.clone()
    } else {
        entry
            .exec
            .as_deref()
            .map(parse_exec_argv)
            .unwrap_or_default()
    };
    let command = primary_exec_command(&argv)?;
    let base = Path::new(&command)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if base == "flatpak"
        || base == "snap"
        || base.starts_with("distrobox")
        || matches!(base.as_str(), "sh" | "bash" | "dash" | "zsh" | "fish" | "env")
    {
        return None;
    }
    if command.contains('/') {
        if !is_executable_file(Path::new(&command)) {
            return Some(format!("Target executable not found: {command}"));
        }
    } else if find_in_path(&command).is_none() {
        return Some(format!("Target executable not found: {command}"));
    }
    None
}

/// True when the entry is a broken/orphaned launcher.
pub fn is_orphaned_desktop_entry(entry: &DesktopEntry) -> bool {
    orphaned_desktop_reason(entry).is_some()
}

/// Scan XDG application directories for visible desktop entries.
///
/// Entries are deduplicated by desktop file ID (basename), with earlier
/// directories taking priority. A higher-priority `Hidden=true` entry hides
/// the lower-priority entry of the same name, as required by the XDG spec.
pub fn scan_desktop_entries() -> Vec<DesktopEntry> {
    scan_desktop_entries_in(&desktop_application_dirs())
}

/// Testable variant of [`scan_desktop_entries`] with explicit directories.
///
/// A higher-priority file only masks lower-priority files with the same ID
/// once it is readable and parses as a desktop entry. Unreadable or malformed
/// files are ignored without shadowing a valid lower-priority entry, while a
/// valid `Hidden=true` file still suppresses the lower-priority entry as
/// required by the XDG spec.
pub fn scan_desktop_entries_in(dirs: &[PathBuf]) -> Vec<DesktopEntry> {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut entries = Vec::new();
    let current_desktop = env::var("XDG_CURRENT_DESKTOP").ok();

    for dir in dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("desktop"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        for path in files {
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let id = file_name
                .strip_suffix(".desktop")
                .unwrap_or(file_name)
                .to_string();
            if seen_ids.contains(&id) {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                // Unreadable file: leave the ID unseen so a lower-priority
                // readable entry can still be used.
                continue;
            };
            let Some(raw) = parse_desktop_raw(&path, &content) else {
                // Malformed / empty file: same as unreadable.
                continue;
            };
            // Valid desktop file: it now owns the ID and masks lower-priority
            // entries (including NoDisplay / Hidden overrides / other desktops).
            seen_ids.insert(id);
            if let Some(entry) = visible_entry(raw, current_desktop.as_deref()) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries
}

/// Resolve an icon name or absolute icon path to an actual image file.
pub fn resolve_icon(icon: &str) -> Option<PathBuf> {
    let icon = icon.trim();
    if icon.is_empty() {
        return None;
    }
    let direct = Path::new(icon);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }

    let themes = preferred_themes();
    let sizes = [
        "512x512", "256x256", "128x128", "96x96", "64x64", "48x48", "40x40", "32x32", "24x24",
        "22x22", "16x16", "scalable",
    ];
    let categories = ["apps", "devices", "places", "mimetypes", "actions", "status"];
    let (stem, explicit_ext) = match icon.rsplit_once('.') {
        Some((stem, ext)) if matches!(ext, "svg" | "png" | "xpm") => (stem, Some(ext)),
        _ => (icon, None),
    };
    let extensions: &[&str] = match explicit_ext {
        Some("svg") => &["svg"],
        Some("png") => &["png"],
        Some("xpm") => &["xpm"],
        _ => &["svg", "png", "xpm"],
    };

    for dir in icon_search_dirs() {
        if !dir.is_dir() {
            continue;
        }
        // Some icon dirs are hicolor roots without a theme (e.g. pixmaps).
        if dir.ends_with("pixmaps") {
            for ext in extensions {
                let candidate = dir.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            continue;
        }
        for theme in &themes {
            let theme_dir = dir.join(theme);
            if !theme_dir.is_dir() {
                continue;
            }
            for size in sizes {
                for category in categories {
                    for ext in extensions {
                        let candidate = theme_dir
                            .join(size)
                            .join(category)
                            .join(format!("{stem}.{ext}"));
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                }
            }
            for ext in extensions {
                let candidate = theme_dir.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn preferred_themes() -> Vec<String> {
    let mut themes = Vec::new();
    if let Ok(desktop) = env::var("XDG_CURRENT_DESKTOP") {
        for token in desktop.split(':') {
            let theme = match token.to_ascii_lowercase().as_str() {
                "gnome" | "ubuntu" | "unity" | "pantheon" => Some("Adwaita"),
                "kde" => Some("breeze"),
                _ => None,
            };
            if let Some(theme) = theme {
                if !themes.iter().any(|t| t == theme) {
                    themes.push(theme.to_string());
                }
            }
        }
    }
    for fallback in ["Adwaita", "hicolor"] {
        if !themes.iter().any(|t| t == fallback) {
            themes.push(fallback.to_string());
        }
    }
    // Any remaining themes on disk, for non-GNOME icon packs.
    for dir in icon_search_dirs() {
        if let Ok(read_dir) = fs::read_dir(&dir) {
            let mut names: Vec<String> = read_dir
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            for name in names {
                if !themes.contains(&name) {
                    themes.push(name);
                }
            }
        }
    }
    themes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphaned_desktop_detection_flags_missing_absolute_and_path_commands() {
        let missing_abs = parse_desktop_file(
            Path::new("/tmp/gone.desktop"),
            "[Desktop Entry]\nType=Application\nName=Gone\nExec=/nonexistent/path/Gone.AppImage %U\n",
        )
        .unwrap();
        assert_eq!(
            orphaned_desktop_reason(&missing_abs).as_deref(),
            Some("Target executable not found: /nonexistent/path/Gone.AppImage")
        );
        let missing_cmd = parse_desktop_file(
            Path::new("/tmp/missing-cmd.desktop"),
            "[Desktop Entry]\nType=Application\nName=Missing\nExec=almari-definitely-missing-cmd --flag\n",
        )
        .unwrap();
        assert!(orphaned_desktop_reason(&missing_cmd)
            .as_deref()
            .unwrap()
            .starts_with("Target executable not found:"));

        // Existing executable resolves and is not broken.
        let real = std::env::temp_dir().join(format!("almari-desktop-real-{}", std::process::id()));
        std::fs::write(&real, b"#!/bin/sh\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let healthy = parse_desktop_file(
            Path::new("/tmp/healthy.desktop"),
            &format!(
                "[Desktop Entry]\nType=Application\nName=Healthy\nExec={} %u\n",
                real.display()
            ),
        )
        .unwrap();
        assert_eq!(orphaned_desktop_reason(&healthy), None);
        // Wrappers owned by other providers are never flagged.
        let flatpak = parse_desktop_file(
            Path::new("/tmp/flatpak.desktop"),
            "[Desktop Entry]\nType=Application\nName=Foo\nExec=/usr/bin/flatpak run org.example.Foo\n",
        )
        .unwrap();
        assert_eq!(orphaned_desktop_reason(&flatpak), None);
        let shell = parse_desktop_file(
            Path::new("/tmp/shell.desktop"),
            "[Desktop Entry]\nType=Application\nName=Shell\nExec=sh -c 'echo hi'\n",
        )
        .unwrap();
        assert_eq!(orphaned_desktop_reason(&shell), None);
        // Missing TryExec is also flagged even if Exec resolves.
        let bad_try = parse_desktop_file(
            Path::new("/tmp/try.desktop"),
            "[Desktop Entry]\nType=Application\nName=Try\nExec=/bin/true\nTryExec=/nonexistent/tryexec\n",
        )
        .unwrap();
        assert_eq!(
            orphaned_desktop_reason(&bad_try).as_deref(),
            Some("Target executable not found: /nonexistent/tryexec")
        );
        let env_wrapped = parse_desktop_file(
            Path::new("/tmp/env.desktop"),
            "[Desktop Entry]\nType=Application\nName=Env\nExec=env FOO=bar /nonexistent/app\n",
        )
        .unwrap();
        assert_eq!(
            orphaned_desktop_reason(&env_wrapped).as_deref(),
            Some("Target executable not found: /nonexistent/app")
        );
        let _ = std::fs::remove_file(&real);
    }

    #[test]
    fn parses_basic_entry_and_unescapes() {
        let content = r#"
[Desktop Entry]
Type=Application
Name=Sample Browser
Name[de]=Beispiel-Browser
Comment=Browse the example web\nwithout tracking
Exec=/usr/bin/sample-browser %u
Icon=sample-browser
Terminal=false
Categories=Network;WebBrowser;
"#;
        let entry =
            parse_desktop_file(Path::new("/usr/share/applications/sample.desktop"), content)
                .expect("visible entry");
        assert_eq!(entry.name, "Sample Browser");
        assert_eq!(entry.id, "sample");
        assert_eq!(entry.comment.as_deref(), Some("Browse the example web\nwithout tracking"));
        assert_eq!(entry.exec.as_deref(), Some("/usr/bin/sample-browser %u"));
        assert_eq!(entry.categories, vec!["Network", "WebBrowser"]);
    }

    #[test]
    fn skips_nodisplay_hidden_and_non_application() {
        let base = "[Desktop Entry]\nName=App\nExec=app\n";
        assert!(parse_desktop_file(Path::new("a.desktop"), &format!("{base}Type=Application\nNoDisplay=true\n")).is_none());
        assert!(parse_desktop_file(Path::new("a.desktop"), &format!("{base}Type=Application\nHidden=true\n")).is_none());
        assert!(parse_desktop_file(Path::new("a.desktop"), &format!("{base}Type=Link\n")).is_none());
        assert!(parse_desktop_file(Path::new("a.desktop"), &format!("{base}Type=Application\n")).is_some());
    }

    #[test]
    fn parses_quoted_exec_with_field_codes() {
        let argv = parse_exec_argv(r#"/usr/bin/my app --title "Hello World" --file %f --literal 100%%"#);
        assert_eq!(
            argv,
            vec!["/usr/bin/my", "app", "--title", "Hello World", "--file", "--literal", "100%"]
        );
    }

    #[test]
    fn ignores_desktop_action_groups() {
        let content = "[Desktop Entry]\nType=Application\nName=Browser\nExec=sample-browser %u\n\n[Desktop Action new]\nName=New Window\nExec=sample-browser --new-window\n";
        let entry = parse_desktop_file(Path::new("sample.desktop"), content).unwrap();
        assert_eq!(entry.exec.as_deref(), Some("sample-browser %u"));
    }

    #[test]
    fn locale_selection_prefers_matching_key() {
        let mut fields = HashMap::new();
        fields.insert("Name".to_string(), "Files".to_string());
        fields.insert("Name[de]".to_string(), "Dateien".to_string());
        fields.insert("Name[de_DE]".to_string(), "Dateien (DE)".to_string());

        // Feed the locale candidates directly instead of mutating process-wide
        // environment variables, which would race with parallel tests.
        let candidates = locale_candidates_for("de_DE.UTF-8");
        assert_eq!(candidates, ["de_DE.UTF-8", "de_DE", "de"]);
        assert_eq!(
            pick_localized_with_candidates(&fields, "Name", &candidates).as_deref(),
            Some("Dateien (DE)")
        );

        let short = locale_candidates_for("de_DE@euro");
        assert_eq!(short, ["de_DE@euro", "de_DE", "de"]);
        let fallback = vec!["fr_FR".to_string(), "fr".to_string()];
        assert_eq!(
            pick_localized_with_candidates(&fields, "Name", &fallback).as_deref(),
            Some("Files")
        );
        assert_eq!(
            pick_localized_with_candidates(&fields, "Comment", &candidates),
            None
        );
    }

    #[test]
    fn show_in_rules_follow_xdg_current_desktop() {
        let only = vec!["KDE".to_string(), "LXQt".to_string()];
        let not = vec!["GNOME".to_string()];
        assert!(shown_in_desktop(&only, &[], Some("KDE")));
        assert!(shown_in_desktop(&only, &[], Some("ubuntu:KDE")));
        assert!(!shown_in_desktop(&only, &[], Some("GNOME")));
        assert!(!shown_in_desktop(&[], &not, Some("ubuntu:GNOME")));
        assert!(shown_in_desktop(&[], &not, Some("kde")));
        assert!(!shown_in_desktop(&only, &not, Some("GNOME")));
        // Unknown session: do not hide anything.
        assert!(shown_in_desktop(&only, &not, None));
        assert!(shown_in_desktop(&only, &not, Some("")));
    }

    #[test]
    fn scan_priority_ignores_malformed_high_priority_but_honors_hidden_override() {
        let root = std::env::temp_dir().join(format!(
            "almari-desktop-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let high = root.join("high");
        let low = root.join("low");
        fs::create_dir_all(&high).unwrap();
        fs::create_dir_all(&low).unwrap();

        // Malformed higher-priority file must not shadow the valid lower one.
        fs::write(high.join("shadowed.desktop"), "this is not a desktop entry\n").unwrap();
        fs::write(
            low.join("shadowed.desktop"),
            "[Desktop Entry]\nType=Application\nName=Lower Valid\nExec=lower-valid\n",
        )
        .unwrap();

        // Valid Hidden=true override in the higher-priority directory wins.
        fs::write(
            high.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden Override\nHidden=true\nExec=hidden\n",
        )
        .unwrap();
        fs::write(
            low.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Lower Hidden\nExec=lower-hidden\n",
        )
        .unwrap();

        // Valid NoDisplay=true override also masks the lower-priority entry.
        fs::write(
            high.join("nodisplay.desktop"),
            "[Desktop Entry]\nType=Application\nName=No Display\nNoDisplay=true\nExec=nodisplay\n",
        )
        .unwrap();
        fs::write(
            low.join("nodisplay.desktop"),
            "[Desktop Entry]\nType=Application\nName=Lower NoDisplay\nExec=lower-nodisplay\n",
        )
        .unwrap();

        let entries = scan_desktop_entries_in(&[high, low]);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Lower Valid"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_distrobox_container() {
        let argv = parse_exec_argv(
            r#"/usr/bin/distrobox-enter -n demo-box -- bash -ic "demo-app""#,
        );
        assert_eq!(
            distrobox_container_from_argv(&argv).as_deref(),
            Some("demo-box")
        );
        let launcher = parse_exec_argv("/usr/bin/distrobox enter demo-box");
        assert_eq!(
            distrobox_container_from_argv(&launcher).as_deref(),
            Some("demo-box")
        );
        assert!(exec_launches_distrobox(&argv));
    }
}
