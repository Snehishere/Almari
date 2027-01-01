//! `almari-tui` — interactive terminal dashboard for the Almari application
//! inventory.
//!
//! Features:
//! * live fuzzy search (`/`),
//! * filter chips (`Tab` / `←` `→` / `1`–`9`),
//! * a detail inspector for the selected application,
//! * dry-run-first uninstallation (`x`) with a confirmation modal, typed
//!   confirmation for protected system packages and opt-in data cleanup,
//! * update checks, single/grouped updates, pinning, snapshots/diff,
//!   What's New, the Quick Guide overlay and quick actions.
//!
//! When the uninstall command runs (which may invoke `pkexec` and a polkit
//! prompt), the TUI restores the terminal first so authentication happens on
//! a normal screen, then re-enters the dashboard and rescans.

use almari::changelog::{current_version, format_for_version, whats_new_title};
use almari::config::{load_config, save_config};
use almari::data_paths::detect_leftover_paths;
use almari::exec::SystemRunner;
use almari::filter::{
    dev_sources, fuzzy_score_app, matches_type_filter, native_sources, sort_apps, SortKey,
};
use almari::guide::GUIDE_STEPS;
use almari::model::{
    shell_join, AppType, InstalledApp, SourceKind, SourceTone, UninstallPlan, UninstallResult,
};
use almari::self_update::{check_self_update, SelfUpdateStatus};
use almari::snapshot::{
    diff_snapshot_against_current, format_diff, resolve_snapshot, save_snapshot,
    maybe_auto_snapshot,
};
use almari::state::{load_state, now_unix, save_state, AlmariState};
use almari::uninstall::{build_uninstall_plan, execute_uninstall_with_options};
use almari::update::{
    auto_update_plan, build_update_all_plan, build_update_plan, check_all_updates,
    execute_update, execute_update_all, UpdateAllPlan, UpdateCheckReport, UpdatePlan,
};
use almari::{scan_all, AlmariConfig};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::io::{self, Write};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------
//
// The TUI palette mirrors the GNOME GUI's Adwaita dark-theme colors (see
// crates/gui/src/style.rs) so a given source, status or update looks the same
// in both applications. Content uses foreground colors only; backgrounds are
// reserved for the selected row and subtle keycap chips so unselected rows
// never look highlighted. Standard Unicode symbols (● ▸ ↑ ✓ ✕ ─ …) are used
// so nothing renders as a missing glyph on a fresh install.

const ACCENT: Color = Color::Rgb(98, 160, 234); // GUI c-blue dot #62a0ea
const DIM: Color = Color::Rgb(154, 153, 150); // GUI gray #9a9996
const TEXT: Color = Color::Reset;
const YELLOW: Color = Color::Rgb(248, 228, 92); // GUI c-yellow text #f8e45c
const RED: Color = Color::Rgb(255, 143, 135); // GUI c-red text #ff8f87
const GREEN: Color = Color::Rgb(143, 240, 164); // GUI success text #8ff0a4
const ORANGE: Color = Color::Rgb(255, 190, 111); // GUI c-orange text #ffbe6f
const SELECT_BG: Color = Color::Rgb(44, 62, 92); // subtle accent-tinted row
const SELECT_FG: Color = Color::Rgb(255, 255, 255);
const KEY_BG: Color = Color::Rgb(58, 60, 68);
const KEY_FG: Color = Color::Rgb(232, 234, 240);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn spinner(tick: usize) -> &'static str {
    SPINNER[tick % SPINNER.len()]
}

/// GUI dark-theme badge text colors for each shared source tone.
fn tone_color(tone: SourceTone) -> Color {
    match tone {
        SourceTone::Blue => Color::Rgb(153, 193, 241),   // #99c1f1
        SourceTone::Red => Color::Rgb(255, 143, 135),    // #ff8f87
        SourceTone::Orange => Color::Rgb(255, 190, 111), // #ffbe6f
        SourceTone::Green => Color::Rgb(143, 240, 164),  // #8ff0a4
        SourceTone::Teal => Color::Rgb(139, 224, 238),   // #8be0ee
        SourceTone::Purple => Color::Rgb(220, 138, 221), // #dc8add
        SourceTone::Yellow => Color::Rgb(248, 228, 92),  // #f8e45c
        SourceTone::Gray => Color::Rgb(212, 211, 216),   // #d4d3d8
    }
}

/// Foreground accent color for a source (used for colored text, never as a
/// filled row background so unselected rows don't look highlighted).
fn source_color(source: SourceKind) -> Color {
    tone_color(source.tone())
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chip {
    All,
    Gui,
    Cli,
    Hybrid,
    Flatpak,
    Native,
    Dev,
    Distrobox,
    Other,
    Updates,
    Pinned,
    Broken,
}

const CHIPS: [Chip; 12] = [
    Chip::All,
    Chip::Gui,
    Chip::Cli,
    Chip::Hybrid,
    Chip::Flatpak,
    Chip::Native,
    Chip::Dev,
    Chip::Distrobox,
    Chip::Other,
    Chip::Updates,
    Chip::Pinned,
    Chip::Broken,
];

impl Chip {
    fn label(self) -> &'static str {
        match self {
            Chip::All => "All",
            Chip::Gui => "GUI",
            Chip::Cli => "CLI",
            Chip::Hybrid => "Hybrid",
            Chip::Flatpak => "Flatpak",
            Chip::Native => "Native",
            Chip::Dev => "Dev tools",
            Chip::Distrobox => "Distrobox",
            Chip::Other => "Other / System",
            Chip::Updates => "Updates",
            Chip::Pinned => "Pinned",
            Chip::Broken => "Broken",
        }
    }

    fn matches(self, app: &InstalledApp, pinned_uids: &[String]) -> bool {
        match self {
            Chip::All => !app.is_other,
            Chip::Gui => !app.is_other && matches_type_filter(app.app_type, AppType::Gui),
            Chip::Cli => {
                !app.is_other
                    && app.app_type != AppType::Container
                    && matches_type_filter(app.app_type, AppType::Cli)
            }
            Chip::Hybrid => !app.is_other && app.app_type == AppType::Hybrid,
            Chip::Flatpak => !app.is_other && app.has_source(SourceKind::Flatpak),
            Chip::Native => {
                !app.is_other
                    && native_sources()
                        .iter()
                        .any(|source| app.has_source(*source))
            }
            Chip::Dev => {
                !app.is_other
                    && dev_sources()
                        .iter()
                        .any(|source| app.has_source(*source))
            }
            Chip::Distrobox => !app.is_other && app.has_source(SourceKind::Distrobox),
            Chip::Other => app.is_other,
            Chip::Updates => !app.is_other && app.has_update(),
            Chip::Pinned => !app.is_other && pinned_uids.iter().any(|uid| uid == &app.uid),
            Chip::Broken => app.is_broken,
        }
    }
}

/// One entry in the left sidebar: a category chip or a source filter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SidebarItem {
    Category(Chip),
    Source(SourceKind),
}

/// A rendered row of the sidebar (section header or selectable item).
enum SidebarRow {
    Header(&'static str),
    Item(usize, SidebarItem),
}

/// Inner rectangles of the interactive panes, recorded on every draw so mouse
/// clicks can be mapped to the pane (and row) under the pointer.
#[derive(Clone, Copy, Default)]
struct PaneAreas {
    sidebar: Rect,
    list: Rect,
    inspector: Rect,
    search: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Clone)]
struct Status {
    kind: StatusKind,
    text: String,
}

impl Status {
    fn info(text: impl Into<String>) -> Self {
        Self {
            kind: StatusKind::Info,
            text: text.into(),
        }
    }
    fn success(text: impl Into<String>) -> Self {
        Self {
            kind: StatusKind::Success,
            text: text.into(),
        }
    }
    fn warn(text: impl Into<String>) -> Self {
        Self {
            kind: StatusKind::Warn,
            text: text.into(),
        }
    }
    fn error(text: impl Into<String>) -> Self {
        Self {
            kind: StatusKind::Error,
            text: text.into(),
        }
    }

    fn style(&self) -> Style {
        let color = match self.kind {
            StatusKind::Info => ACCENT,
            StatusKind::Success => GREEN,
            StatusKind::Warn => YELLOW,
            StatusKind::Error => RED,
        };
        Style::default().fg(color)
    }
}

enum Modal {
    None,
    Planning {
        app: InstalledApp,
    },
    Preview {
        app: InstalledApp,
        plan: UninstallPlan,
        typed: String,
        error: Option<String>,
        purge_data: bool,
    },
    UpdateConfirm {
        plan: UpdatePlan,
    },
    UpdateAll {
        plan: UpdateAllPlan,
    },
    Guide {
        index: usize,
    },
    Message {
        title: String,
        body: String,
    },
}

struct InventoryMeta {
    total: usize,
    duration_ms: u64,
    providers_available: usize,
}

struct BannerState {
    whats_new: bool,
    self_update: Option<SelfUpdateStatus>,
}

enum BgMsg {
    Scanned {
        scan_id: u64,
        result: Result<almari::ScanReport, String>,
    },
    Planned {
        uid: String,
        result: Result<UninstallPlan, String>,
    },
    UpdatesChecked {
        scan_id: u64,
        apps: Vec<InstalledApp>,
        report: UpdateCheckReport,
    },
    SelfUpdateChecked {
        result: Result<SelfUpdateStatus, String>,
    },
}

struct AppState {
    apps: Vec<InstalledApp>,
    meta: Option<InventoryMeta>,
    loading: bool,
    scan_id: u64,
    chip: Chip,
    search: String,
    editing_search: bool,
    selected: usize,
    selected_uid: Option<String>,
    sidebar_sel: usize,
    source_filter: Option<SourceKind>,
    inspect_open: bool,
    list_offset: usize,
    inspector_scroll: usize,
    inspector_max_scroll: usize,
    terminal_width: u16,
    pane_areas: PaneAreas,
    click_sidebar_rows: Vec<Option<usize>>,
    click_list_rows: Vec<Option<usize>>,
    modal: Modal,
    modal_scroll: usize,
    modal_max_scroll: usize,
    status: Option<Status>,
    tick: usize,
    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
    config: AlmariConfig,
    persisted: AlmariState,
    sort: SortKey,
    banner: BannerState,
    updates_checking: bool,
    update_report: Option<UpdateCheckReport>,
    self_update_checked: bool,
    pending_auto_update: Option<UpdateAllPlan>,
    skip_auto_check_once: bool,
}

impl AppState {
    fn new(
        tx: Sender<BgMsg>,
        rx: Receiver<BgMsg>,
        status: Option<Status>,
        skip_auto_check_once: bool,
    ) -> Self {
        let config = load_config();
        let persisted = load_state();
        let version = current_version();
        let show_guide = persisted.needs_tutorial(version);
        let banner = BannerState {
            whats_new: persisted.needs_whats_new(version),
            self_update: None,
        };
        Self {
            apps: Vec::new(),
            meta: None,
            loading: false,
            scan_id: 0,
            chip: Chip::All,
            search: String::new(),
            editing_search: false,
            selected: 0,
            selected_uid: None,
            sidebar_sel: 0,
            source_filter: None,
            inspect_open: false,
            list_offset: 0,
            inspector_scroll: 0,
            inspector_max_scroll: 0,
            terminal_width: 120,
            pane_areas: PaneAreas::default(),
            click_sidebar_rows: Vec::new(),
            click_list_rows: Vec::new(),
            modal: if show_guide {
                Modal::Guide { index: 0 }
            } else {
                Modal::None
            },
            modal_scroll: 0,
            modal_max_scroll: 0,
            status,
            tick: 0,
            tx,
            rx,
            config,
            persisted,
            sort: SortKey::Name,
            banner,
            updates_checking: false,
            update_report: None,
            self_update_checked: false,
            pending_auto_update: None,
            skip_auto_check_once,
        }
    }

    fn banner_text(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if self.banner.whats_new {
            parts.push(format!(
                "Almari updated to v{} — press W for What's New",
                current_version()
            ));
        }
        if let Some(status) = &self.banner.self_update {
            if status.update_available {
                let action = match status.manual_upgrade_command() {
                    Some(command) => format!("upgrade with `{command}`"),
                    None => "run `almari self-update`".to_string(),
                };
                parts.push(format!(
                    "Almari v{} available — {action} (W for release notes)",
                    status.latest_version
                ));
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("   ·   "))
        }
    }

    fn acknowledge_whats_new(&mut self) {
        if self.banner.whats_new {
            self.persisted.mark_version_seen(current_version());
            let _ = save_state(&self.persisted);
            self.banner.whats_new = false;
        }
    }

    fn complete_tutorial(&mut self) {
        self.persisted.complete_tutorial();
        self.persisted.mark_version_seen(current_version());
        let _ = save_state(&self.persisted);
    }

    /// Indices into `apps` that pass the active chip, source filter and fuzzy
    /// search, ranked.
    fn filtered_indices(&self) -> Vec<usize> {
        let query = self.search.trim();
        let mut matches: Vec<(Option<i32>, usize)> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| self.chip.matches(app, &self.config.pinned_uids))
            .filter(|(_, app)| match self.source_filter {
                Some(source) => app.has_source(source),
                None => true,
            })
            .filter_map(|(index, app)| {
                let score = if query.is_empty() {
                    None
                } else {
                    Some(fuzzy_score_app(app, query)?)
                };
                Some((score, index))
            })
            .collect();
        if !query.is_empty() {
            matches.sort_by(|(score_a, index_a), (score_b, index_b)| {
                score_b.cmp(score_a).then_with(|| {
                    let a = &self.apps[*index_a];
                    let b = &self.apps[*index_b];
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                })
            });
        }
        matches.into_iter().map(|(_, index)| index).collect()
    }

    fn sync_selection(&mut self, filtered: &[usize]) {
        if filtered.is_empty() {
            self.selected = 0;
            return;
        }
        if let Some(uid) = &self.selected_uid {
            if let Some(position) = filtered
                .iter()
                .position(|index| &self.apps[*index].uid == uid)
            {
                self.selected = position;
                return;
            }
        }
        if self.selected >= filtered.len() {
            self.selected = filtered.len() - 1;
        }
        self.selected_uid = filtered
            .get(self.selected)
            .map(|index| self.apps[*index].uid.clone());
    }

    fn reset_selection(&mut self) {
        self.selected = 0;
        self.selected_uid = None;
        self.list_offset = 0;
        self.inspector_scroll = 0;
    }

    fn move_selection(&mut self, delta: isize, filtered: &[usize]) {
        if filtered.is_empty() {
            return;
        }
        let last = filtered.len() as isize - 1;
        let next = (self.selected as isize + delta).clamp(0, last) as usize;
        if next != self.selected {
            self.inspector_scroll = 0;
        }
        self.selected = next;
        self.selected_uid = Some(self.apps[filtered[next]].uid.clone());
    }

    fn set_selection(&mut self, position: usize, filtered: &[usize]) {
        if filtered.is_empty() {
            return;
        }
        let position = position.min(filtered.len() - 1);
        if position != self.selected {
            self.inspector_scroll = 0;
        }
        self.selected = position;
        self.selected_uid = Some(self.apps[filtered[position]].uid.clone());
    }

    fn scroll_inspector(&mut self, delta: isize) {
        let max = self.inspector_max_scroll as isize;
        let next = (self.inspector_scroll as isize + delta).clamp(0, max);
        self.inspector_scroll = next as usize;
    }

    /// Replace the open modal and reset its scroll position to the top.
    fn open_modal(&mut self, modal: Modal) {
        self.modal = modal;
        self.modal_scroll = 0;
        self.modal_max_scroll = 0;
    }

    fn scroll_modal(&mut self, delta: isize) {
        let max = self.modal_max_scroll as isize;
        let next = (self.modal_scroll as isize + delta).clamp(0, max);
        self.modal_scroll = next as usize;
    }

    fn selected_app(&self, filtered: &[usize]) -> Option<&InstalledApp> {
        filtered.get(self.selected).map(|index| &self.apps[*index])
    }

    /// True when the terminal is wide enough for the 3-pane layout (sidebar,
    /// list and inspector side by side). Narrower terminals collapse the
    /// inspector into a toggleable modal.
    fn is_wide(&self) -> bool {
        self.terminal_width >= 100
    }

    /// Sidebar entries: the category chips first, then every source present in
    /// the inventory, sorted by label.
    fn sidebar_items(&self) -> Vec<SidebarItem> {
        let mut items: Vec<SidebarItem> = CHIPS
            .iter()
            .map(|chip| SidebarItem::Category(*chip))
            .collect();
        let mut sources: Vec<SourceKind> = Vec::new();
        for app in &self.apps {
            for source in &app.sources {
                if !sources.contains(source) {
                    sources.push(*source);
                }
            }
        }
        sources.sort_by(|a, b| a.label().cmp(b.label()));
        items.extend(sources.into_iter().map(SidebarItem::Source));
        items
    }

    fn sidebar_item_count(&self, item: SidebarItem) -> usize {
        match item {
            SidebarItem::Category(chip) => self
                .apps
                .iter()
                .filter(|app| chip.matches(app, &self.config.pinned_uids))
                .count(),
            SidebarItem::Source(source) => self
                .apps
                .iter()
                .filter(|app| !app.is_other && app.has_source(source))
                .count(),
        }
    }

    /// Activate a sidebar entry: categories select a chip (clearing any source
    /// filter), sources toggle the source filter.
    fn apply_sidebar_item(&mut self, index: usize) {
        let items = self.sidebar_items();
        let Some(item) = items.get(index).copied() else {
            return;
        };
        match item {
            SidebarItem::Category(chip) => {
                if self.chip != chip || self.source_filter.is_some() {
                    self.chip = chip;
                    self.source_filter = None;
                    self.reset_selection();
                }
            }
            SidebarItem::Source(source) => {
                // A source entry filters the whole inventory on its own (like a
                // category), so picking one resets the category to "All".
                if self.source_filter == Some(source) {
                    self.source_filter = None;
                    self.chip = Chip::All;
                } else {
                    self.chip = Chip::All;
                    self.source_filter = Some(source);
                }
                self.reset_selection();
            }
        }
    }

    /// Move the sidebar highlight through every filter entry — the categories
    /// first, then the sources present in the inventory — wrapping at the ends
    /// and applying the highlighted entry immediately. This keeps the previous
    /// `Tab` / `←→` filter-cycling navigation while making sources reachable
    /// with the same keys.
    fn cycle_sidebar(&mut self, delta: isize) {
        let items = self.sidebar_items();
        if items.is_empty() {
            return;
        }
        let len = items.len() as isize;
        let current = (self.sidebar_sel.min(items.len() - 1)) as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.sidebar_sel = next;
        self.apply_sidebar_item(next);
    }
}

enum Action {
    Quit,
    Uninstall(PendingUninstall),
    Update(UpdatePlan),
    UpdateAll { plan: UpdateAllPlan, auto: bool },
}

struct PendingUninstall {
    app: InstalledApp,
    plan: UninstallPlan,
    typed: Option<String>,
    purge_data: bool,
}

// ---------------------------------------------------------------------------
// Background work
// ---------------------------------------------------------------------------

fn spawn_scan(state: &mut AppState) {
    state.scan_id += 1;
    state.scan_id = state.scan_id.max(1);
    let scan_id = state.scan_id;
    state.loading = true;
    state.updates_checking = false;
    let tx = state.tx.clone();
    let config = state.config.clone();
    thread::spawn(move || {
        let result = std::panic::catch_unwind(scan_all)
            .map_err(|_| "inventory scan thread panicked".to_string());
        if let Ok(report) = &result {
            let _ = maybe_auto_snapshot(&report.apps, &config);
        }
        let _ = tx.send(BgMsg::Scanned { scan_id, result });
    });
}

fn spawn_update_check(state: &mut AppState) {
    if state.loading || state.updates_checking {
        return;
    }
    state.updates_checking = true;
    let scan_id = state.scan_id;
    let mut apps = state.apps.clone();
    let tx = state.tx.clone();
    thread::spawn(move || {
        let report = check_all_updates(&mut apps, Arc::new(SystemRunner));
        let _ = tx.send(BgMsg::UpdatesChecked {
            scan_id,
            apps,
            report,
        });
    });
}

fn spawn_self_update_check(state: &mut AppState) {
    let tx = state.tx.clone();
    thread::spawn(move || {
        let result = check_self_update(false).map_err(|err| err.to_string());
        let _ = tx.send(BgMsg::SelfUpdateChecked { result });
    });
}

fn spawn_plan(state: &mut AppState, app: InstalledApp) {
    let uid = app.uid.clone();
    state.open_modal(Modal::Planning { app: app.clone() });
    let tx = state.tx.clone();
    thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            build_uninstall_plan(&app, &SystemRunner)
        }))
        .map_err(|_| "dry-run preview panicked".to_string());
        let _ = tx.send(BgMsg::Planned { uid, result });
    });
}

fn handle_messages(state: &mut AppState) {
    while let Ok(message) = state.rx.try_recv() {
        match message {
            BgMsg::Scanned { scan_id, result } => {
                if scan_id != state.scan_id {
                    continue;
                }
                state.loading = false;
                match result {
                    Ok(report) => {
                        let providers_available = report
                            .providers
                            .iter()
                            .filter(|provider| provider.available)
                            .count();
                        let mut apps = report.apps;
                        apps.sort_by(|a, b| {
                            a.name
                                .to_lowercase()
                                .cmp(&b.name.to_lowercase())
                                .then_with(|| a.id.cmp(&b.id))
                        });
                        state.meta = Some(InventoryMeta {
                            total: apps.len(),
                            duration_ms: report.duration_ms,
                            providers_available,
                        });
                        sort_apps(&mut apps, state.sort);
                        state.apps = apps;
                        state.selected = state.selected.min(state.apps.len().saturating_sub(1));
                        let due = state.persisted.apps_update_check_due(
                            now_unix(),
                            state.config.auto_check_interval_mins,
                        );
                        if state.skip_auto_check_once {
                            state.skip_auto_check_once = false;
                        } else if state.config.auto_check_updates && due {
                            spawn_update_check(state);
                        }
                    }
                    Err(error) => {
                        state.status = Some(Status::error(format!("Scan failed: {error}")));
                    }
                }
            }
            BgMsg::UpdatesChecked {
                scan_id,
                mut apps,
                report,
            } => {
                if scan_id != state.scan_id {
                    continue;
                }
                state.updates_checking = false;
                sort_apps(&mut apps, state.sort);
                state.apps = apps;
                state.persisted.mark_apps_update_check(almari::state::now_unix());
                let _ = save_state(&state.persisted);
                if state.status.is_none() {
                    state.status = Some(if report.errors.is_empty() {
                        Status::info(format!(
                            "Updates checked: {} available across {} provider(s)",
                            report.updates_found, report.providers_checked
                        ))
                    } else {
                        Status::warn(format!(
                            "Updates: {} available ({} provider warning(s))",
                            report.updates_found,
                            report.errors.len()
                        ))
                    });
                }
                state.update_report = Some(report);
                let auto_plan = auto_update_plan(&state.apps, &state.config);
                if !auto_plan.groups.is_empty() {
                    state.pending_auto_update = Some(auto_plan);
                }
            }
            BgMsg::SelfUpdateChecked { result } => {
                if let Ok(status) = result {
                    if status.update_available {
                        state.banner.self_update = Some(status);
                    }
                }
            }
            BgMsg::Planned { uid, result } => {
                let is_ours = matches!(&state.modal, Modal::Planning { app } if app.uid == uid);
                if !is_ours {
                    continue;
                }
                let Modal::Planning { app } = std::mem::replace(&mut state.modal, Modal::None)
                else {
                    continue;
                };
                match result {
                    Ok(plan) => {
                        state.open_modal(Modal::Preview {
                            app,
                            plan,
                            typed: String::new(),
                            error: None,
                            purge_data: false,
                        });
                    }
                    Err(message) => {
                        state.open_modal(Modal::Message {
                            title: "Dry-run failed".to_string(),
                            body: format!(
                                "Could not build an uninstall preview for {} ({}):\n\n{}",
                                app.name, app.id, message
                            ),
                        });
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() -> io::Result<()> {
    let mut resume_status: Option<Status> = None;
    let mut skip_next_auto_check = false;

    loop {
        let (tx, rx) = mpsc::channel::<BgMsg>();
        let mut state = AppState::new(
            tx,
            rx,
            resume_status.take(),
            skip_next_auto_check,
        );
        skip_next_auto_check = false;

        let exit = {
            let mut terminal = ratatui::init();
            let _ = execute!(io::stdout(), EnableMouseCapture);
            let result = run_ui(&mut terminal, &mut state);
            let _ = execute!(io::stdout(), DisableMouseCapture);
            ratatui::restore();
            result?
        };

        match exit {
            Action::Quit => return Ok(()),
            Action::Uninstall(pending) => {
                resume_status = Some(perform_uninstall(pending));
            }
            Action::Update(plan) => {
                resume_status = Some(perform_update(plan));
            }
            Action::UpdateAll { plan, auto } => {
                if auto {
                    // Prevent an immediate repeat check/auto-update loop when
                    // an automatic update fails or the interval is zero.
                    skip_next_auto_check = true;
                }
                resume_status = Some(perform_update_all(plan, auto));
            }
        }
    }
}

/// Runs with the terminal restored so `pkexec`/polkit can prompt normally.
fn perform_uninstall(pending: PendingUninstall) -> Status {
    let PendingUninstall {
        app,
        plan,
        typed,
        purge_data,
    } = pending;
    let result: UninstallResult = execute_uninstall_with_options(
        &app,
        &plan,
        typed.as_deref(),
        Arc::new(SystemRunner),
        purge_data,
    );

    println!();
    println!("Almari — uninstalling {} ({})", app.name, app.id);
    if !result.stdout.trim().is_empty() {
        println!("{}", result.stdout.trim_end());
    }
    if !result.stderr.trim().is_empty() {
        eprintln!("{}", result.stderr.trim_end());
    }
    println!("{}", result.summary());
    if let Some(note) = &result.verification_note {
        println!("Verification: {note}");
    }
    if let Some(note) = &result.purge_note {
        println!("Data cleanup: {note}");
    }

    let ok = result.success && !result.cancelled && result.verified_removed != Some(false);
    let status = if ok {
        Status::success(format!("{}: {}", app.name, result.summary()))
    } else if result.cancelled {
        Status::warn(format!("{}: uninstall cancelled", app.name))
    } else {
        Status::error(format!("{}: {}", app.name, result.summary()))
    };

    print!("Press Enter to return to Almari… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    status
}

fn pause_before_return() {
    print!("Press Enter to return to Almari… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

fn perform_update(plan: UpdatePlan) -> Status {
    let result = execute_update(&plan, Arc::new(SystemRunner));
    println!();
    println!("Almari — updating {} ({})", plan.name, plan.uid);
    println!("$ {}", plan.shell_command());
    if !result.stdout.trim().is_empty() {
        println!("{}", result.stdout.trim_end());
    }
    if !result.stderr.trim().is_empty() {
        eprintln!("{}", result.stderr.trim_end());
    }
    println!("{}", result.summary());
    if let Some(note) = &result.note {
        println!("{note}");
    }
    let status = if result.success && !result.cancelled {
        Status::success(format!("{}: {}", plan.name, result.summary()))
    } else if result.cancelled {
        Status::warn(format!("{}: update cancelled", plan.name))
    } else {
        Status::error(format!("{}: {}", plan.name, result.summary()))
    };
    pause_before_return();
    status
}

fn perform_update_all(plan: UpdateAllPlan, auto: bool) -> Status {
    let results = execute_update_all(&plan, Arc::new(SystemRunner));
    if !auto {
        println!();
        println!("Almari — Update All ({} update(s))", plan.update_count);
    }
    let mut succeeded = 0usize;
    for (group, result) in plan.groups.iter().zip(results.iter()) {
        if !auto {
            println!();
            println!("$ {}", group.shell_command());
            if !result.stdout.trim().is_empty() {
                println!("{}", result.stdout.trim_end());
            }
            if !result.stderr.trim().is_empty() {
                eprintln!("{}", result.stderr.trim_end());
            }
            println!("{}", result.summary());
            if let Some(note) = &result.note {
                println!("{note}");
            }
        }
        if result.success && !result.cancelled {
            succeeded += 1;
        }
    }
    if !auto && !plan.skipped_pinned.is_empty() {
        println!("Skipped pinned: {}", plan.skipped_pinned.join(", "));
    }
    let status = if succeeded == plan.groups.len() {
        Status::success(if auto {
            format!(
                "Auto-update: {} group(s) finished",
                plan.groups.len()
            )
        } else {
            format!("Update All: {} group(s) finished", plan.groups.len())
        })
    } else {
        Status::error(format!(
            "{}Update All: {succeeded}/{} group(s) succeeded",
            if auto { "Auto-update: " } else { "" },
            plan.groups.len()
        ))
    };
    if !auto {
        pause_before_return();
    }
    status
}

fn run_ui(terminal: &mut DefaultTerminal, state: &mut AppState) -> io::Result<Action> {
    spawn_scan(state);
    if !state.self_update_checked {
        state.self_update_checked = true;
        if state.config.auto_check_self_update {
            spawn_self_update_check(state);
        }
    }

    loop {
        handle_messages(state);
        if matches!(state.modal, Modal::None) {
            if let Some(plan) = state.pending_auto_update.take() {
                if !plan.groups.is_empty() {
                    return Ok(Action::UpdateAll { plan, auto: true });
                }
            }
        }
        terminal.draw(|frame| draw(frame, state))?;

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if let Some(action) = handle_key(state, key) {
                        return Ok(action);
                    }
                }
                Event::Mouse(mouse) => handle_mouse(state, mouse),
                Event::Resize(_, _) => {}
                _ => {}
            }
        } else {
            state.tick = state.tick.wrapping_add(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Input handling
// ---------------------------------------------------------------------------

fn is_ctrl(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Mouse support: click sidebar entries or app rows to select them, click the
/// search bar to filter, and scroll the sidebar / list / Inspector / Details
/// modal with the wheel under the pointer.
fn handle_mouse(state: &mut AppState, mouse: MouseEvent) {
    if !matches!(state.modal, Modal::None) {
        return;
    }
    let position = Position::new(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
            let delta: isize = if matches!(mouse.kind, MouseEventKind::ScrollDown) {
                1
            } else {
                -1
            };
            if state.inspect_open {
                state.scroll_modal(delta * 3);
            } else if state.pane_areas.inspector.contains(position) {
                state.scroll_inspector(delta * 3);
            } else if state.pane_areas.sidebar.contains(position) {
                state.cycle_sidebar(delta);
            } else {
                let filtered = state.filtered_indices();
                state.move_selection(delta, &filtered);
            }
        }
        MouseEventKind::Down(MouseButton::Left) if !state.inspect_open => {
            if state.pane_areas.search.contains(position) {
                state.editing_search = true;
                state.status = None;
            } else if state.pane_areas.sidebar.contains(position) {
                let rel_row = mouse.row.saturating_sub(state.pane_areas.sidebar.y) as usize;
                if let Some(Some(index)) = state.click_sidebar_rows.get(rel_row).copied() {
                    state.sidebar_sel = index;
                    state.apply_sidebar_item(index);
                }
            } else if state.pane_areas.list.contains(position) {
                let rel_row = mouse.row.saturating_sub(state.pane_areas.list.y) as usize;
                if let Some(Some(selected)) = state.click_list_rows.get(rel_row).copied() {
                    let filtered = state.filtered_indices();
                    state.set_selection(selected, &filtered);
                }
            }
        }
        _ => {}
    }
}

/// Handle scroll keys for scrollable modal bodies. Returns `true` when the key
/// was a scroll action. `allow_vi` is disabled for modals that accept typed
/// text (such as the protected uninstall confirmation).
fn modal_scroll_key(state: &mut AppState, key: KeyEvent, allow_vi: bool) -> bool {
    match key.code {
        KeyCode::Up => state.scroll_modal(-1),
        KeyCode::Down => state.scroll_modal(1),
        KeyCode::Char('k') if allow_vi => state.scroll_modal(-1),
        KeyCode::Char('j') if allow_vi => state.scroll_modal(1),
        KeyCode::PageUp => state.scroll_modal(-10),
        KeyCode::PageDown => state.scroll_modal(10),
        KeyCode::Home => state.modal_scroll = 0,
        KeyCode::Char('g') if allow_vi => state.modal_scroll = 0,
        KeyCode::End => state.modal_scroll = state.modal_max_scroll,
        KeyCode::Char('G') if allow_vi => state.modal_scroll = state.modal_max_scroll,
        _ => return false,
    }
    true
}

/// True for keys that only scroll a modal body. Kept separate so the Preview
/// handler can consume scroll keys before it moves its fields out for typing.
fn is_scroll_key(key: KeyEvent) -> bool {
    matches!(
        key.code,
        KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End
    )
}

fn handle_key(state: &mut AppState, key: KeyEvent) -> Option<Action> {
    let is_quit = key.code == KeyCode::Char('c') && is_ctrl(&key);
    let modal = std::mem::replace(&mut state.modal, Modal::None);

    if matches!(&modal, Modal::Preview { .. }) && is_scroll_key(key) {
        // Protected previews accept typed confirmation, so only the dedicated
        // navigation keys scroll here (never j/k/g/G).
        state.modal = modal;
        modal_scroll_key(state, key, false);
        return None;
    }

    match modal {
        Modal::None => {
            if is_quit {
                return Some(Action::Quit);
            }
            handle_main_key(state, key)
        }
        Modal::Message { .. } => {
            if is_quit || matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                // Dismiss the message.
                state.modal_scroll = 0;
                state.modal_max_scroll = 0;
            } else {
                // Keep it open; arrow/Page keys scroll long content (e.g. Help).
                state.modal = modal;
                modal_scroll_key(state, key, true);
            }
            None
        }
        Modal::Guide { index } => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('s') | KeyCode::Char('?') => {
                    state.complete_tutorial();
                    state.status = Some(Status::info("Quick guide closed — reopen anytime with ?"));
                }
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                    if index + 1 >= GUIDE_STEPS.len() {
                        state.complete_tutorial();
                        state.status = Some(Status::info(
                            "Quick guide completed — reopen anytime with ?",
                        ));
                    } else {
                        state.open_modal(Modal::Guide { index: index + 1 });
                    }
                }
                KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                    state.open_modal(Modal::Guide {
                        index: index.saturating_sub(1),
                    });
                }
                _ => {
                    state.modal = modal;
                    modal_scroll_key(state, key, true);
                }
            }
            None
        }
        Modal::Planning { .. } => {
            if matches!(key.code, KeyCode::Esc) || is_quit {
                state.status = Some(Status::info("Dry-run preview cancelled"));
            } else {
                state.modal = modal;
            }
            None
        }
        Modal::Preview {
            app,
            plan,
            mut typed,
            mut error,
            mut purge_data,
        } => {
            if matches!(key.code, KeyCode::Esc) || is_quit {
                state.status = Some(Status::info("Uninstall cancelled — nothing was changed"));
                return None;
            }
            let has_leftover = !plan.impact.leftover_data_paths.is_empty();
            if key.code == KeyCode::Tab
                || (key.code == KeyCode::Char('t') && !plan.protected)
            {
                if has_leftover {
                    purge_data = !purge_data;
                    error = None;
                }
                state.modal = Modal::Preview {
                    app,
                    plan,
                    typed,
                    error,
                    purge_data,
                };
                return None;
            }
            if key.code == KeyCode::Enter {
                if !plan.can_uninstall {
                    error = Some("This application cannot be uninstalled.".to_string());
                    state.modal = Modal::Preview {
                        app,
                        plan,
                        typed,
                        error,
                        purge_data,
                    };
                    return None;
                }
                if plan.protected {
                    let expected = plan
                        .typed_confirmation
                        .clone()
                        .unwrap_or_else(|| app.id.clone());
                    if typed.trim() == expected {
                        return Some(Action::Uninstall(PendingUninstall {
                            app,
                            plan,
                            typed: Some(typed.trim().to_string()),
                            purge_data: purge_data && has_leftover,
                        }));
                    }
                    error = Some(format!(
                        "Confirmation does not match. Type `{expected}` exactly."
                    ));
                } else {
                    return Some(Action::Uninstall(PendingUninstall {
                        app,
                        plan,
                        typed: None,
                        purge_data: purge_data && has_leftover,
                    }));
                }
            } else if plan.protected {
                match key.code {
                    KeyCode::Backspace => {
                        typed.pop();
                        error = None;
                    }
                    KeyCode::Char(c)
                        if !is_ctrl(&key) && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        typed.push(c);
                        error = None;
                    }
                    _ => {}
                }
            }
            state.modal = Modal::Preview {
                app,
                plan,
                typed,
                error,
                purge_data,
            };
            None
        }
        Modal::UpdateConfirm { plan } => {
            if matches!(key.code, KeyCode::Esc) || is_quit {
                state.status = Some(Status::info("Update cancelled — nothing was changed"));
                return None;
            }
            if key.code == KeyCode::Enter && plan.can_update {
                return Some(Action::Update(plan));
            }
            state.modal = Modal::UpdateConfirm { plan };
            modal_scroll_key(state, key, true);
            None
        }
        Modal::UpdateAll { plan } => {
            if matches!(key.code, KeyCode::Esc) || is_quit {
                state.status = Some(Status::info("Update All cancelled — nothing was changed"));
                return None;
            }
            if key.code == KeyCode::Enter {
                if plan.groups.is_empty() {
                    state.status = Some(Status::info("No updates are available to apply"));
                    return None;
                }
                return Some(Action::UpdateAll { plan, auto: false });
            }
            state.modal = Modal::UpdateAll { plan };
            modal_scroll_key(state, key, true);
            None
        }
    }
}

fn jump_to_chip(state: &mut AppState, chip: Chip) {
    state.chip = chip;
    state.source_filter = None;
    state.sidebar_sel = chip_index(chip);
    state.reset_selection();
}

fn toggle_pin(state: &mut AppState, app: &InstalledApp) {
    let was_pinned = state.config.is_pinned(&app.uid);
    let mut next = state.config.clone();
    if was_pinned {
        next.unpin(&app.uid);
    } else {
        next.pin(&app.uid);
    }
    match save_config(&next) {
        Ok(()) => {
            state.config = next;
            state.status = Some(Status::success(if was_pinned {
                format!("Unpinned {}", app.uid)
            } else {
                format!("Pinned {} — Update All will skip it", app.uid)
            }));
        }
        Err(err) => {
            state.status = Some(Status::error(format!("Could not save pin: {err}")));
        }
    }
}

/// Copy text to the desktop clipboard via the first available helper. The
/// helper is invoked directly with argv (never through a shell).
fn copy_to_clipboard(text: &str) -> Result<&'static str, String> {
    let candidates: [(&'static str, &[&str]); 3] = [
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    let mut last_error = String::new();
    for (program, args) in candidates {
        let spawned = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => {
                last_error = format!("{program}: {err}");
                continue;
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).is_err() {
                let _ = child.wait();
                last_error = format!("{program}: could not write to stdin");
                continue;
            }
        }
        match child.wait() {
            Ok(status) if status.success() => return Ok(program),
            Ok(status) => last_error = format!("{program}: exited with {status}"),
            Err(err) => last_error = format!("{program}: {err}"),
        }
    }
    Err(last_error)
}

fn copy_selected_command(state: &mut AppState) {
    let filtered = state.filtered_indices();
    let Some(app) = state.selected_app(&filtered).cloned() else {
        return;
    };
    let (label, text) = if let Some(info) = app.update_info.as_ref() {
        if !info.update_cmd.is_empty() {
            ("update", shell_join(&info.update_cmd))
        } else {
            ("uninstall", shell_join(&app.uninstall_cmd))
        }
    } else if !app.uninstall_cmd.is_empty() {
        ("uninstall", shell_join(&app.uninstall_cmd))
    } else {
        state.status = Some(Status::warn(format!(
            "{} has no update or uninstall command",
            app.name
        )));
        return;
    };
    match copy_to_clipboard(&text) {
        Ok(tool) => {
            state.status = Some(Status::success(format!(
                "Copied {label} command via {tool}: {text}"
            )));
        }
        Err(_) => {
            state.open_modal(Modal::Message {
                title: "Copy command".to_string(),
                body: format!(
                    "No clipboard tool (wl-copy, xclip or xsel) was available.\n\nCopy this command manually:\n\n  {text}"
                ),
            });
        }
    }
}

fn open_whats_new(state: &mut AppState) {
    state.acknowledge_whats_new();
    let mut body = format_for_version(current_version());
    if let Some(status) = state.banner.self_update.as_ref() {
        if status.update_available {
            body.push_str(&format!(
                "\nAlmari update available: v{} → v{}\n",
                status.current_version, status.latest_version
            ));
            match status.manual_upgrade_command() {
                Some(command) => body.push_str(&format!("Upgrade command: {command}\n")),
                None => body.push_str(
                    "Run `almari self-update` to download, verify SHA-256 and replace the user-space install.\n",
                ),
            }
        }
    }
    state.open_modal(Modal::Message {
        title: whats_new_title(current_version()),
        body,
    });
}

fn open_diff(state: &mut AppState) {
    let title;
    let body = match resolve_snapshot(None) {
        Ok(saved) => {
            let diff = diff_snapshot_against_current(&saved.snapshot, &state.apps);
            title = format!("Snapshot diff — {}", saved.file_name);
            format_diff(&diff, &saved.file_name, "current inventory")
        }
        Err(_) => {
            title = "Snapshot diff".to_string();
            "No snapshots saved yet.\n\nPress S to save a snapshot of the current inventory, then press D again to compare.".to_string()
        }
    };
    state.open_modal(Modal::Message { title, body });
}

/// Pick the first existing user data/config path for `app`.
fn pick_data_path(app: &InstalledApp) -> Option<PathBuf> {
    let mut candidates = app.data_paths.clone();
    for path in detect_leftover_paths(app) {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
    candidates.into_iter().find(|path| path.exists())
}

fn spawn_detached(program: &str, args: &[String]) -> Result<(), String> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("{program}: {err}"))
}

fn launch_selected_app(state: &mut AppState) {
    let filtered = state.filtered_indices();
    let Some(app) = state.selected_app(&filtered).cloned() else {
        return;
    };
    if !matches!(app.app_type, AppType::Gui | AppType::Hybrid) {
        state.status = Some(Status::warn(format!(
            "{} is not a GUI application — press c to copy its command",
            app.name
        )));
        return;
    }
    let mut errors: Vec<String> = Vec::new();
    if let Some(desktop) = app.desktop_file.as_ref() {
        if let Some(stem) = desktop.file_stem().and_then(|stem| stem.to_str()) {
            let stem = stem.to_string();
            match spawn_detached("gtk-launch", &[stem]) {
                Ok(()) => {
                    state.status = Some(Status::success(format!("Launched {}", app.name)));
                    return;
                }
                Err(err) => errors.push(err),
            }
        }
        let path = desktop.to_string_lossy().into_owned();
        match spawn_detached("gio", &["launch".to_string(), path]) {
            Ok(()) => {
                state.status = Some(Status::success(format!("Launched {}", app.name)));
                return;
            }
            Err(err) => errors.push(err),
        }
    }
    if let Some(exec) = app.exec_path.as_deref().filter(|path| !path.trim().is_empty()) {
        match spawn_detached(exec, &[]) {
            Ok(()) => {
                state.status = Some(Status::success(format!("Launched {}", app.name)));
                return;
            }
            Err(err) => errors.push(err),
        }
    }
    state.status = Some(Status::warn(format!(
        "Could not launch {}: {}",
        app.name,
        errors
            .last()
            .cloned()
            .unwrap_or_else(|| "no desktop entry or executable path".to_string())
    )));
}

fn open_selected_data_folder(state: &mut AppState) {
    let filtered = state.filtered_indices();
    let Some(app) = state.selected_app(&filtered).cloned() else {
        return;
    };
    let Some(path) = pick_data_path(&app) else {
        state.status = Some(Status::warn(format!(
            "No data or config folder detected for {}",
            app.name
        )));
        return;
    };
    let target = if path.is_dir() {
        path
    } else {
        path.parent().map(PathBuf::from).unwrap_or(path)
    };
    let target_arg = target.to_string_lossy().into_owned();
    let mut errors = Vec::new();
    for (program, args) in [
        ("xdg-open", vec![target_arg.clone()]),
        ("gio", vec!["open".to_string(), target_arg.clone()]),
    ] {
        match spawn_detached(program, &args) {
            Ok(()) => {
                state.status = Some(Status::success(format!(
                    "Opened {} in the file manager",
                    target.display()
                )));
                return;
            }
            Err(err) => errors.push(err),
        }
    }
    state.status = Some(Status::warn(format!(
        "Could not open {}: {}",
        target.display(),
        errors.join("; ")
    )));
}

fn save_current_snapshot(state: &mut AppState) {
    match save_snapshot(&state.apps, Some("manual")) {
        Ok(path) => {
            state.status = Some(Status::success(format!(
                "Saved snapshot {} ({} apps)",
                path.display(),
                state.apps.len()
            )));
        }
        Err(err) => {
            state.status = Some(Status::error(format!("Could not save snapshot: {err}")));
        }
    }
}

fn handle_main_key(state: &mut AppState, key: KeyEvent) -> Option<Action> {
    // The Details overlay is modal-like and keeps its own scroll position.
    if state.inspect_open {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('i') => {
                state.inspect_open = false;
                state.modal_scroll = 0;
                state.modal_max_scroll = 0;
            }
            _ => {
                modal_scroll_key(state, key, true);
            }
        }
        return None;
    }

    if state.editing_search {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                state.editing_search = false;
            }
            KeyCode::Tab => {
                state.editing_search = false;
                state.cycle_sidebar(1);
            }
            KeyCode::BackTab => {
                state.editing_search = false;
                state.cycle_sidebar(-1);
            }
            KeyCode::Char('u') if is_ctrl(&key) => {
                state.search.clear();
                state.reset_selection();
            }
            KeyCode::Backspace => {
                state.search.pop();
                state.reset_selection();
            }
            KeyCode::Char(c)
                if !is_ctrl(&key) && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                state.search.push(c);
                state.reset_selection();
            }
            KeyCode::Down => {
                let filtered = state.filtered_indices();
                state.move_selection(1, &filtered);
            }
            KeyCode::Up => {
                let filtered = state.filtered_indices();
                state.move_selection(-1, &filtered);
            }
            _ => {}
        }
        return None;
    }

    match key.code {
        KeyCode::Char('q') => return Some(Action::Quit),
        KeyCode::Char('/') => {
            state.editing_search = true;
            state.status = None;
        }
        KeyCode::Esc => {
            if !state.search.is_empty() {
                state.search.clear();
                state.reset_selection();
            } else if state.banner_text().is_some() {
                state.acknowledge_whats_new();
                state.banner.self_update = None;
                state.status = Some(Status::info("Banner dismissed"));
            }
        }
        KeyCode::Enter => {
            state.inspect_open = true;
            state.modal_scroll = 0;
            state.modal_max_scroll = 0;
        }
        KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => state.cycle_sidebar(1),
        KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => state.cycle_sidebar(-1),
        KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Delete => {
            let filtered = state.filtered_indices();
            if let Some(app) = state.selected_app(&filtered).cloned() {
                if app.uninstall_cmd.is_empty() {
                    state.status = Some(Status::warn(format!(
                        "{} has no uninstall command",
                        app.name
                    )));
                } else {
                    spawn_plan(state, app);
                }
            }
        }
        KeyCode::Char('u') => {
            let filtered = state.filtered_indices();
            if let Some(app) = state.selected_app(&filtered).cloned() {
                let plan = build_update_plan(&app, &state.config);
                if plan.can_update {
                    state.open_modal(Modal::UpdateConfirm { plan });
                } else {
                    state.status = Some(Status::warn(
                        plan.blocked_reason
                            .unwrap_or_else(|| "No update command is available".to_string()),
                    ));
                }
            }
        }
        KeyCode::Char('U') => {
            let plan = build_update_all_plan(&state.apps, &state.config.pinned_uids);
            if plan.groups.is_empty() {
                state.status = Some(Status::info(if state.updates_checking {
                    "Still checking for updates in the background…"
                } else {
                    "No updates are available — press R to check again"
                }));
            } else {
                state.open_modal(Modal::UpdateAll { plan });
            }
        }
        KeyCode::Char('p') => {
            let filtered = state.filtered_indices();
            if let Some(app) = state.selected_app(&filtered).cloned() {
                toggle_pin(state, &app);
            }
        }
        KeyCode::Char('c') => copy_selected_command(state),
        KeyCode::Char('L') => launch_selected_app(state),
        KeyCode::Char('o') => open_selected_data_folder(state),
        KeyCode::Char('D') => open_diff(state),
        KeyCode::Char('S') => save_current_snapshot(state),
        KeyCode::Char('W') => open_whats_new(state),
        KeyCode::Char('s') => {
            state.sort = state.sort.next();
            sort_apps(&mut state.apps, state.sort);
            state.list_offset = 0;
            state.status = Some(Status::info(format!("Sorted by {}", state.sort.label())));
        }
        KeyCode::Char('R') => {
            spawn_update_check(state);
            state.status = Some(Status::info("Checking for updates in the background…"));
        }
        KeyCode::Char('r') | KeyCode::F(5) => {
            spawn_scan(state);
            state.status = Some(Status::info("Refreshing inventory…"));
        }
        KeyCode::Char('?') => {
            state.open_modal(Modal::Guide { index: 0 });
        }
        KeyCode::F(1) => {
            state.open_modal(Modal::Message {
                title: "Almari — Help & shortcuts".to_string(),
                body: HELP_TEXT.to_string(),
            });
        }
        KeyCode::Char('e') => jump_to_chip(state, Chip::Updates),
        KeyCode::Char('P') => jump_to_chip(state, Chip::Pinned),
        KeyCode::Char('b') => jump_to_chip(state, Chip::Broken),
        KeyCode::Char(c @ '1'..='9') => {
            let index = (c as u8 - b'1') as usize;
            if let Some(chip) = CHIPS.get(index) {
                state.chip = *chip;
                state.source_filter = None;
                state.sidebar_sel = index;
                state.reset_selection();
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let filtered = state.filtered_indices();
            state.move_selection(1, &filtered);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            let filtered = state.filtered_indices();
            state.move_selection(-1, &filtered);
        }
        KeyCode::PageDown => {
            let filtered = state.filtered_indices();
            state.move_selection(10, &filtered);
        }
        KeyCode::PageUp => {
            let filtered = state.filtered_indices();
            state.move_selection(-10, &filtered);
        }
        KeyCode::Home | KeyCode::Char('g') => {
            let filtered = state.filtered_indices();
            state.set_selection(0, &filtered);
        }
        KeyCode::End | KeyCode::Char('G') => {
            let filtered = state.filtered_indices();
            if !filtered.is_empty() {
                state.set_selection(filtered.len() - 1, &filtered);
            }
        }
        _ => {}
    }
    None
}

fn chip_index(chip: Chip) -> usize {
    CHIPS.iter().position(|c| *c == chip).unwrap_or(0)
}

const HELP_TEXT: &str = "\
Navigation
  ↑/k, ↓/j         Move selection in the application list
  PgUp / PgDn      Move by 10 applications
  Home/g, End/G    First / last application
  Tab / →/l        Next filter (categories, then sources)
  Shift+Tab / ←/h  Previous filter
  1–9              Jump to a category directly
  e, P, b          Jump to Updates, Pinned, Broken
  Enter            Open the scrollable Details modal
  s                Cycle sort: Name → Size → Date → Source

Search & filters
  /                Focus the search bar (live fuzzy filter)
  Enter, Esc       Apply and leave search
  Ctrl+U           Clear the search while editing
  Esc              Clear the search or dismiss the banner

Sidebar
  Categories       All, GUI, CLI, Hybrid, Flatpak, Native, Dev tools,
                   Distrobox, Other / System, Updates, Pinned, Broken
  Sources          Every provider present in the inventory (Flatpak, DNF,
                   AppImage, Distrobox, …) with item counts
  Tab/←→ cycle through categories and sources and apply them immediately.
  When the sidebar overflows, a “▼ more · Tab” hint marks entries below.
  Mouse: click a sidebar entry or an app row to select it; the wheel scrolls
  the sidebar, the app list, or the Inspector under the pointer.

Details modal
  ↑/k, ↓/j         Scroll the details
  PgUp / PgDn      Scroll by 10 lines
  Home/g, End/G    Jump to top / bottom
  Enter, Esc, q    Close

Updates & lifecycle
  u                Update selected application
  U                Update All (skips pinned apps, grouped by provider)
  R                Re-check updates in the background
  p                Pin / unpin selected application
  c                Copy update or uninstall command to clipboard
  L                Launch selected GUI application
  o                Open the selected app's data/config folder
  D                Diff latest snapshot against current inventory
  S                Save a snapshot of the current inventory
  W                What's New release notes
  ?                Quick Guide / tutorial overlay (F1: this help)

Uninstall & refresh
  d, x, Delete     Build a dry-run uninstall preview
  r, F5            Rescan all providers
  q, Ctrl+C        Quit

Uninstall preview
  Enter            Confirm and run the uninstall command
  Esc              Cancel (nothing is changed)
  Tab              Toggle “Also remove user data/config” (off by default;
                   enabled paths are moved to Trash after a successful removal)
  Protected system packages require typing the package id
  exactly before Enter is accepted.

Almari runs discovery unprivileged. Only the single system
uninstall/update command is escalated via pkexec.";

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    state.terminal_width = area.width;
    let filtered = state.filtered_indices();
    state.sync_selection(&filtered);
    // Keep the sidebar highlight in range as the inventory/sources change.
    let sidebar_len = state.sidebar_items().len();
    if sidebar_len > 0 {
        state.sidebar_sel = state.sidebar_sel.min(sidebar_len - 1);
    }
    let banner = state.banner_text();
    let wide = state.is_wide();

    let status_height = if state.status.is_some() { 1 } else { 0 };
    let footer_rows = footer_rows(state, area.width as usize);
    let footer_height = (footer_rows.len() as u16).max(1);
    let [top_area, search_area, banner_area, body_area, status_area, footer_area] =
        Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(if banner.is_some() { 1 } else { 0 }),
            Constraint::Min(5),
            Constraint::Length(status_height),
            Constraint::Length(footer_height),
        ])
        .areas(area);
    draw_top_bar(frame, top_area, state);
    draw_search_bar(frame, search_area, state);
    if let Some(text) = &banner {
        draw_banner(frame, banner_area, text);
    }

    // The list is the primary pane (accent border); the sidebar highlights its
    // active filter and the inspector is secondary. No focus mode to get lost
    // in: arrows always move the list, Tab/←→ always cycle filters.
    state.pane_areas.inspector = Rect::default();
    if wide {
        let [sidebar_area, list_area, inspector_area] = Layout::horizontal([
            Constraint::Length(24),
            Constraint::Percentage(56),
            Constraint::Percentage(44),
        ])
        .areas(body_area);
        draw_sidebar(frame, sidebar_area, state);
        draw_list(frame, list_area, state, &filtered, true);
        draw_inspector(frame, inspector_area, state, &filtered, false);
    } else {
        let sidebar_width = if body_area.width >= 76 { 24 } else { 20 };
        let [sidebar_area, list_area] =
            Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Min(20)])
                .areas(body_area);
        draw_sidebar(frame, sidebar_area, state);
        draw_list(frame, list_area, state, &filtered, true);
    }

    if let Some(status) = &state.status {
        draw_status(frame, status_area, status);
    }

    // Timed transitions (e.g. closing the guide while scanning) can leave
    // stale pane cells around an overlay; blank the pane body whenever a modal
    // is open so the dialog sits on a clean backdrop with no text peeking in.
    let modal_active = state.inspect_open || !matches!(state.modal, Modal::None);
    if modal_active {
        frame.render_widget(Clear, body_area);
    }

    if state.inspect_open {
        draw_inspector_modal(frame, body_area, state, &filtered);
    }

    // Modals center inside the pane body so the top bar, search bar, status
    // line and keycap footer always stay intact and legible.
    let mut modal_scroll = state.modal_scroll;
    let mut modal_max_scroll = state.modal_max_scroll;
    match &state.modal {
        Modal::None => {}
        Modal::Message { title, body } => draw_message(
            frame,
            body_area,
            title,
            body,
            &mut modal_scroll,
            &mut modal_max_scroll,
        ),
        Modal::Planning { app } => draw_planning(frame, body_area, app, state.tick),
        Modal::Preview {
            app,
            plan,
            typed,
            error,
            purge_data,
        } => draw_preview(
            frame,
            body_area,
            app,
            plan,
            typed,
            error.as_deref(),
            *purge_data,
            &mut modal_scroll,
            &mut modal_max_scroll,
        ),
        Modal::UpdateConfirm { plan } => draw_update_confirm(
            frame,
            body_area,
            plan,
            &mut modal_scroll,
            &mut modal_max_scroll,
        ),
        Modal::UpdateAll { plan } => draw_update_all(
            frame,
            body_area,
            plan,
            &mut modal_scroll,
            &mut modal_max_scroll,
        ),
        Modal::Guide { index } => draw_guide(
            frame,
            body_area,
            *index,
            &mut modal_scroll,
            &mut modal_max_scroll,
        ),
    }
    state.modal_scroll = modal_scroll.min(modal_max_scroll);
    state.modal_max_scroll = modal_max_scroll;
    draw_footer(frame, footer_area, &footer_rows);
}

/// Rounded panel with a title and focus-aware accent border. The focused pane
/// gets a bright accent border and bold title; unfocused panes stay muted.
fn rounded_block<'a>(title: impl Into<String>, focused: bool) -> Block<'a> {
    let border = if focused { ACCENT } else { DIM };
    let title_style = if focused {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(DIM).add_modifier(Modifier::BOLD)
    };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(Line::from(Span::styled(
            format!(" {} ", title.into()),
            title_style,
        )))
        .padding(Padding::new(1, 1, 0, 0))
}

fn draw_top_bar(frame: &mut Frame, area: Rect, state: &AppState) {
    let filtered = state.filtered_indices();
    let total = state.meta.as_ref().map(|meta| meta.total).unwrap_or(state.apps.len());
    let updates = state.apps.iter().filter(|app| app.has_update()).count();

    let filter_summary = match state.source_filter {
        Some(source) => source.label().to_string(),
        None => state.chip.label().to_string(),
    };

    let spans_width = |spans: &[Span]| -> usize {
        spans
            .iter()
            .map(|span| text_width(span.content.as_ref()))
            .sum()
    };
    let build_left = |include_version: bool, filter: &str| -> Vec<Span<'static>> {
        let mut spans = vec![Span::styled(
            " Almari ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )];
        if include_version {
            spans.push(Span::styled(
                format!("v{} ", current_version()),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ));
        }
        spans.push(Span::styled(" · ", Style::default().fg(DIM)));
        spans.push(Span::styled(
            filter.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        ));
        spans
    };

    // Right side tiers, from most to least detail. The updates/checking pill is
    // always kept when anything fits so it never silently disappears.
    let build_right = |tier: u8| -> Vec<Span<'static>> {
        let mut right: Vec<Span> = Vec::new();
        if tier <= 1 {
            if state.loading || state.meta.is_none() {
                right.push(Span::styled(
                    format!("{} ", spinner(state.tick)),
                    Style::default().fg(ACCENT),
                ));
            }
            right.push(Span::styled(
                format!("{}/{} apps ", filtered.len(), total),
                Style::default().fg(DIM),
            ));
        }
        if tier == 0 {
            if let Some(meta) = &state.meta {
                right.push(Span::styled(
                    format!(
                        "· {} providers · {:.1}s ",
                        meta.providers_available,
                        meta.duration_ms as f64 / 1000.0
                    ),
                    Style::default().fg(DIM),
                ));
            }
        }
        if tier <= 1 {
            right.push(Span::styled("· ", Style::default().fg(DIM)));
        }
        if updates > 0 {
            right.push(Span::styled(
                format!(
                    " ● {updates} {} ",
                    if updates == 1 { "update" } else { "updates" }
                ),
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ));
        } else {
            right.push(Span::styled(" ✓ up to date ", Style::default().fg(GREEN)));
        }
        if state.updates_checking {
            right.push(Span::styled(
                format!(" {} checking ", spinner(state.tick)),
                Style::default().fg(ACCENT),
            ));
        }
        right
    };

    let width = area.width as usize;
    let mut chosen: Option<(Vec<Span<'static>>, Vec<Span<'static>>)> = None;
    'search: for include_version in [true, false] {
        let left = build_left(include_version, &filter_summary);
        let left_width = spans_width(&left);
        for tier in [0u8, 1, 2] {
            let right = build_right(tier);
            if left_width + spans_width(&right) <= width {
                chosen = Some((left, right));
                break 'search;
            }
        }
    }
    let (mut left, mut right) = chosen.unwrap_or_else(|| {
        (
            build_left(true, &filter_summary),
            Vec::new(),
        )
    });
    if !right.is_empty() {
        let used = spans_width(&left) + spans_width(&right);
        let pad = width.saturating_sub(used);
        left.push(Span::raw(" ".repeat(pad)));
        left.append(&mut right);
    }
    frame.render_widget(Paragraph::new(Line::from(left)), area);
}

fn draw_search_bar(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let focused = state.editing_search;
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused { ACCENT } else { DIM }))
        .padding(Padding::new(1, 1, 0, 0));
    let inner = block.inner(area);
    state.pane_areas.search = inner;
    frame.render_widget(block, area);

    let query = state.search.as_str();
    let text_avail = (inner.width as usize).saturating_sub(4);
    let mut spans: Vec<Span> = vec![
        Span::styled(
            " / ",
            Style::default()
                .fg(KEY_FG)
                .bg(KEY_BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if query.is_empty() && !focused {
        const PLACEHOLDERS: [&str; 5] = [
            "Search applications by name, source, description…   press / to filter",
            "Search by name, source, description…   press / to filter",
            "Search applications…   press / to filter",
            "Search applications…",
            "Search…",
        ];
        let placeholder = PLACEHOLDERS
            .iter()
            .find(|candidate| text_width(candidate) <= text_avail)
            .map(|candidate| (*candidate).to_string())
            .unwrap_or_else(|| truncate_chars("Search…", text_avail));
        spans.push(Span::styled(placeholder, Style::default().fg(DIM)));
    } else if query.is_empty() {
        let placeholder = truncate_chars("Type to filter applications…", text_avail);
        spans.push(Span::styled(placeholder, Style::default().fg(DIM)));
    } else {
        // While editing long queries, show the tail so the cursor stays visible.
        let shown = if text_avail == 0 {
            String::new()
        } else {
            let query_w = text_width(query);
            if query_w <= text_avail {
                query.to_string()
            } else {
                let skip = query_w - text_avail;
                let mut used = 0;
                query
                    .chars()
                    .filter(|ch| {
                        let w = ch.width().unwrap_or(0);
                        if used < skip {
                            used += w;
                            false
                        } else {
                            true
                        }
                    })
                    .collect()
            }
        };
        spans.push(Span::styled(
            shown,
            Style::default().add_modifier(Modifier::BOLD),
        ));
    }
    let query_w = text_width(query);
    if focused {
        spans.push(Span::styled(
            "▏",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        let hint = "   Enter apply · Esc done · Ctrl+U clear";
        if query_w + 1 + text_width(hint) <= text_avail {
            spans.push(Span::styled(hint, Style::default().fg(DIM)));
        }
    } else if !query.is_empty() {
        let hint = "   Esc clear · / edit";
        if query_w + text_width(hint) <= text_avail {
            spans.push(Span::styled(hint, Style::default().fg(DIM)));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
    if focused && inner.width > 0 {
        let cursor_offset = query_w.min(text_avail.saturating_sub(1)) as u16;
        let x = (inner.x + 4 + cursor_offset).min(inner.x + inner.width - 1);
        frame.set_cursor_position((x, inner.y));
    }
}

fn draw_banner(frame: &mut Frame, area: Rect, text: &str) {
    let width = area.width as usize;
    let prefix = " ▸ ";
    let suffix = "   Esc dismiss · W What's New";
    let prefix_width = text_width(prefix);
    let suffix_width = text_width(suffix);
    // Keep the dismiss hint visible when there is room; truncate the banner
    // message with an ellipsis so it never clips mid-word at the edge.
    let show_suffix = width >= prefix_width + suffix_width + 8;
    let text_avail = if show_suffix {
        width.saturating_sub(prefix_width + suffix_width + 1)
    } else {
        width.saturating_sub(prefix_width + 1)
    };
    let message = truncate_chars(&clean_inline(text), text_avail);
    let mut spans = vec![
        Span::styled(
            prefix,
            Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {message}"),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ];
    if show_suffix {
        spans.push(Span::styled(suffix, Style::default().fg(DIM)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_sidebar(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let items = state.sidebar_items();
    let block = rounded_block("Filters", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    state.pane_areas.sidebar = inner;
    if inner.height == 0 || inner.width == 0 {
        state.click_sidebar_rows.clear();
        return;
    }

    let mut rows: Vec<SidebarRow> = Vec::new();
    rows.push(SidebarRow::Header("CATEGORIES"));
    let category_count = CHIPS.len();
    for (index, item) in items.iter().enumerate().take(category_count) {
        rows.push(SidebarRow::Item(index, *item));
    }
    if items.len() > category_count {
        rows.push(SidebarRow::Header("SOURCES"));
        for (index, item) in items.iter().enumerate().skip(category_count) {
            rows.push(SidebarRow::Item(index, *item));
        }
    }

    let total_rows = rows.len();
    let height = inner.height as usize;
    let overflow = total_rows > height;
    // Reserve the last row for a scroll hint whenever the sidebar overflows so
    // it is obvious that more categories/sources exist below.
    let visible_height = if overflow {
        height.saturating_sub(1).max(1)
    } else {
        height
    };
    let selected_row = rows
        .iter()
        .position(|row| matches!(row, SidebarRow::Item(index, _) if *index == state.sidebar_sel))
        .unwrap_or(0);
    let offset = if selected_row >= visible_height {
        selected_row + 1 - visible_height
    } else {
        0
    };

    let width = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    let mut click_rows: Vec<Option<usize>> = Vec::with_capacity(visible_height);
    for row in rows.iter().skip(offset).take(visible_height) {
        match row {
            SidebarRow::Header(title) => {
                lines.push(Line::from(Span::styled(
                    format!(" {title}"),
                    Style::default().fg(DIM).add_modifier(Modifier::BOLD),
                )));
                click_rows.push(None);
            }
            SidebarRow::Item(index, item) => {
                let selected = *index == state.sidebar_sel;
                let active = match item {
                    SidebarItem::Category(chip) => {
                        state.chip == *chip && state.source_filter.is_none()
                    }
                    SidebarItem::Source(source) => state.source_filter == Some(*source),
                };
                let (dot, label, source_accent) = match item {
                    SidebarItem::Category(chip) => {
                        let dot = match chip {
                            Chip::Updates => ORANGE,
                            Chip::Pinned => YELLOW,
                            Chip::Broken => RED,
                            Chip::Flatpak => source_color(SourceKind::Flatpak),
                            Chip::Distrobox => source_color(SourceKind::Distrobox),
                            _ => DIM,
                        };
                        (dot, chip.label().to_string(), None)
                    }
                    SidebarItem::Source(source) => {
                        let color = source_color(*source);
                        (color, source.label().to_string(), Some(color))
                    }
                };
                let count_text = state.sidebar_item_count(*item).to_string();
                let base = if selected {
                    Style::default()
                        .fg(SELECT_FG)
                        .bg(SELECT_BG)
                        .add_modifier(Modifier::BOLD)
                } else if active {
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let label_style = if selected {
                    base
                } else if let Some(color) = source_accent {
                    Style::default().fg(color).add_modifier(Modifier::BOLD)
                } else if active {
                    base
                } else {
                    Style::default()
                };
                let dot_style = if selected {
                    base
                } else {
                    Style::default().fg(dot)
                };
                let count_style = if selected || active {
                    base
                } else {
                    Style::default().fg(DIM)
                };
                let count_width = text_width(&count_text);
                let trailing = usize::from(width >= 8);
                // " ● " (3) + label + gap (>=1) + count + trailing space.
                let label_max = width.saturating_sub(3 + 1 + count_width + trailing);
                let label = truncate_chars(&label, label_max);
                let used = 3 + text_width(&label) + count_width + trailing;
                let pad = width.saturating_sub(used).max(1);
                let fill_style = if selected {
                    base
                } else {
                    Style::default()
                };
                lines.push(Line::from(vec![
                    Span::styled(" ● ", dot_style),
                    Span::styled(label, label_style),
                    Span::styled(" ".repeat(pad), fill_style),
                    Span::styled(count_text, count_style),
                    Span::styled(" ".repeat(trailing), fill_style),
                ]));
                click_rows.push(Some(*index));
            }
        }
    }
    if overflow {
        let above = offset > 0;
        let below = offset + visible_height < total_rows;
        let hint = match (above, below) {
            (true, true) => "▲▼ more · Tab",
            (false, true) => "▼ more · Tab",
            (true, false) => "▲ more · Tab",
            _ => "",
        };
        let hint = truncate_chars(hint, width.saturating_sub(1));
        lines.push(Line::from(Span::styled(
            format!(" {hint}"),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )));
    }
    state.click_sidebar_rows = click_rows;
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Display width in terminal cells (handles wide CJK/emoji and combining
/// marks, unlike `chars().count()` which counts code points).
fn text_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Collapse control characters (tabs, newlines, …) to spaces so a value can
/// never break table alignment or corrupt the terminal.
fn clean_inline(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Truncate `text` to at most `max` terminal cells, appending an ellipsis when
/// it had to be shortened.
fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text_width(text) <= max {
        return text.to_string();
    }
    if max == 1 {
        return "…".to_string();
    }
    let budget = max - 1;
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if used + width > budget {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('…');
    out
}

/// Truncate or pad `text` to exactly `width` terminal cells.
fn fit_cell(text: &str, width: usize, align_right: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let truncated = truncate_chars(text, width);
    let len = text_width(&truncated);
    let pad = " ".repeat(width.saturating_sub(len));
    if align_right {
        format!("{pad}{truncated}")
    } else {
        format!("{truncated}{pad}")
    }
}

/// Provider label shown in the list's source column. Rows show their primary
/// provider only (DNF, Flatpak, AppImage, …) — never a `+N` suffix. The
/// desktop-only entry label is shortened to fit the fixed list column.
fn source_cell_text(app: &InstalledApp) -> &'static str {
    match app.primary_source() {
        SourceKind::DesktopOnly => "Desktop",
        source => source.label(),
    }
}

/// Version column text: the available version with an `↑` indicator when the
/// app has an update, otherwise the installed version (or `—`).
fn version_cell_text(app: &InstalledApp) -> String {
    if let Some(info) = app.update_available() {
        let available = info.available_version.trim();
        if available.is_empty() {
            "↑ update".to_string()
        } else {
            format!("↑ {available}")
        }
    } else {
        app.version
            .as_deref()
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .unwrap_or("—")
            .to_string()
    }
}

/// Column widths for the application list. Computed from the whole filtered
/// list (not just the visible page) so columns never jump around while
/// scrolling, and shrunk gracefully on narrow terminals instead of collapsing
/// the name column or clipping columns off-screen.
#[derive(Debug)]
struct ListLayout {
    name_w: usize,
    desc_w: usize,
    src_w: usize,
    ver_w: usize,
    size_w: usize,
}

fn plan_list_layout(
    apps: &[InstalledApp],
    filtered: &[usize],
    pinned_uids: &[String],
    width: usize,
) -> ListLayout {
    let mut name_nat = 8usize;
    let mut src_nat = 3usize;
    let mut ver_nat = 4usize;
    let mut size_nat = 0usize;
    for &index in filtered {
        let app = &apps[index];
        let marker_w = usize::from(pinned_uids.iter().any(|uid| uid == &app.uid)) * 2
            + usize::from(app.is_broken) * 2;
        name_nat = name_nat.max(text_width(&clean_inline(&app.name)) + marker_w);
        src_nat = src_nat.max(text_width(source_cell_text(app)));
        ver_nat = ver_nat.max(text_width(&clean_inline(&version_cell_text(app))));
        if let Some(size) = app
            .size
            .as_deref()
            .map(str::trim)
            .filter(|size| !size.is_empty())
        {
            size_nat = size_nat.max(text_width(&clean_inline(size)));
        }
    }
    // Compact list labels top out at 9 cells ("Distrobox", "Local bin").
    // Versions over 12 cells are elided here and shown in full in the
    // Inspector / Details modal.
    let src_nat = src_nat.clamp(3, 9);
    let ver_nat = ver_nat.clamp(4, 12);
    let size_nat = size_nat.min(9);

    let width = width.max(1);
    let mut src_w = src_nat;
    let mut ver_w = ver_nat;
    let mut size_w = size_nat;

    // Width used by everything except name/description: two-cell selection
    // marker prefix plus every present column with its two-cell gap.
    let overhead = |src: usize, ver: usize, size: usize| -> usize {
        2 + if src > 0 { 2 + src } else { 0 }
            + if ver > 0 { 2 + ver } else { 0 }
            + if size > 0 { 2 + size } else { 0 }
    };
    let desired_name = 12usize.min(width.saturating_sub(1)).max(1);

    // Drop the optional size column before squeezing the name.
    if size_w > 0 && overhead(src_w, ver_w, size_w) + desired_name > width {
        size_w = 0;
    }
    // Then shorten the version column (keeping at least 3 cells).
    if overhead(src_w, ver_w, size_w) + desired_name > width {
        while ver_w > 3 && overhead(src_w, ver_w, size_w) + desired_name > width {
            ver_w -= 1;
        }
    }
    // Then shorten the source column on very narrow terminals.
    if overhead(src_w, ver_w, size_w) + desired_name > width {
        while src_w > 3 && overhead(src_w, ver_w, size_w) + desired_name > width {
            src_w -= 1;
        }
    }
    // Extremely narrow panes: drop columns until at least one name cell fits.
    while overhead(src_w, ver_w, size_w) + 1 > width {
        if size_w > 0 {
            size_w = 0;
        } else if ver_w > 0 {
            ver_w = 0;
        } else if src_w > 0 {
            src_w = 0;
        } else {
            break;
        }
    }

    let avail = width.saturating_sub(overhead(src_w, ver_w, size_w)).max(1);
    // Full names come before descriptions, capped at 40 cells so one extreme
    // package name cannot eat the whole row.
    let mut name_w = name_nat.min(avail).min(40).max(1);
    let leftover = avail.saturating_sub(name_w);
    let desc_w = if leftover >= 12 { leftover - 2 } else { 0 };
    if desc_w == 0 {
        // No room for a description: the name column absorbs the slack so the
        // right-hand columns sit flush against the right edge.
        name_w = avail;
    }
    ListLayout {
        name_w: name_w.max(1),
        desc_w,
        src_w,
        ver_w,
        size_w,
    }
}

fn draw_list(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    filtered: &[usize],
    focused: bool,
) {
    // Block vertical padding is zero, so the viewport height is known before
    // building the title. Include the visible range in the title whenever the
    // list scrolls so it is clear that more applications exist.
    let viewport_height = area.height.saturating_sub(2) as usize;
    let mut title = if state.meta.is_some() {
        format!("Applications · {}", filtered.len())
    } else {
        "Applications".to_string()
    };
    if state.meta.is_some() && !filtered.is_empty() && viewport_height > 0 {
        if state.selected < state.list_offset {
            state.list_offset = state.selected;
        } else if state.selected >= state.list_offset + viewport_height {
            state.list_offset = state.selected + 1 - viewport_height;
        }
        let max_offset = filtered.len().saturating_sub(viewport_height);
        if state.list_offset > max_offset {
            state.list_offset = max_offset;
        }
        let start = state.list_offset;
        let end = filtered.len().min(start + viewport_height);
        if filtered.len() > viewport_height {
            title = format!("Applications · {}-{}/{}", start + 1, end, filtered.len());
        }
    }
    let block = rounded_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    state.pane_areas.list = inner;
    state.click_list_rows.clear();
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    if state.meta.is_none() {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!(" {} Discovering installed applications…", spinner(state.tick)),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                " Querying DNF, APT, Pacman, Zypper, APK, Nix, Flatpak, Snap,",
                Style::default().fg(DIM),
            )),
            Line::from(Span::styled(
                " AppImage, Distrobox, Cargo, pipx, npm, Homebrew, mise and ~/.local/bin.",
                Style::default().fg(DIM),
            )),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        return;
    }

    if filtered.is_empty() {
        let message = if state.search.trim().is_empty() && state.source_filter.is_none() {
            "No applications in this category."
        } else {
            "No applications match your filters.\nTry fewer characters, or press Esc to clear the search."
        };
        frame.render_widget(
            Paragraph::new(message)
                .style(Style::default().fg(DIM))
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let per_page = (inner.height as usize).max(1);
    let width = inner.width as usize;

    // Keep the selected application visible.
    if state.selected < state.list_offset {
        state.list_offset = state.selected;
    } else if state.selected >= state.list_offset + per_page {
        state.list_offset = state.selected + 1 - per_page;
    }
    let max_offset = filtered.len().saturating_sub(per_page);
    if state.list_offset > max_offset {
        state.list_offset = max_offset;
    }

    let start = state.list_offset;
    let end = filtered.len().min(start + per_page);

    let pinned_uids = state.config.pinned_uids.clone();
    let layout = plan_list_layout(&state.apps, filtered, &pinned_uids, width);
    let use_desc = layout.desc_w >= 10;

    let mut lines: Vec<Line> = Vec::with_capacity(per_page);
    let mut click_rows: Vec<Option<usize>> = Vec::with_capacity(per_page);
    for position in start..end {
        let app = &state.apps[filtered[position]];
        let selected = position == state.selected;
        let pinned = pinned_uids.iter().any(|uid| uid == &app.uid);
        let primary = app.primary_source();
        let base = if selected {
            Style::default()
                .fg(SELECT_FG)
                .bg(SELECT_BG)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let plain = |color: Color| {
            if selected {
                base
            } else {
                Style::default().fg(color)
            }
        };
        let dim = if selected {
            base
        } else {
            Style::default().fg(DIM)
        };
        // Gaps carry the selection background too, so the highlight bar is one
        // continuous strip rather than broken pieces behind the text.
        let gap_style = if selected { base } else { Style::default() };
        let gap = || Span::styled("  ", gap_style);

        // Column 1: selection marker + name + status indicators.
        let mut markers: Vec<(String, Color)> = Vec::new();
        if pinned {
            markers.push((" ●".to_string(), YELLOW));
        }
        if app.is_broken {
            markers.push((" ✕".to_string(), RED));
        }
        let mut markers_w: usize = markers.iter().map(|(text, _)| text_width(text)).sum();
        if markers_w >= layout.name_w {
            markers.clear();
            markers_w = 0;
        }
        let clean_name = clean_inline(&app.name);
        let name_text = truncate_chars(
            &clean_name,
            layout.name_w.saturating_sub(markers_w).max(1),
        );
        let mut spans: Vec<Span> = vec![
            Span::styled(if selected { "▸ " } else { "  " }, plain(ACCENT)),
            Span::styled(
                name_text.clone(),
                if selected {
                    base
                } else if app.is_broken {
                    Style::default().fg(RED)
                } else if app.is_other {
                    Style::default().fg(DIM)
                } else {
                    Style::default().add_modifier(Modifier::BOLD)
                },
            ),
        ];
        for (marker, color) in &markers {
            spans.push(Span::styled(marker.clone(), plain(*color)));
        }
        let name_pad = layout
            .name_w
            .saturating_sub(text_width(&name_text) + markers_w);
        spans.push(Span::styled(" ".repeat(name_pad), gap_style));
        let has_src = layout.src_w > 0;
        let has_ver = layout.ver_w > 0;
        let has_size = layout.size_w > 0;
        let has_after_name = use_desc || has_src || has_ver || has_size;
        if has_after_name {
            spans.push(gap());
        }

        // Column 2 (optional): subtle description, with an em dash placeholder
        // when the provider did not supply one so the column reads as empty
        // data rather than missing layout.
        if use_desc {
            let desc = app
                .description
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(clean_inline)
                .unwrap_or_else(|| "—".to_string());
            spans.push(Span::styled(
                fit_cell(&desc, layout.desc_w, false),
                dim,
            ));
            if has_src || has_ver || has_size {
                spans.push(gap());
            }
        }

        // Column 3: colored provider label (primary provider only).
        if has_src {
            spans.push(Span::styled(
                fit_cell(source_cell_text(app), layout.src_w, false),
                plain(source_color(primary)).add_modifier(Modifier::BOLD),
            ));
            if has_ver || has_size {
                spans.push(gap());
            }
        }

        // Column 4: colored version (orange with ↑ when an update is available,
        // matching the GUI's update badge).
        if has_ver {
            let version_style = if app.update_available().is_some() {
                plain(ORANGE).add_modifier(Modifier::BOLD)
            } else {
                plain(TEXT)
            };
            let version_text = clean_inline(&version_cell_text(app));
            spans.push(Span::styled(
                fit_cell(&version_text, layout.ver_w, false),
                version_style,
            ));
            if has_size {
                spans.push(gap());
            }
        }

        // Column 5 (optional): right-aligned size, em dash when unknown.
        if has_size {
            let size_text = app
                .size
                .as_deref()
                .map(str::trim)
                .filter(|size| !size.is_empty())
                .map(clean_inline)
                .unwrap_or_else(|| "—".to_string());
            spans.push(Span::styled(
                fit_cell(&size_text, layout.size_w, true),
                dim,
            ));
        }

        lines.push(Line::from(spans));
        click_rows.push(Some(position));
    }
    state.click_list_rows = click_rows;
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_inspector(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    filtered: &[usize],
    _focused: bool,
) {
    let lines: Option<Vec<Line<'static>>> = state.selected_app(filtered).map(|app| {
        let pinned = state.config.is_pinned(&app.uid);
        detail_lines(app, pinned)
    });
    let inner_width = area.width.saturating_sub(4);
    let inner_height = area.height.saturating_sub(2) as usize;
    let paragraph = lines.map(|lines| Paragraph::new(lines).wrap(Wrap { trim: false }));
    let total = if inner_width == 0 {
        0
    } else {
        paragraph
            .as_ref()
            .map(|paragraph| paragraph.line_count(inner_width))
            .unwrap_or(0)
    };
    let max_scroll = total.saturating_sub(inner_height);
    state.inspector_max_scroll = max_scroll;
    state.inspector_scroll = state.inspector_scroll.min(max_scroll);
    let title = if max_scroll > 0 {
        let first = state.inspector_scroll + 1;
        let last = (state.inspector_scroll + inner_height).min(total);
        format!("Inspector · {first}-{last}/{total}")
    } else {
        "Inspector".to_string()
    };
    let block = rounded_block(title, false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    state.pane_areas.inspector = inner;
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    match paragraph {
        Some(paragraph) => {
            frame.render_widget(
                paragraph.scroll((state.inspector_scroll as u16, 0)),
                inner,
            );
        }
        None => {
            frame.render_widget(
                Paragraph::new("Select an application to inspect it.")
                    .style(Style::default().fg(DIM)),
                inner,
            );
        }
    }
}

fn draw_inspector_modal(frame: &mut Frame, area: Rect, state: &mut AppState, filtered: &[usize]) {
    let width = (area.width * 4 / 5)
        .clamp(36, 96)
        .min(area.width.saturating_sub(2));
    let height = (area.height * 4 / 5)
        .max(10)
        .min(area.height.saturating_sub(2));
    let rect = centered_rect(area, width, height);
    let lines: Option<Vec<Line<'static>>> = state.selected_app(filtered).map(|app| {
        let pinned = state.config.is_pinned(&app.uid);
        detail_lines(app, pinned)
    });
    let inner_width = rect.width.saturating_sub(4);
    let inner_height = rect.height.saturating_sub(2) as usize;
    let paragraph = lines.map(|lines| Paragraph::new(lines).wrap(Wrap { trim: false }));
    let total = if inner_width == 0 {
        0
    } else {
        paragraph
            .as_ref()
            .map(|paragraph| paragraph.line_count(inner_width))
            .unwrap_or(0)
    };
    let max_scroll = total.saturating_sub(inner_height);
    state.modal_max_scroll = max_scroll;
    state.modal_scroll = state.modal_scroll.min(max_scroll);
    let title = if max_scroll > 0 {
        let first = state.modal_scroll + 1;
        let last = (state.modal_scroll + inner_height).min(total);
        format!("Details · Esc to close · {first}-{last}/{total}")
    } else {
        "Details · Esc to close".to_string()
    };
    let block = rounded_block(title, true);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    state.pane_areas.inspector = inner;
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    if let Some(paragraph) = paragraph {
        frame.render_widget(paragraph.scroll((state.modal_scroll as u16, 0)), inner);
    }
}

fn draw_status(frame: &mut Frame, area: Rect, status: &Status) {
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled("● ", status.style()),
        Span::styled(clean_inline(&status.text), Style::default()),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

/// A keycap-styled pair: `[key] label`.
fn keycap(key: &str, label: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            format!(" {key} "),
            Style::default()
                .fg(KEY_FG)
                .bg(KEY_BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {label} "), Style::default()),
    ]
}

/// Context-aware hints for the bottom keycap bar.
fn footer_hints(state: &AppState) -> Vec<(&'static str, &'static str)> {
    if state.inspect_open {
        return vec![
            ("↑↓", "Scroll"),
            ("PgUp/PgDn", "Scroll"),
            ("Esc", "Close"),
        ];
    }
    match &state.modal {
        Modal::Preview { plan, .. } => {
            if plan.protected {
                vec![
                    ("type", "Confirm name"),
                    ("Enter", "Uninstall"),
                    ("Tab", "Remove data"),
                    ("Esc", "Cancel"),
                    ("↑↓", "Scroll"),
                ]
            } else {
                vec![
                    ("Enter", "Confirm"),
                    ("Tab", "Toggle data"),
                    ("Esc", "Cancel"),
                    ("↑↓", "Scroll"),
                ]
            }
        }
        Modal::UpdateConfirm { .. } | Modal::UpdateAll { .. } => {
            vec![("Enter", "Confirm"), ("Esc", "Cancel"), ("↑↓", "Scroll")]
        }
        Modal::Guide { .. } => vec![
            ("Enter", "Next"),
            ("←", "Back"),
            ("Esc", "Skip"),
            ("↑↓", "Scroll"),
        ],
        Modal::Message { .. } => vec![("Esc", "Close"), ("↑↓", "Scroll")],
        Modal::Planning { .. } => vec![("Esc", "Cancel")],
        Modal::None => {
            if state.editing_search {
                vec![
                    ("Enter", "Apply"),
                    ("Esc", "Done"),
                    ("Ctrl+U", "Clear"),
                    ("↑↓", "Move"),
                ]
            } else if !state.is_wide() {
                vec![
                    ("↑↓", "Move"),
                    ("Tab", "Filters"),
                    ("/", "Search"),
                    ("Enter", "Details"),
                    ("d", "Uninstall"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ]
            } else {
                vec![
                    ("↑↓", "Move"),
                    ("Tab/←→", "Filters"),
                    ("/", "Search"),
                    ("Enter", "Details"),
                    ("u", "Update"),
                    ("U", "Update All"),
                    ("d", "Uninstall"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ]
            }
        }
    }
}

/// Pack the footer hints into rows that fit the terminal width. No hint is
/// ever dropped (up to four rows); terminals too narrow for everything wrap
/// the keycap bar instead of silently hiding keys such as Quit or Help.
fn footer_rows(state: &AppState, width: usize) -> Vec<Vec<(&'static str, &'static str)>> {
    let mut rows: Vec<Vec<(&'static str, &'static str)>> = Vec::new();
    let mut current: Vec<(&'static str, &'static str)> = Vec::new();
    let mut used = 1usize; // leading space on every row
    for (key, label) in footer_hints(state) {
        let entry_width = text_width(key) + text_width(label) + 4;
        if !current.is_empty() && used + entry_width > width {
            rows.push(std::mem::take(&mut current));
            used = 1;
        }
        current.push((key, label));
        used += entry_width;
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows.truncate(4);
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows
}

fn draw_footer(frame: &mut Frame, area: Rect, rows: &[Vec<(&'static str, &'static str)>]) {
    let lines: Vec<Line> = rows
        .iter()
        .map(|row| {
            let mut spans: Vec<Span> = vec![Span::raw(" ")];
            for (key, label) in row {
                spans.extend(keycap(key, label));
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn source_badge(source: SourceKind) -> Span<'static> {
    Span::styled(
        source.label().to_string(),
        Style::default()
            .fg(source_color(source))
            .add_modifier(Modifier::BOLD),
    )
}
fn label_span(label: &'static str) -> Span<'static> {
    Span::styled(
        format!(" {label:<12} "),
        Style::default().fg(DIM).add_modifier(Modifier::BOLD),
    )
}

fn value_or_dash(value: Option<&str>) -> String {
    match value {
        Some(text) if !text.trim().is_empty() => text.to_string(),
        _ => "—".to_string(),
    }
}

fn detail_lines(app: &InstalledApp, pinned: bool) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(" {}", app.name),
        Style::default()
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        format!(" {}", app.uid),
        Style::default().fg(DIM),
    )));
    lines.push(Line::from(""));

    let mut badge_spans: Vec<Span> = vec![Span::raw(" ")];
    for (index, source) in app.sources.iter().enumerate() {
        if index > 0 {
            badge_spans.push(Span::styled(" + ", Style::default().fg(DIM)));
        }
        badge_spans.push(source_badge(*source));
    }
    lines.push(Line::from(badge_spans));
    lines.push(Line::from(""));

    lines.push(Line::from(vec![
        label_span("Type"),
        Span::styled(app.app_type.label().to_string(), Style::default().fg(TEXT)),
    ]));
    lines.push(Line::from(vec![
        label_span("Version"),
        Span::styled(
            value_or_dash(app.version.as_deref()),
            Style::default().fg(TEXT),
        ),
    ]));
    lines.push(Line::from(vec![
        label_span("Install date"),
        Span::styled(
            value_or_dash(app.install_date.as_deref()),
            Style::default().fg(TEXT),
        ),
    ]));
    lines.push(Line::from(vec![
        label_span("Pinned"),
        Span::styled(
            if pinned { "yes — Update All skips it (press p to unpin)" } else { "no (press p to pin)" },
            Style::default().fg(if pinned { YELLOW } else { DIM }),
        ),
    ]));
    if app.is_broken {
        lines.push(Line::from(vec![
            label_span("Broken"),
            Span::styled(
                app.broken_reason
                    .clone()
                    .unwrap_or_else(|| "orphaned entry".to_string()),
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if let Some(info) = app.update_info.as_ref() {
        lines.push(Line::from(vec![
            label_span("Update"),
            Span::styled(
                format!(
                    "↑ {} → {}",
                    if info.current_version.trim().is_empty() {
                        value_or_dash(app.version.as_deref())
                    } else {
                        info.current_version.clone()
                    },
                    info.available_version
                ),
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
        ]));
        if !info.update_cmd.is_empty() {
            lines.push(Line::from(vec![
                label_span("Upd. cmd"),
                Span::styled(shell_join(&info.update_cmd), Style::default().fg(TEXT)),
            ]));
        }
    }
    if let Some(container) = app.distrobox_container.as_deref() {
        lines.push(Line::from(vec![
            label_span("Container"),
            Span::styled(
                format!("Distrobox · {container}"),
                Style::default()
                    .fg(source_color(SourceKind::Distrobox))
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if let Some(size) = app.size.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(Line::from(vec![
            label_span("Size"),
            Span::styled(size.to_string(), Style::default().fg(TEXT)),
        ]));
    }
    lines.push(Line::from(vec![
        label_span("Origin"),
        Span::styled(
            value_or_dash(app.origin_detail.as_deref()),
            Style::default().fg(TEXT),
        ),
    ]));
    lines.push(Line::from(vec![
        label_span("ID"),
        Span::styled(app.id.clone(), Style::default().fg(TEXT)),
    ]));
    if let Some(reason) = almari::uninstall::protected_reason(&app.id)
        .or_else(|| almari::uninstall::protected_reason(&app.name))
    {
        lines.push(Line::from(vec![
            label_span("Protected"),
            Span::styled(
                format!("yes — {reason}"),
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if app.is_other {
        lines.push(Line::from(vec![
            label_span("Visibility"),
            Span::styled(
                "system/meta package (no user-facing executable)",
                Style::default().fg(YELLOW),
            ),
        ]));
    }
    lines.push(Line::from(""));

    if let Some(description) = &app.description {
        lines.push(Line::from(label_span("Description")));
        lines.push(Line::from(format!("  {description}")));
        lines.push(Line::from(""));
    }

    for (label, value) in [
        ("Executable", value_or_dash(app.exec_path.as_deref())),
        (
            "Desktop",
            value_or_dash(
                app.desktop_file
                    .as_ref()
                    .map(|path| path.to_string_lossy())
                    .as_deref(),
            ),
        ),
        ("Icon", value_or_dash(app.icon_name.as_deref())),
    ] {
        lines.push(Line::from(vec![
            label_span(label),
            Span::styled(value, Style::default().fg(TEXT)),
        ]));
    }
    lines.push(Line::from(""));

    match app.uninstall_display() {
        Some(command) => {
            lines.push(Line::from(label_span("Uninstall")));
            lines.push(Line::from(Span::styled(
                format!("  {command}"),
                Style::default().fg(TEXT),
            )));
        }
        None => {
            lines.push(Line::from(vec![
                label_span("Uninstall"),
                Span::styled("not available for this source", Style::default().fg(DIM)),
            ]));
        }
    }
    match app.dry_run_display() {
        Some(command) => {
            lines.push(Line::from(label_span("Dry-run")));
            lines.push(Line::from(Span::styled(
                format!("  {command}"),
                Style::default().fg(DIM),
            )));
        }
        None => {
            lines.push(Line::from(vec![
                label_span("Dry-run"),
                Span::styled("no provider simulation available", Style::default().fg(DIM)),
            ]));
        }
    }
    let mut leftover = detect_leftover_paths(app);
    for path in &app.data_paths {
        if !leftover.contains(path) {
            leftover.push(path.clone());
        }
    }
    if !leftover.is_empty() {
        lines.push(Line::from(label_span("Leftover data")));
        for path in leftover.iter().take(4) {
            lines.push(Line::from(Span::styled(
                format!("  {}", path.display()),
                Style::default().fg(YELLOW),
            )));
        }
        if leftover.len() > 4 {
            lines.push(Line::from(Span::styled(
                format!("  … and {} more", leftover.len() - 4),
                Style::default().fg(DIM),
            )));
        }
        lines.push(Line::from(Span::styled(
            "  Removed only if enabled in the uninstall preview (moved to Trash).",
            Style::default().fg(DIM),
        )));
        lines.push(Line::from(""));
    }
    if app.sources.len() > 1 {
        lines.push(Line::from(Span::styled(
            " Merged from multiple providers — app appears once.",
            Style::default().fg(DIM),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " u update · d uninstall · p pin · c copy · L launch · o open data",
        Style::default().fg(DIM),
    )));
    lines
}

/// Build a modal title that shows the visible line range whenever the body
/// scrolls, so content below the fold is clearly discoverable.
fn scroll_modal_title(base: &str, scroll: usize, visible_height: usize, total: usize) -> String {
    if total > visible_height && visible_height > 0 {
        let first = scroll + 1;
        let last = (scroll + visible_height).min(total);
        format!(" {base} · {first}-{last}/{total} ")
    } else {
        format!(" {base} ")
    }
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2)).max(1);
    let height = height.min(area.height.saturating_sub(2)).max(1);
    Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    )
}

fn draw_planning(frame: &mut Frame, area: Rect, app: &InstalledApp, tick: usize) {
    let rect = centered_rect(area, 68.min(area.width), 7);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Uninstall preview ")
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("  {}  ", spinner(tick)),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("Running dry-run preview for {}…", app.name),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(
            format!("     {}", app.id),
            Style::default().fg(DIM),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "     Nothing is being changed — the provider is only asked what it would remove.",
            Style::default().fg(DIM),
        )),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_message(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    body: &str,
    scroll: &mut usize,
    max_scroll: &mut usize,
) {
    let width = 78
        .min(area.width.saturating_sub(4))
        .max(20)
        .min(area.width.saturating_sub(2).max(1));
    let paragraph = Paragraph::new(body.to_string())
        .style(Style::default().fg(TEXT))
        .wrap(Wrap { trim: false })
        .block(Block::new().padding(ratatui::widgets::Padding::uniform(1)));
    // line_count includes the paragraph's one-cell top/bottom padding.
    let content_width = width.saturating_sub(4).max(1);
    let total = paragraph.line_count(content_width);
    let max_height = area.height.saturating_sub(2).max(1);
    let height = (total as u16)
        .saturating_add(2) // outer border
        .min(max_height)
        .max(5.min(max_height));
    let rect = centered_rect(area, width, height);
    let inner_height = height.saturating_sub(2) as usize;
    *max_scroll = total.saturating_sub(inner_height);
    *scroll = (*scroll).min(*max_scroll);
    let title_text = if *max_scroll > 0 {
        let first = *scroll + 1;
        let last = (*scroll + inner_height).min(total);
        format!(" {title} · {first}-{last}/{total} ")
    } else {
        format!(" {title} ")
    };
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title_text)
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(paragraph.scroll((*scroll as u16, 0)), inner);
}

fn preview_lines(app: &InstalledApp, plan: &UninstallPlan) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {}  ", app.name),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(app.id.clone(), Style::default().fg(DIM)),
        Span::raw("  "),
        source_badge(plan.source),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        label_span("Command"),
        Span::styled(shell_join(&plan.argv), Style::default().fg(TEXT)),
    ]));
    match plan.dry_run_argv.as_ref() {
        Some(argv) => lines.push(Line::from(vec![
            label_span("Dry-run"),
            Span::styled(shell_join(argv), Style::default().fg(DIM)),
        ])),
        None => lines.push(Line::from(vec![
            label_span("Dry-run"),
            Span::styled(
                "no provider simulation available",
                Style::default().fg(DIM),
            ),
        ])),
    }
    let preview_status = if plan.preview_available {
        "available"
    } else if plan.dry_run_argv.is_some() {
        "could not be generated"
    } else {
        "not available"
    };
    lines.push(Line::from(vec![
        label_span("Preview"),
        Span::styled(preview_status, Style::default().fg(TEXT)),
    ]));

    if !plan.would_remove.is_empty() {
        lines.push(Line::from(vec![
            label_span("Would remove"),
            Span::styled(
                format!(
                    "{} package(s) — {} additional",
                    plan.would_remove.len(),
                    plan.additional_package_count
                ),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(Span::styled(
            format!("   {}", plan.would_remove.join(", ")),
            Style::default().fg(TEXT),
        )));
    } else if plan.preview_available {
        lines.push(Line::from(vec![
            label_span("Would remove"),
            Span::styled("the preview reported no packages", Style::default().fg(DIM)),
        ]));
    }
    if plan.additional_package_count > 0 && plan.would_remove.is_empty() {
        lines.push(Line::from(vec![
            label_span("Additional"),
            Span::styled(
                format!("{} package(s)", plan.additional_package_count),
                Style::default().fg(YELLOW),
            ),
        ]));
    }
    if !plan.impact.additional_packages_removed.is_empty() {
        let joined: String = plan
            .impact
            .additional_packages_removed
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let more = plan.impact.additional_packages_removed.len().saturating_sub(8);
        lines.push(Line::from(vec![
            label_span("Reverse deps"),
            Span::styled(
                if more > 0 {
                    format!("{joined} … +{more} more")
                } else {
                    joined
                },
                Style::default().fg(YELLOW),
            ),
        ]));
    }
    if plan.impact.leftover_data_paths.is_empty() {
        lines.push(Line::from(vec![
            label_span("Leftover data"),
            Span::styled("none detected", Style::default().fg(DIM)),
        ]));
    } else {
        lines.push(Line::from(vec![
            label_span("Leftover data"),
            Span::styled(
                format!(
                    "{} path(s) — only removed when enabled below (Trash)",
                    plan.impact.leftover_data_paths.len()
                ),
                Style::default().fg(YELLOW),
            ),
        ]));
        for path in plan.impact.leftover_data_paths.iter().take(5) {
            lines.push(Line::from(Span::styled(
                format!("   {}", path.display()),
                Style::default().fg(YELLOW),
            )));
        }
        if plan.impact.leftover_data_paths.len() > 5 {
            lines.push(Line::from(Span::styled(
                format!(
                    "   … and {} more",
                    plan.impact.leftover_data_paths.len() - 5
                ),
                Style::default().fg(DIM),
            )));
        }
    }
    if !plan.dry_run_output.trim().is_empty() {
        // The dry-run body is scrollable; show a generous block of the
        // provider output (with an explicit truncation note) so it no longer
        // stops abruptly after the first transaction summary line.
        const SHOWN_OUTPUT_LINES: usize = 32;
        let all_lines: Vec<&str> = plan
            .dry_run_output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        if !all_lines.is_empty() {
            lines.push(Line::from(label_span("Output")));
            for line in all_lines.iter().take(SHOWN_OUTPUT_LINES) {
                let line = truncate_chars(&clean_inline(line), 200);
                lines.push(Line::from(Span::styled(
                    format!("   {line}"),
                    Style::default().fg(DIM),
                )));
            }
            if all_lines.len() > SHOWN_OUTPUT_LINES {
                lines.push(Line::from(Span::styled(
                    format!(
                        "   … {} more dry-run output line(s) not shown",
                        all_lines.len() - SHOWN_OUTPUT_LINES
                    ),
                    Style::default().fg(DIM),
                )));
            }
        }
    }
    lines.push(Line::from(""));

    if plan.protected {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "PROTECTED SYSTEM COMPONENT",
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " — {}",
                    plan.protected_reason
                        .as_deref()
                        .unwrap_or("removing it may break the system")
                ),
                Style::default().fg(RED),
            ),
        ]));
    }
    for warning in &plan.warnings {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("⚠ ", Style::default().fg(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(warning.clone(), Style::default().fg(YELLOW)),
        ]));
    }
    if !plan.can_uninstall {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "BLOCKED: ",
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                plan.blocked_reason
                    .clone()
                    .unwrap_or_else(|| "no uninstall command".to_string()),
                Style::default().fg(RED),
            ),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            format!(
                " After removal, only the {} provider is re-queried to verify.",
                plan.source.label()
            ),
            Style::default().fg(DIM),
        )));
    }
    lines
}

fn preview_footer_lines(
    app: &InstalledApp,
    plan: &UninstallPlan,
    typed: &str,
    error: Option<&str>,
    purge_data: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let has_leftover = !plan.impact.leftover_data_paths.is_empty();
    // Pick the longest toggle explanation that fits the footer on one line so
    // the opt-in data-cleanup note never wraps into an unindented fragment.
    const TOGGLE_LABEL: &str = "Also remove user data/config";
    let prefix_width = 3 + 4; // "   " + "[x] "
    let suffix_full = if has_leftover {
        "  (Tab toggles; moved to Trash)"
    } else {
        "  (no detected paths)"
    };
    let suffix_compact = if has_leftover {
        "  (Tab; Trash)"
    } else {
        "  (none)"
    };
    let label = if prefix_width + text_width(TOGGLE_LABEL) > width {
        truncate_chars(TOGGLE_LABEL, width.saturating_sub(prefix_width))
    } else {
        TOGGLE_LABEL.to_string()
    };
    let base_width = prefix_width + text_width(&label);
    let suffix = if base_width + text_width(suffix_full) <= width {
        suffix_full
    } else if base_width + text_width(suffix_compact) <= width {
        suffix_compact
    } else {
        ""
    };
    let toggle_line = Line::from(vec![
        Span::styled("   ", Style::default()),
        Span::styled(
            format!("[{}] ", if purge_data && has_leftover { "x" } else { " " }),
            Style::default()
                .fg(if has_leftover { YELLOW } else { DIM })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            label,
            Style::default().fg(if has_leftover { TEXT } else { DIM }),
        ),
        Span::styled(suffix, Style::default().fg(DIM)),
    ]);
    if !plan.can_uninstall {
        vec![
            Line::from(Span::styled(
                " This application cannot be uninstalled by Almari.",
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(" Esc close", Style::default().fg(DIM))),
        ]
    } else if plan.protected {
        let expected = plan
            .typed_confirmation
            .as_deref()
            .unwrap_or(app.id.as_str());
        let input_spans = vec![
            Span::raw("   Type "),
            Span::styled(
                expected.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" to confirm: "),
            Span::styled(
                format!(" {typed} "),
                Style::default()
                    .fg(KEY_FG)
                    .bg(KEY_BG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("▏", Style::default().fg(ACCENT)),
        ];
        let mut lines = vec![Line::from(input_spans)];
        if let Some(error) = error {
            lines.push(Line::from(Span::styled(
                format!("   {error}"),
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(
                    "   Enter confirm & uninstall",
                    Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "   ·   Esc cancel (nothing changes)",
                    Style::default().fg(DIM),
                ),
            ]));
        }
        lines.push(toggle_line);
        lines
    } else {
        vec![
            Line::from(vec![
                Span::styled(
                    "   Enter confirm & uninstall",
                    Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
                ),
                Span::styled("   ·   Esc cancel", Style::default().fg(DIM)),
            ]),
            toggle_line,
        ]
    }
}

fn draw_preview(
    frame: &mut Frame,
    area: Rect,
    app: &InstalledApp,
    plan: &UninstallPlan,
    typed: &str,
    error: Option<&str>,
    purge_data: bool,
    scroll: &mut usize,
    max_scroll: &mut usize,
) {
    let max_width = area.width.saturating_sub(2).max(1);
    let width = 92.min(max_width).max(30.min(max_width));
    let body_lines = preview_lines(app, plan);
    let body_paragraph = Paragraph::new(body_lines)
        .wrap(Wrap { trim: false })
        .block(Block::new().padding(ratatui::widgets::Padding::uniform(1)));
    // inner width minus border (2) and one-cell padding on each side (2)
    let text_width = width.saturating_sub(4).max(1);
    let total_body_lines = body_paragraph.line_count(text_width);
    let inner_width = width.saturating_sub(2).max(1);
    let footer_paragraph =
        Paragraph::new(preview_footer_lines(app, plan, typed, error, purge_data, inner_width as usize))
            .wrap(Wrap { trim: false });
    let total_footer_lines = footer_paragraph.line_count(inner_width);
    let max_height = area.height.saturating_sub(2).max(1);
    let height = (total_body_lines as u16)
        .saturating_add(total_footer_lines as u16)
        .saturating_add(2) // outer border
        .min(max_height)
        .max(8.min(max_height));
    let rect = centered_rect(area, width, height);

    let border_color = if !plan.can_uninstall {
        DIM
    } else if plan.protected {
        RED
    } else {
        ACCENT
    };

    let inner_height = height.saturating_sub(2);
    let footer_height = (total_footer_lines as u16).min(inner_height.saturating_sub(1));
    let body_height = inner_height.saturating_sub(footer_height);
    *max_scroll = total_body_lines.saturating_sub(body_height as usize);
    *scroll = (*scroll).min(*max_scroll);
    let title = scroll_modal_title(
        if plan.protected {
            "Uninstall preview · protected system component"
        } else {
            "Uninstall preview (dry run)"
        },
        *scroll,
        body_height as usize,
        total_body_lines,
    );
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .title_alignment(Alignment::Center)
        .title_style(
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        )
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let [body_area, footer_area] = Layout::vertical([
        Constraint::Length(body_height),
        Constraint::Length(footer_height),
    ])
    .areas(inner);
    frame.render_widget(body_paragraph.scroll((*scroll as u16, 0)), body_area);
    frame.render_widget(footer_paragraph, footer_area);
}


fn update_plan_lines(plan: &UpdatePlan) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {}  ", plan.name),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(plan.uid.clone(), Style::default().fg(DIM)),
        Span::raw("  "),
        source_badge(plan.source),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        label_span("Version"),
        Span::styled(
            format!(
                "{} → {}",
                value_or_dash(plan.current_version.as_deref()),
                value_or_dash(plan.available_version.as_deref())
            ),
            Style::default().fg(TEXT),
        ),
    ]));
    lines.push(Line::from(vec![
        label_span("Command"),
        Span::styled(plan.shell_command(), Style::default().fg(TEXT)),
    ]));
    if let Some(dry) = plan.dry_run_shell_command() {
        lines.push(Line::from(vec![
            label_span("Dry-run"),
            Span::styled(dry, Style::default().fg(DIM)),
        ]));
    }
    lines.push(Line::from(vec![
        label_span("Elevation"),
        Span::styled(
            if plan.requires_elevation {
                "pkexec (single command)"
            } else {
                "not required"
            },
            Style::default().fg(TEXT),
        ),
    ]));
    if plan.pinned {
        lines.push(Line::from(vec![
            label_span("Pinned"),
            Span::styled(
                "yes — Update All skips it; this explicit update still proceeds",
                Style::default().fg(YELLOW),
            ),
        ]));
    }
    for warning in &plan.warnings {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("⚠ ", Style::default().fg(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(warning.clone(), Style::default().fg(YELLOW)),
        ]));
    }
    lines
}

fn draw_update_confirm(
    frame: &mut Frame,
    area: Rect,
    plan: &UpdatePlan,
    scroll: &mut usize,
    max_scroll: &mut usize,
) {
    let max_width = area.width.saturating_sub(2).max(1);
    let width = 88.min(max_width).max(30.min(max_width));
    let body_lines = update_plan_lines(plan);
    let body_paragraph = Paragraph::new(body_lines)
        .wrap(Wrap { trim: false })
        .block(Block::new().padding(ratatui::widgets::Padding::uniform(1)));
    let text_width = width.saturating_sub(4).max(1);
    let total_body_lines = body_paragraph.line_count(text_width);
    let footer_paragraph = Paragraph::new(vec![Line::from(vec![
        Span::styled(
            "   Enter confirm & update",
            Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
        ),
        Span::styled("   ·   Esc cancel", Style::default().fg(DIM)),
    ])])
    .wrap(Wrap { trim: false });
    let inner_width = width.saturating_sub(2).max(1);
    let total_footer_lines = footer_paragraph.line_count(inner_width);
    let max_height = area.height.saturating_sub(2).max(1);
    let height = (total_body_lines as u16)
        .saturating_add(total_footer_lines as u16)
        .saturating_add(2) // outer border
        .min(max_height)
        .max(8.min(max_height));
    let rect = centered_rect(area, width, height);
    let inner_height = height.saturating_sub(2);
    let footer_height = (total_footer_lines as u16).min(inner_height.saturating_sub(1));
    let body_height = inner_height.saturating_sub(footer_height);
    *max_scroll = total_body_lines.saturating_sub(body_height as usize);
    *scroll = (*scroll).min(*max_scroll);
    let title = scroll_modal_title(
        "Update selected application",
        *scroll,
        body_height as usize,
        total_body_lines,
    );
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let [body_area, footer_area] = Layout::vertical([
        Constraint::Length(body_height),
        Constraint::Length(footer_height),
    ])
    .areas(inner);
    frame.render_widget(body_paragraph.scroll((*scroll as u16, 0)), body_area);
    frame.render_widget(footer_paragraph, footer_area);
}

fn draw_update_all(
    frame: &mut Frame,
    area: Rect,
    plan: &UpdateAllPlan,
    scroll: &mut usize,
    max_scroll: &mut usize,
) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(
            " {} update(s) across {} provider group(s)",
            plan.update_count,
            plan.groups.len()
        ),
        Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    for group in &plan.groups {
        let scope = group
            .container
            .as_deref()
            .map(|container| format!("Distrobox container {container}"))
            .unwrap_or_else(|| group.source.label().to_string());
        lines.push(Line::from(vec![
            Span::styled(" ▸ ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("{scope} ({} app(s))", group.app_uids.len()),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(Span::styled(
            format!("   {}: {}", group.app_names.join(", "), group.shell_command()),
            Style::default().fg(TEXT),
        )));
        if let Some(dry) = group.dry_run_shell_command() {
            lines.push(Line::from(Span::styled(
                format!("   dry-run: {dry}"),
                Style::default().fg(DIM),
            )));
        }
        for warning in &group.warnings {
            lines.push(Line::from(Span::styled(
                format!("   ⚠ {warning}"),
                Style::default().fg(YELLOW),
            )));
        }
        lines.push(Line::from(""));
    }
    if !plan.skipped_pinned.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(" Skipped pinned: {}", plan.skipped_pinned.join(", ")),
            Style::default().fg(YELLOW),
        )));
    }
    for warning in &plan.warnings {
        lines.push(Line::from(Span::styled(
            format!(" ⚠ {warning}"),
            Style::default().fg(YELLOW),
        )));
    }
    if plan.groups.is_empty() {
        lines.push(Line::from(Span::styled(
            " No updates are available to apply.",
            Style::default().fg(DIM),
        )));
    }

    let max_width = area.width.saturating_sub(2).max(1);
    let width = 92.min(max_width).max(36.min(max_width));
    let body_paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(Block::new().padding(ratatui::widgets::Padding::uniform(1)));
    let text_width = width.saturating_sub(4).max(1);
    let total_body_lines = body_paragraph.line_count(text_width);
    let footer_paragraph = Paragraph::new(vec![Line::from(vec![
        Span::styled(
            "   Enter run grouped updates",
            Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "   ·   Esc cancel   ·   pinned apps are skipped",
            Style::default().fg(DIM),
        ),
    ])])
    .wrap(Wrap { trim: false });
    let inner_width = width.saturating_sub(2).max(1);
    let total_footer_lines = footer_paragraph.line_count(inner_width);
    let max_height = area.height.saturating_sub(2).max(1);
    let height = (total_body_lines as u16)
        .saturating_add(total_footer_lines as u16)
        .saturating_add(2) // outer border
        .min(max_height)
        .max(8.min(max_height));
    let rect = centered_rect(area, width, height);
    let inner_height = height.saturating_sub(2);
    let footer_height = (total_footer_lines as u16).min(inner_height.saturating_sub(1));
    let body_height = inner_height.saturating_sub(footer_height);
    *max_scroll = total_body_lines.saturating_sub(body_height as usize);
    *scroll = (*scroll).min(*max_scroll);
    let title = scroll_modal_title(
        "Update All — grouped by provider",
        *scroll,
        body_height as usize,
        total_body_lines,
    );
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let [body_area, footer_area] = Layout::vertical([
        Constraint::Length(body_height),
        Constraint::Length(footer_height),
    ])
    .areas(inner);
    frame.render_widget(body_paragraph.scroll((*scroll as u16, 0)), body_area);
    frame.render_widget(footer_paragraph, footer_area);
}

fn draw_guide(
    frame: &mut Frame,
    area: Rect,
    index: usize,
    scroll: &mut usize,
    max_scroll: &mut usize,
) {
    let total = GUIDE_STEPS.len();
    let step = &GUIDE_STEPS[index.min(total - 1)];
    let max_width = area.width.saturating_sub(2).max(1);
    let width = 86.min(max_width).max(36.min(max_width));
    let max_height = area.height.saturating_sub(2).max(1);
    let mut lines: Vec<Line> = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  {}", step.title),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("  {}", step.summary),
            Style::default().fg(TEXT),
        )),
        Line::from(""),
    ];
    for detail in step.details {
        lines.push(Line::from(vec![
            Span::styled("  • ", Style::default().fg(ACCENT)),
            Span::styled((*detail).to_string(), Style::default().fg(TEXT)),
        ]));
        lines.push(Line::from(""));
    }
    // Card progress dots.
    let dots: Vec<Span> = (0..total)
        .map(|i| {
            if i == index {
                Span::styled("● ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
            } else {
                Span::styled("○ ", Style::default().fg(DIM))
            }
        })
        .collect();
    lines.push(Line::from({
        let mut spans = vec![Span::raw("  ")];
        spans.extend(dots);
        spans
    }));
    let paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(Block::new().padding(ratatui::widgets::Padding::uniform(1)));
    let content_width = width.saturating_sub(4).max(1);
    let total_lines = paragraph.line_count(content_width);
    let next_label = if index + 1 >= total {
        "Enter finish"
    } else {
        "Enter/→ next"
    };
    let footer_paragraph = Paragraph::new(vec![
        Line::from(vec![
            Span::styled(
                format!("   {next_label}"),
                Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "   ·   ← back   ·   Esc skip & close",
                Style::default().fg(DIM),
            ),
        ]),
        Line::from(Span::styled(
            "   Reopen this Quick Guide anytime with ?",
            Style::default().fg(DIM),
        )),
    ])
    .wrap(Wrap { trim: false });
    let inner_width = width.saturating_sub(2).max(1);
    let total_footer_lines = footer_paragraph.line_count(inner_width);
    let desired = (total_lines as u16)
        .saturating_add(total_footer_lines as u16)
        .saturating_add(2);
    let height = desired
        .max(10.min(max_height))
        .min(max_height);
    let rect = centered_rect(area, width, height);
    let inner_height = height.saturating_sub(2);
    let footer_height = (total_footer_lines as u16).min(inner_height);
    let body_height = inner_height.saturating_sub(footer_height);
    *max_scroll = total_lines.saturating_sub(body_height as usize);
    *scroll = (*scroll).min(*max_scroll);
    let title = scroll_modal_title(
        &format!("Quick Guide · card {}/{}", index + 1, total),
        *scroll,
        body_height as usize,
        total_lines,
    );
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let [body_area, footer_area] = Layout::vertical([
        Constraint::Length(body_height),
        Constraint::Length(footer_height),
    ])
    .areas(inner);
    frame.render_widget(paragraph.scroll((*scroll as u16, 0)), body_area);
    frame.render_widget(footer_paragraph, footer_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use almari::model::{UninstallImpact, UpdateInfo};

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    fn lines_text(lines: &[Line<'_>]) -> String {
        lines.iter().map(line_text).collect::<Vec<_>>().join("\n")
    }

    fn sample_app() -> InstalledApp {
        let mut app = InstalledApp::new(SourceKind::Flatpak, "org.example.App", "Example App")
            .with_app_type(AppType::Gui)
            .with_version("1.0.0")
            .with_size("42.0 MB")
            .with_install_date("2026-01-02")
            .with_uninstall(vec![
                "flatpak".to_string(),
                "uninstall".to_string(),
                "-y".to_string(),
                "org.example.App".to_string(),
            ]);
        app.update_info = Some(UpdateInfo {
            current_version: "1.0.0".to_string(),
            available_version: "1.1.0".to_string(),
            update_cmd: vec![
                "flatpak".to_string(),
                "update".to_string(),
                "-y".to_string(),
                "org.example.App".to_string(),
            ],
            dry_run_cmd: None,
            requires_elevation: false,
            is_userspace: true,
        });
        app
    }

    #[test]
    fn chip_filters_cover_updates_pinned_and_broken() {
        let mut app = sample_app();
        assert!(Chip::Updates.matches(&app, &[]));
        assert!(!Chip::Pinned.matches(&app, &[]));
        assert!(Chip::Pinned.matches(&app, &[app.uid.clone()]));
        assert!(!Chip::Broken.matches(&app, &[]));

        app.is_broken = true;
        app.broken_reason = Some("Broken symlink".to_string());
        assert!(Chip::Broken.matches(&app, &[]));

        let mut hidden = InstalledApp::new(SourceKind::Dnf, "libfoo", "libfoo");
        hidden.is_other = true;
        hidden.update_info = app.update_info.clone();
        assert!(!Chip::Updates.matches(&hidden, &[]));
        assert!(Chip::Other.matches(&hidden, &[]));
        assert!(!Chip::Broken.matches(&hidden, &[]));
        hidden.is_broken = true;
        assert!(Chip::Broken.matches(&hidden, &[]));
    }

    #[test]
    fn sort_cycle_matches_name_size_date_source() {
        let mut key = SortKey::Name;
        let mut seen = vec![key];
        for _ in 0..4 {
            key = key.next();
            seen.push(key);
        }
        assert_eq!(
            seen,
            vec![
                SortKey::Name,
                SortKey::Size,
                SortKey::Date,
                SortKey::Source,
                SortKey::Name
            ]
        );
    }

    #[test]
    fn detail_lines_show_v020_metadata_and_update() {
        let mut app = sample_app();
        app.distrobox_container = Some("demo-box".to_string());
        app.broken_reason = Some("Target executable not found: /opt/missing".to_string());
        app.is_broken = true;
        let temp = std::env::temp_dir().join(format!("almari-tui-test-{}", std::process::id()));
        std::fs::create_dir_all(&temp).unwrap();
        app.data_paths.push(temp.clone());

        let text = lines_text(&detail_lines(&app, true));
        assert!(text.contains("Install date"));
        assert!(text.contains("2026-01-02"));
        assert!(text.contains("Distrobox · demo-box"));
        assert!(text.contains("↑ 1.0.0 → 1.1.0"));
        assert!(text.contains("flatpak update -y org.example.App"));
        assert!(text.contains("Pinned"));
        assert!(text.contains("Target executable not found: /opt/missing"));
        assert!(text.contains(&temp.display().to_string()));
        assert!(text.contains("42.0 MB"));
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn update_plan_lines_include_command_and_arch_warning() {
        let app = InstalledApp::new(SourceKind::Pacman, "firefox", "Firefox")
            .with_version("133.0-1");
        let mut app = app;
        app.update_info = Some(UpdateInfo {
            current_version: "133.0-1".to_string(),
            available_version: "134.0-1".to_string(),
            update_cmd: vec![
                "pkexec".to_string(),
                "pacman".to_string(),
                "-S".to_string(),
                "--needed".to_string(),
                "--noconfirm".to_string(),
                "firefox".to_string(),
            ],
            dry_run_cmd: None,
            requires_elevation: true,
            is_userspace: false,
        });
        let config = AlmariConfig::default();
        let plan = build_update_plan(&app, &config);
        assert!(plan.can_update);
        let text = lines_text(&update_plan_lines(&plan));
        assert!(text.contains("133.0-1 → 134.0-1"));
        assert!(text.contains("pkexec pacman -S --needed --noconfirm firefox"));
        assert!(text.contains("partial upgrades"));
        assert!(text.contains("Update All (`pacman -Syu`)"));
    }

    #[test]
    fn pick_data_path_prefers_existing_paths() {
        let temp = std::env::temp_dir().join(format!(
            "almari-tui-data-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let mut app = InstalledApp::new(SourceKind::LocalBin, "unique-test-app", "Unique Test App");
        app.data_paths.push(temp.clone());
        assert_eq!(pick_data_path(&app), Some(temp.clone()));
        let missing = InstalledApp::new(SourceKind::Dnf, "almari-no-such-pkg-xyz", "Nope");
        assert_eq!(pick_data_path(&missing), None);
        let _ = std::fs::remove_dir_all(&temp);
    }

    fn test_state() -> AppState {
        let (tx, rx) = mpsc::channel();
        let mut apps = vec![sample_app()];
        let mut broken = InstalledApp::new(SourceKind::DesktopOnly, "old.desktop", "Old Launcher")
            .with_app_type(AppType::Gui)
            .with_desktop_file("/tmp/old.desktop");
        broken.is_broken = true;
        broken.broken_reason = Some("Target executable not found".to_string());
        apps.push(broken);
        let appimage = InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo Portable")
            .with_app_type(AppType::Gui)
            .with_version("2.0")
            .with_size("48.2 MiB")
            .with_description("Portable single-file app")
            .with_exec_path("/home/user/AppImages/Demo.AppImage");
        apps.push(appimage);
        let mut state = AppState {
            apps,
            meta: Some(InventoryMeta {
                total: 3,
                duration_ms: 12,
                providers_available: 2,
            }),
            loading: false,
            scan_id: 1,
            chip: Chip::All,
            search: String::new(),
            editing_search: false,
            selected: 0,
            selected_uid: None,
            sidebar_sel: 0,
            source_filter: None,
            inspect_open: false,
            list_offset: 0,
            inspector_scroll: 0,
            inspector_max_scroll: 0,
            terminal_width: 140,
            pane_areas: PaneAreas::default(),
            click_sidebar_rows: Vec::new(),
            click_list_rows: Vec::new(),
            modal: Modal::None,
            modal_scroll: 0,
            modal_max_scroll: 0,
            status: None,
            tick: 0,
            tx,
            rx,
            config: AlmariConfig::default(),
            persisted: AlmariState::default(),
            sort: SortKey::Name,
            banner: BannerState {
                whats_new: false,
                self_update: None,
            },
            updates_checking: false,
            update_report: None,
            self_update_checked: false,
            pending_auto_update: None,
            skip_auto_check_once: true,
        };
        let filtered = state.filtered_indices();
        state.sync_selection(&filtered);
        state
    }

    fn render_to_text(state: &mut AppState, width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, state)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for (index, cell) in buffer.content().iter().enumerate() {
            if index > 0 && index % width as usize == 0 {
                out.push('\n');
            }
            out.push_str(cell.symbol());
        }
        out
    }

    #[test]
    fn renders_wide_layout_140x40_with_three_panes() {
        let mut state = test_state();
        let text = render_to_text(&mut state, 140, 40);
        assert!(text.contains("Almari v0.3.0"), "top bar missing version");
        assert!(text.contains("Filters"), "sidebar missing");
        assert!(text.contains("Applications"), "list missing");
        assert!(text.contains("Inspector"), "inspector missing");
        assert!(text.contains("CATEGORIES"));
        assert!(text.contains("SOURCES"));
        assert!(text.contains("AppImage"), "AppImage should appear as a source");
        assert!(text.contains("Tab/←→"), "filter navigation hint expected");
        assert!(text.contains("Update All"));
        assert!(text.contains("╭"), "rounded borders expected");
        assert!(text.contains("╮"), "rounded borders expected");
        assert!(text.contains("● 1 update"), "updates pill expected");
        assert!(text.contains("48.2 MiB"), "size should be visible:\n{text}");
        // The list keeps the coloured version column (updates show ↑ + new version).
        assert!(text.contains("↑ 1.1.0"), "update version should be listed:\n{text}");
        assert!(!text.contains("[Flatpak]"), "old filled badges must be gone:\n{text}");
    }

    #[test]
    fn renders_narrow_layout_80x24_and_toggles_inspector_modal() {
        let mut state = test_state();
        state.terminal_width = 80;
        let text = render_to_text(&mut state, 80, 24);
        assert!(text.contains("Almari v0.3.0"));
        assert!(text.contains("Applications"));
        assert!(!text.contains("Inspector"), "inspector collapses below 100 cols");
        assert!(text.contains("Search applications"), "search bar always visible");

        // Enter opens the inspector as a modal on narrow terminals.
        let action = handle_main_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(action.is_none());
        assert!(state.inspect_open);
        let modal = render_to_text(&mut state, 80, 24);
        assert!(modal.contains("Details · Esc to close"));
        // Esc closes it again.
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!state.inspect_open);
    }

    #[test]
    fn renders_modals_and_contextual_footer_without_panicking() {
        let mut state = test_state();
        state.modal = Modal::Message {
            title: "Help".to_string(),
            body: HELP_TEXT.to_string(),
        };
        assert!(render_to_text(&mut state, 140, 40).contains("Help"));
        assert!(render_to_text(&mut state, 80, 24).contains("Help"));

        state.modal = Modal::Guide { index: 0 };
        assert!(render_to_text(&mut state, 140, 40).contains("Quick Guide"));
        render_to_text(&mut state, 80, 24);

        let app = sample_app();
        let plan = build_update_plan(&app, &AlmariConfig::default());
        state.modal = Modal::UpdateConfirm { plan };
        let text = render_to_text(&mut state, 140, 40);
        assert!(text.contains("Update selected application"));
        assert!(render_to_text(&mut state, 80, 24).contains("Update selected application"));

        let all = build_update_all_plan(&state.apps, &state.config.pinned_uids);
        state.modal = Modal::UpdateAll { plan: all };
        render_to_text(&mut state, 140, 40);
        render_to_text(&mut state, 80, 24);

        state.modal = Modal::None;
        assert!(footer_hints(&state).iter().any(|(key, _)| *key == "Tab"));
        state.editing_search = true;
        assert!(footer_hints(&state)
            .iter()
            .any(|(key, label)| *key == "Esc" && *label == "Done"));
    }

    #[test]
    fn tab_cycles_filters_sources_and_enter_opens_details_modal() {
        let mut state = test_state();
        state.terminal_width = 140;
        // Tab from the default "All" applies the next category immediately.
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(state.chip, Chip::Gui);
        assert_eq!(state.sidebar_sel, 1);
        // Shift+Tab returns to All.
        handle_main_key(&mut state, KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE));
        assert_eq!(state.chip, Chip::All);
        assert_eq!(state.sidebar_sel, 0);

        // Cycling continues from the categories into the source entries.
        let items = state.sidebar_items();
        let appimage_index = items
            .iter()
            .position(|item| matches!(item, SidebarItem::Source(SourceKind::AppImage)))
            .expect("AppImage source should be listed in the sidebar");
        // Move to the entry just before AppImage (the last category), then Right.
        state.sidebar_sel = appimage_index - 1;
        state.apply_sidebar_item(appimage_index - 1);
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(state.sidebar_sel, appimage_index);
        assert_eq!(state.source_filter, Some(SourceKind::AppImage));
        assert_eq!(state.chip, Chip::All);
        let filtered = state.filtered_indices();
        assert_eq!(filtered.len(), 1);
        assert_eq!(state.apps[filtered[0]].name, "Demo Portable");
        let text = render_to_text(&mut state, 140, 40);
        assert!(text.contains("Almari v0.3.0  · AppImage") || text.contains("· AppImage"),
            "top bar should show the source filter:\n{text}");

        // Arrows always move the list, even right after filtering.
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(state.selected, 0);

        // Enter opens the scrollable Details modal and Esc closes it.
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(state.inspect_open);
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!state.inspect_open);
    }

    #[test]
    fn sidebar_overflow_shows_more_hint() {
        let mut state = test_state();
        state.terminal_width = 100;
        // At 20 rows the 12 categories + 2 headers + 3 sources overflow the sidebar.
        let text = render_to_text(&mut state, 100, 20);
        assert!(
            text.contains("▼ more · Tab"),
            "overflow hint missing:\n{text}"
        );
    }

    #[test]
    fn mouse_clicks_select_rows_and_wheel_scrolls_inspector() {
        let mut state = test_state();
        state.terminal_width = 140;
        render_to_text(&mut state, 140, 20);
        let areas = state.pane_areas;

        // Click the second visible app row in the list.
        handle_mouse(
            &mut state,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: areas.list.x + 1,
                row: areas.list.y + 1,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(state.selected, 1);
        assert_eq!(state.apps[state.filtered_indices()[1]].name, "Old Launcher");

        // Wheel down over the inspector scrolls its overflowing content.
        assert!(state.inspector_max_scroll > 0, "inspector should overflow at 20 rows");
        handle_mouse(
            &mut state,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: areas.inspector.x + 1,
                row: areas.inspector.y + 1,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(state.inspector_scroll > 0);

        // Clicking a sidebar row selects that filter (row 0 = CATEGORIES header,
        // row 1 = All, row 2 = GUI).
        handle_mouse(
            &mut state,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: areas.sidebar.x + 1,
                row: areas.sidebar.y + 2,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(state.chip, Chip::Gui);
    }

    fn sample_uninstall_plan(
        app: &InstalledApp,
        dry_run_output: String,
        leftover_data_paths: Vec<PathBuf>,
    ) -> UninstallPlan {
        let argv = if app.uninstall_cmd.is_empty() {
            vec![
                "flatpak".to_string(),
                "uninstall".to_string(),
                "-y".to_string(),
                app.id.clone(),
            ]
        } else {
            app.uninstall_cmd.clone()
        };
        UninstallPlan {
            uid: app.uid.clone(),
            name: app.name.clone(),
            id: app.id.clone(),
            source: app.primary_source(),
            argv: argv.clone(),
            dry_run_argv: Some(argv.clone()),
            dry_run_succeeded: true,
            dry_run_exit_code: Some(1),
            dry_run_output,
            would_remove: vec![app.id.clone()],
            additional_package_count: 0,
            preview_available: true,
            warnings: Vec::new(),
            protected: false,
            protected_reason: None,
            typed_confirmation: None,
            can_uninstall: true,
            blocked_reason: None,
            impact: UninstallImpact {
                target_uid: app.uid.clone(),
                command: argv,
                additional_packages_removed: Vec::new(),
                leftover_data_paths,
                warnings: Vec::new(),
                requires_typed_confirmation: false,
            },
        }
    }

    #[test]
    fn provider_cell_is_primary_provider_only() {
        let mut app = sample_app();
        app.sources = vec![SourceKind::Dnf, SourceKind::Flatpak];
        assert_eq!(source_cell_text(&app), "DNF");
        assert!(!source_cell_text(&app).contains('+'));
        let desktop = InstalledApp::new(SourceKind::DesktopOnly, "foo.desktop", "Foo");
        assert_eq!(source_cell_text(&desktop), "Desktop");
        let local = InstalledApp::new(SourceKind::LocalBin, "foo", "Foo");
        assert_eq!(source_cell_text(&local), "Local bin");
        let appimage = InstalledApp::new(SourceKind::AppImage, "foo.AppImage", "Foo");
        assert_eq!(source_cell_text(&appimage), "AppImage");
    }

    #[test]
    fn list_layout_never_overflows_or_drops_columns_unexpectedly() {
        let mut apps = Vec::new();
        for i in 0..40 {
            let source = match i % 4 {
                0 => SourceKind::Dnf,
                1 => SourceKind::Flatpak,
                2 => SourceKind::DesktopOnly,
                _ => SourceKind::Distrobox,
            };
            let long = "very-long-application-name-".repeat(if i % 5 == 0 { 3 } else { 1 });
            let mut app =
                InstalledApp::new(source, format!("pkg-{i}"), format!("{long}{i}"));
            app.description =
                Some("A description that is long enough to wrap around the columns".to_string());
            app.version = Some(if i % 3 == 0 {
                "1.2.3.4.5.6.7.8.9-beta".to_string()
            } else {
                "1.0".to_string()
            });
            app.size = if i % 2 == 0 {
                Some("123.4 MiB".to_string())
            } else {
                None
            };
            apps.push(app);
        }
        let filtered: Vec<usize> = (0..apps.len()).collect();
        let pinned = vec![apps[0].uid.clone()];
        for width in 3..=220usize {
            let layout = plan_list_layout(&apps, &filtered, &pinned, width);
            let mut used = 2 + layout.name_w;
            if layout.desc_w >= 10 {
                used += 2 + layout.desc_w;
            }
            if layout.src_w > 0 {
                used += 2 + layout.src_w;
            }
            if layout.ver_w > 0 {
                used += 2 + layout.ver_w;
            }
            if layout.size_w > 0 {
                used += 2 + layout.size_w;
            }
            assert!(
                used <= width,
                "layout overflows at width {width}: used={used} layout={layout:?}"
            );
            assert!(layout.name_w >= 1);
        }
        let wide = plan_list_layout(&apps, &filtered, &pinned, 200);
        assert!(
            wide.desc_w >= 10,
            "description column missing at 200 cols: {wide:?}"
        );
        assert!(wide.size_w > 0, "size column missing at 200 cols: {wide:?}");
        let narrow = plan_list_layout(&apps, &filtered, &pinned, 30);
        assert!(narrow.name_w >= 8, "name squeezed at 30 cols: {narrow:?}");
    }

    #[test]
    fn rendered_list_columns_align_across_rows_at_multiple_widths() {
        let mut state = test_state();
        state.apps = (0..30)
            .map(|i| {
                let source = match i % 5 {
                    0 => SourceKind::Dnf,
                    1 => SourceKind::Flatpak,
                    2 => SourceKind::AppImage,
                    3 => SourceKind::DesktopOnly,
                    _ => SourceKind::LocalBin,
                };
                let name = format!(
                    "{}-{i}",
                    "application".repeat(if i % 3 == 0 { 7 } else { 1 })
                );
                let mut app = InstalledApp::new(source, format!("pkg{i}"), name);
                app.version = Some(format!("1.{i}"));
                app.description = Some("Some description text that is available for rows".to_string());
                app
            })
            .collect();
        state.meta = Some(InventoryMeta {
            total: 30,
            duration_ms: 5,
            providers_available: 5,
        });
        let filtered = state.filtered_indices();
        state.sync_selection(&filtered);
        for (w, h) in [(80u16, 24u16), (120, 35), (200, 50)] {
            let text = render_to_text(&mut state, w, h);
            let lines: Vec<&str> = text.lines().collect();
            let area = state.pane_areas.list;
            let mut positions = Vec::new();
            for row in area.y..area.y + area.height {
                let cells: Vec<char> = lines[row as usize].chars().collect();
                let start = area.x as usize;
                let end = (area.x + area.width) as usize;
                if end > cells.len() || start >= end {
                    continue;
                }
                let slice: String = cells[start..end].iter().collect();
                if let Some(pos) = slice.find("DNF") {
                    positions.push(slice[..pos].chars().count());
                }
            }
            assert!(
                positions.len() >= 4,
                "expected several DNF rows at {w}x{h}, got {positions:?}\n{text}"
            );
            assert!(
                positions.windows(2).all(|pair| pair[0] == pair[1]),
                "provider column shifted at {w}x{h}: {positions:?}\n{text}"
            );
        }
    }

    #[test]
    fn renders_wide_unicode_names_and_descriptions_without_panicking() {
        let mut state = test_state();
        let mut app = InstalledApp::new(
            SourceKind::Flatpak,
            "com.example.宽字符",
            "应用🚀管理器测试名称很长很长",
        )
        .with_version("版本１２３")
        .with_size("１２.３ MB")
        .with_description("这是一个很长的描述，用于测试终端宽字符换行和对齐是否正常。");
        app.sources = vec![SourceKind::Flatpak];
        state.apps = vec![app];
        state.meta = Some(InventoryMeta {
            total: 1,
            duration_ms: 1,
            providers_available: 1,
        });
        for (w, h) in [(40u16, 15u16), (60, 20), (80, 24), (140, 40), (200, 50)] {
            let text = render_to_text(&mut state, w, h);
            assert!(text.contains("Applications"), "missing list at {w}x{h}");
        }
        state.inspect_open = true;
        let _ = render_to_text(&mut state, 60, 20);
    }

    #[test]
    fn help_modal_scrolls_to_reveal_clipped_text_and_resets() {
        let mut state = test_state();
        state.terminal_width = 60;
        handle_main_key(&mut state, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        let top = render_to_text(&mut state, 60, 20);
        assert!(top.contains("Help & shortcuts"));
        assert!(top.contains("Navigation"));
        assert!(
            !top.contains("escalated via pkexec"),
            "end of help should be below the fold:\n{top}"
        );
        assert!(state.modal_max_scroll > 0, "help should be scrollable");
        handle_key(&mut state, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        let bottom = render_to_text(&mut state, 60, 20);
        assert!(
            bottom.contains("escalated via pkexec"),
            "End should reveal the help tail:\n{bottom}"
        );
        handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(state.modal, Modal::None));
        handle_main_key(&mut state, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert_eq!(state.modal_scroll, 0);
        assert!(render_to_text(&mut state, 60, 20).contains("Navigation"));
    }

    #[test]
    fn guide_modal_scrolls_long_cards() {
        let mut state = test_state();
        state.terminal_width = 60;
        handle_main_key(&mut state, KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        let top = render_to_text(&mut state, 60, 20);
        assert!(top.contains("Quick Guide · card 1/4"));
        assert!(
            !top.contains("Source and type badges"),
            "later bullet should be below the fold:\n{top}"
        );
        assert!(state.modal_max_scroll > 0);
        handle_key(&mut state, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        let bottom = render_to_text(&mut state, 60, 20);
        assert!(
            bottom.contains("Source and type badges"),
            "scrolling should reveal later guide content:\n{bottom}"
        );
    }

    #[test]
    fn uninstall_preview_shows_more_output_and_scrolls() {
        let app = sample_app();
        let output = (1..=40)
            .map(|i| format!("Transaction line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let plan = sample_uninstall_plan(
            &app,
            output,
            vec![PathBuf::from("/home/user/.config/example")],
        );
        let lines = preview_lines(&app, &plan);
        let text = lines_text(&lines);
        for i in [1, 6, 10, 32] {
            assert!(
                text.contains(&format!("Transaction line {i}")),
                "dry-run line {i} missing:\n{text}"
            );
        }
        assert!(text.contains("8 more dry-run output line(s) not shown"));

        let mut state = test_state();
        state.modal = Modal::Preview {
            app,
            plan,
            typed: String::new(),
            error: None,
            purge_data: false,
        };
        let top = render_to_text(&mut state, 60, 20);
        assert!(top.contains("Uninstall preview"));
        assert!(top.contains("Also remove user data/config"));
        assert!(
            top.contains("Trash") && !top.contains("to Trash)"),
            "wrapped preview footer should stay on one line:\n{top}"
        );
        assert!(state.modal_max_scroll > 0);
        handle_key(&mut state, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        let bottom = render_to_text(&mut state, 60, 20);
        assert!(
            bottom.contains("After removal") && bottom.contains("verify."),
            "End should reveal the preview tail:\n{bottom}"
        );
        assert!(matches!(state.modal, Modal::Preview { .. }));
    }

    #[test]
    fn footer_keeps_all_hints_and_top_bar_updates_pill_at_narrow_widths() {
        let mut state = test_state();
        for (w, h) in [(60u16, 20u16), (80, 24), (100, 30)] {
            let text = render_to_text(&mut state, w, h);
            let footer: String = text
                .lines()
                .rev()
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                footer.contains("Uninstall") && footer.contains("Help") && footer.contains("Quit"),
                "footer hints missing at {w}x{h}:\n{footer}"
            );
            let top = text.lines().next().unwrap_or_default();
            assert!(
                top.contains("1 update"),
                "updates pill missing at {w}x{h}: {top}"
            );
            assert!(!text.contains(" +1"), "legacy +1 suffix rendered at {w}x{h}");
            assert!(
                !text.contains("…  …"),
                "double ellipsis placeholder rendered at {w}x{h}"
            );
        }
    }

    #[test]
    fn banner_truncates_message_but_keeps_dismiss_hint() {
        let mut state = test_state();
        state.banner.whats_new = true;
        let text = render_to_text(&mut state, 60, 20);
        let line = text
            .lines()
            .find(|line| line.contains("Almari updated"))
            .expect("banner line missing");
        assert!(line.contains('…'), "banner message should be truncated:\n{line}");
        assert!(
            line.contains("Esc dismiss · W What's New"),
            "banner dismiss hint missing:\n{line}"
        );
    }

    #[test]
    fn update_all_modal_wraps_and_scrolls_long_groups() {
        let mut state = test_state();
        state.apps = (0..12)
            .map(|i| {
                let mut app = sample_app();
                app.uid = format!("flatpak:org.example.App{i}");
                app.id = format!("org.example.App{i}");
                app.name = format!("Example Application Number {i}");
                app
            })
            .collect();
        let plan = build_update_all_plan(&state.apps, &state.config.pinned_uids);
        state.modal = Modal::UpdateAll { plan };
        let top = render_to_text(&mut state, 60, 20);
        assert!(top.contains("Update All"));
        assert!(top.contains("Enter run grouped updates"));
        assert!(top.contains("Esc cancel"));
        assert!(state.modal_max_scroll > 0, "long Update All plan should scroll:\n{top}");
        handle_key(&mut state, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        let _ = render_to_text(&mut state, 60, 20);
        assert_eq!(state.modal_scroll, state.modal_max_scroll);
    }

    #[test]
    fn tiny_terminals_render_every_modal_without_panicking() {
        let mut state = test_state();
        let app = sample_app();
        let plan = sample_uninstall_plan(&app, "line\n".repeat(30), vec![]);
        let update_plan = build_update_plan(&app, &state.config);
        let all_plan = build_update_all_plan(&state.apps, &state.config.pinned_uids);
        let modals = vec![
            Modal::None,
            Modal::Message {
                title: "Help".to_string(),
                body: HELP_TEXT.to_string(),
            },
            Modal::Guide { index: 0 },
            Modal::Preview {
                app: app.clone(),
                plan,
                typed: String::new(),
                error: None,
                purge_data: false,
            },
            Modal::UpdateConfirm { plan: update_plan },
            Modal::UpdateAll { plan: all_plan },
        ];
        for modal in modals {
            state.modal = modal;
            for (w, h) in [(20u16, 8u16), (30, 10), (40, 15), (60, 20)] {
                let _ = render_to_text(&mut state, w, h);
            }
        }
        state.modal = Modal::None;
        state.inspect_open = true;
        for (w, h) in [(20u16, 8u16), (30, 10), (40, 15), (60, 20)] {
            let _ = render_to_text(&mut state, w, h);
        }
    }

    #[test]
    fn source_colors_match_gui_assignment_and_palette() {
        // Same source-to-tone assignment the GUI uses via SourceKind::tone().
        assert_eq!(
            source_color(SourceKind::Dnf),
            source_color(SourceKind::Flatpak)
        );
        assert_eq!(
            source_color(SourceKind::Snap),
            source_color(SourceKind::AppImage)
        );
        assert_eq!(
            source_color(SourceKind::AppImage),
            source_color(SourceKind::Cargo)
        );
        assert_eq!(
            source_color(SourceKind::Distrobox),
            source_color(SourceKind::Nix)
        );
        assert_eq!(
            source_color(SourceKind::Pipx),
            source_color(SourceKind::Zypper)
        );
        assert_eq!(source_color(SourceKind::Npm), source_color(SourceKind::Apt));
        assert_eq!(
            source_color(SourceKind::Mise),
            source_color(SourceKind::Nix)
        );
        assert_eq!(
            source_color(SourceKind::LocalBin),
            source_color(SourceKind::DesktopOnly)
        );
        // GUI dark-theme badge text values (crates/gui/src/style.rs).
        assert_eq!(source_color(SourceKind::Apt), Color::Rgb(255, 143, 135));
        assert_eq!(
            source_color(SourceKind::Homebrew),
            Color::Rgb(248, 228, 92)
        );
        assert_eq!(source_color(SourceKind::Apk), Color::Rgb(139, 224, 238));
        // Updates use the GUI's orange update-badge color, not a new green.
        assert_eq!(ORANGE, Color::Rgb(255, 190, 111));
    }
}
