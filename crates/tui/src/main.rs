//! `almari-tui` — interactive terminal dashboard for the Almari application
//! inventory.
//!
//! Features:
//! * live fuzzy search (`/`),
//! * filter chips (`Tab` / `←` `→` / `1`–`9`),
//! * a detail inspector for the selected application,
//! * dry-run-first uninstallation (`u`) with a confirmation modal and typed
//!   confirmation for protected system packages.
//!
//! When the uninstall command runs (which may invoke `pkexec` and a polkit
//! prompt), the TUI restores the terminal first so authentication happens on
//! a normal screen, then re-enters the dashboard and rescans.

use almari::exec::SystemRunner;
use almari::filter::{dev_sources, fuzzy_score_app, matches_type_filter, native_sources};
use almari::model::{
    shell_join, AppType, InstalledApp, SourceKind, UninstallPlan, UninstallResult,
};
use almari::uninstall::{build_uninstall_plan, execute_uninstall};
use almari::scan_all;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Cell, Clear, Paragraph, Row, Table, TableState, Tabs, Wrap,
};
use ratatui::{DefaultTerminal, Frame};
use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

const ACCENT: Color = Color::Rgb(120, 170, 255);
const DIM: Color = Color::Rgb(130, 134, 150);
const TEXT: Color = Color::Rgb(232, 234, 240);
const BG_SELECTED: Color = Color::Rgb(44, 62, 92);
const BG_SEARCH: Color = Color::Rgb(34, 38, 50);
const BG_MODAL: Color = Color::Rgb(24, 26, 34);
const YELLOW: Color = Color::Rgb(240, 196, 90);
const RED: Color = Color::Rgb(240, 110, 110);
const GREEN: Color = Color::Rgb(130, 210, 140);
const ORANGE: Color = Color::Rgb(240, 160, 90);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn spinner(tick: usize) -> &'static str {
    SPINNER[tick % SPINNER.len()]
}

fn source_color(source: SourceKind) -> Color {
    match source {
        SourceKind::Dnf => Color::Rgb(96, 150, 235),
        SourceKind::Apt => Color::Rgb(235, 110, 95),
        SourceKind::Pacman => Color::Rgb(80, 190, 210),
        SourceKind::Zypper => Color::Rgb(120, 205, 125),
        SourceKind::Apk => Color::Rgb(90, 200, 175),
        SourceKind::Nix => Color::Rgb(140, 160, 245),
        SourceKind::Flatpak => Color::Rgb(95, 175, 250),
        SourceKind::Snap => Color::Rgb(180, 130, 245),
        SourceKind::AppImage => Color::Rgb(110, 210, 150),
        SourceKind::Distrobox => Color::Rgb(250, 170, 70),
        SourceKind::Cargo => Color::Rgb(240, 150, 95),
        SourceKind::Pipx => Color::Rgb(95, 205, 190),
        SourceKind::Npm => Color::Rgb(240, 105, 105),
        SourceKind::Homebrew => Color::Rgb(225, 185, 95),
        SourceKind::LocalBin => Color::Rgb(175, 175, 190),
        SourceKind::DesktopOnly => Color::Rgb(145, 150, 190),
    }
}

fn app_type_color(app_type: AppType) -> Color {
    match app_type {
        AppType::Gui => Color::Rgb(150, 195, 255),
        AppType::Cli => Color::Rgb(160, 220, 170),
        AppType::Container => ORANGE,
        AppType::Hybrid => Color::Rgb(220, 180, 250),
    }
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
}

const CHIPS: [Chip; 9] = [
    Chip::All,
    Chip::Gui,
    Chip::Cli,
    Chip::Hybrid,
    Chip::Flatpak,
    Chip::Native,
    Chip::Dev,
    Chip::Distrobox,
    Chip::Other,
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
        }
    }

    fn matches(self, app: &InstalledApp) -> bool {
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
        }
    }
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

enum BgMsg {
    Scanned {
        scan_id: u64,
        result: Result<almari::ScanReport, String>,
    },
    Planned {
        uid: String,
        result: Result<UninstallPlan, String>,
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
    table_state: TableState,
    modal: Modal,
    status: Option<Status>,
    tick: usize,
    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
}

impl AppState {
    fn new(tx: Sender<BgMsg>, rx: Receiver<BgMsg>, status: Option<Status>) -> Self {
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
            table_state: TableState::default(),
            modal: Modal::None,
            status,
            tick: 0,
            tx,
            rx,
        }
    }

    /// Indices into `apps` that pass the active chip and fuzzy search, ranked.
    fn filtered_indices(&self) -> Vec<usize> {
        let query = self.search.trim();
        let mut matches: Vec<(Option<i32>, usize)> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| self.chip.matches(app))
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
        self.table_state = TableState::default();
    }

    fn move_selection(&mut self, delta: isize, filtered: &[usize]) {
        if filtered.is_empty() {
            return;
        }
        let last = filtered.len() as isize - 1;
        let next = (self.selected as isize + delta).clamp(0, last) as usize;
        self.selected = next;
        self.selected_uid = Some(self.apps[filtered[next]].uid.clone());
    }

    fn set_selection(&mut self, position: usize, filtered: &[usize]) {
        if filtered.is_empty() {
            return;
        }
        let position = position.min(filtered.len() - 1);
        self.selected = position;
        self.selected_uid = Some(self.apps[filtered[position]].uid.clone());
    }

    fn selected_app(&self, filtered: &[usize]) -> Option<&InstalledApp> {
        filtered.get(self.selected).map(|index| &self.apps[*index])
    }
}

enum Action {
    Quit,
    Uninstall(PendingUninstall),
}

struct PendingUninstall {
    app: InstalledApp,
    plan: UninstallPlan,
    typed: Option<String>,
}

// ---------------------------------------------------------------------------
// Background work
// ---------------------------------------------------------------------------

fn spawn_scan(state: &mut AppState) {
    state.scan_id += 1;
    state.scan_id = state.scan_id.max(1);
    let scan_id = state.scan_id;
    state.loading = true;
    let tx = state.tx.clone();
    thread::spawn(move || {
        let result = std::panic::catch_unwind(scan_all)
            .map_err(|_| "inventory scan thread panicked".to_string());
        let _ = tx.send(BgMsg::Scanned { scan_id, result });
    });
}

fn spawn_plan(state: &mut AppState, app: InstalledApp) {
    let uid = app.uid.clone();
    state.modal = Modal::Planning { app: app.clone() };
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
                        state.apps = apps;
                        state.selected = state.selected.min(state.apps.len().saturating_sub(1));
                    }
                    Err(error) => {
                        state.status = Some(Status::error(format!("Scan failed: {error}")));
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
                        state.modal = Modal::Preview {
                            app,
                            plan,
                            typed: String::new(),
                            error: None,
                        };
                    }
                    Err(message) => {
                        state.modal = Modal::Message {
                            title: "Dry-run failed".to_string(),
                            body: format!(
                                "Could not build an uninstall preview for {} ({}):\n\n{}",
                                app.name, app.id, message
                            ),
                        };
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

    loop {
        let (tx, rx) = mpsc::channel::<BgMsg>();
        let mut state = AppState::new(tx, rx, resume_status.take());

        let exit = {
            let mut terminal = ratatui::init();
            let result = run_ui(&mut terminal, &mut state);
            ratatui::restore();
            result?
        };

        match exit {
            Action::Quit => return Ok(()),
            Action::Uninstall(pending) => {
                resume_status = Some(perform_uninstall(pending));
            }
        }
    }
}

/// Runs with the terminal restored so `pkexec`/polkit can prompt normally.
fn perform_uninstall(pending: PendingUninstall) -> Status {
    let PendingUninstall { app, plan, typed } = pending;
    let result: UninstallResult = execute_uninstall(&app, &plan, typed.as_deref(), Arc::new(SystemRunner));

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

fn run_ui(terminal: &mut DefaultTerminal, state: &mut AppState) -> io::Result<Action> {
    spawn_scan(state);

    loop {
        handle_messages(state);
        terminal.draw(|frame| draw(frame, state))?;

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if let Some(action) = handle_key(state, key) {
                        return Ok(action);
                    }
                }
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

fn handle_key(state: &mut AppState, key: KeyEvent) -> Option<Action> {
    let is_quit = key.code == KeyCode::Char('c') && is_ctrl(&key);
    let modal = std::mem::replace(&mut state.modal, Modal::None);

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
            } else {
                // Keep it open; nothing else to do.
                state.modal = modal;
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
        } => {
            if matches!(key.code, KeyCode::Esc) || is_quit {
                state.status = Some(Status::info("Uninstall cancelled — nothing was changed"));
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
                    }));
                }
            } else if plan.protected {
                match key.code {
                    KeyCode::Backspace => {
                        typed.pop();
                        error = None;
                    }
                    KeyCode::Char(c) if !is_ctrl(&key) && !key.modifiers.contains(KeyModifiers::ALT) => {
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
            };
            None
        }
    }
}

fn handle_main_key(state: &mut AppState, key: KeyEvent) -> Option<Action> {
    if state.editing_search {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                state.editing_search = false;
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
            }
        }
        KeyCode::Char('u') | KeyCode::Delete => {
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
        KeyCode::Char('r') | KeyCode::F(5) => {
            spawn_scan(state);
            state.status = Some(Status::info("Refreshing inventory…"));
        }
        KeyCode::Char('?') | KeyCode::F(1) => {
            state.modal = Modal::Message {
                title: "Almari — Help & shortcuts".to_string(),
                body: HELP_TEXT.to_string(),
            };
        }
        KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
            let next = (chip_index(state.chip) + 1) % CHIPS.len();
            state.chip = CHIPS[next];
            state.reset_selection();
        }
        KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
            let current = chip_index(state.chip);
            let previous = (current + CHIPS.len() - 1) % CHIPS.len();
            state.chip = CHIPS[previous];
            state.reset_selection();
        }
        KeyCode::Char(c @ '1'..='9') => {
            let index = (c as u8 - b'1') as usize;
            if let Some(chip) = CHIPS.get(index) {
                state.chip = *chip;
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
  ↑/k, ↓/j        Move selection
  PgUp / PgDn     Move by 10 applications
  Home/g, End/G   First / last application
  Tab, →/l        Next filter chip
  Shift-Tab, ←/h  Previous filter chip
  1–9             Jump to a filter chip directly

Search & filters
  /               Edit the fuzzy search (live)
  Enter, Esc      Leave search editing
  Ctrl+U          Clear the search while editing
  Esc             Clear the active search

Actions
  u, Delete       Build a dry-run uninstall preview
  r, F5           Rescan all providers
  ?               Show this help
  q, Ctrl+C       Quit

Uninstall preview
  Enter           Confirm and run the uninstall command
  Esc             Cancel (nothing is changed)
  Protected system packages require typing the package id
  exactly before Enter is accepted.

Almari runs discovery unprivileged. Only the single system
uninstall command is escalated via pkexec.";

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn draw(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let filtered = state.filtered_indices();
    state.sync_selection(&filtered);

    let [header_area, search_area, tabs_area, body_area, status_area, hints_area] =
        Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);

    draw_header(frame, header_area, state);
    draw_search(frame, search_area, state);
    draw_chips(frame, tabs_area, state);

    let show_detail = body_area.width >= 84;
    if show_detail {
        let [list_area, detail_area] =
            Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)])
                .areas(body_area);
        draw_table(frame, list_area, state, &filtered);
        draw_detail(frame, detail_area, state, &filtered);
    } else {
        draw_table(frame, body_area, state, &filtered);
    }

    draw_status(frame, status_area, state, filtered.len());
    draw_hints(frame, hints_area, state);

    match &state.modal {
        Modal::None => {}
        Modal::Message { title, body } => draw_message(frame, area, title, body),
        Modal::Planning { app } => draw_planning(frame, area, app, state.tick),
        Modal::Preview {
            app,
            plan,
            typed,
            error,
        } => draw_preview(frame, area, app, plan, typed, error.as_deref()),
    }
}

fn draw_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let stats = match (&state.meta, state.loading) {
        (Some(meta), true) => format!(
            "{} {} apps · refreshing… ",
            spinner(state.tick),
            meta.total
        ),
        (Some(meta), false) => format!(
            "{} apps · {} providers · {:.2} s ",
            meta.total,
            meta.providers_available,
            meta.duration_ms as f64 / 1000.0
        ),
        (None, _) => format!("{} scanning… ", spinner(state.tick)),
    };
    let stats_width = stats.chars().count() as u16;
    let [left, right] =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(stats_width)]).areas(area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "  Almari",
                Style::default()
                    .fg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ·  Application Inventory", Style::default().fg(TEXT)),
            Span::styled("  user + system", Style::default().fg(DIM)),
        ])),
        left,
    );
    frame.render_widget(
        Paragraph::new(stats)
            .style(Style::default().fg(DIM))
            .alignment(Alignment::Right),
        right,
    );
}

fn draw_search(frame: &mut Frame, area: Rect, state: &AppState) {
    let base = Style::default().bg(BG_SEARCH);
    let query = state.search.as_str();
    let mut spans: Vec<Span> = vec![
        Span::styled(
            " / ",
            base.fg(if state.editing_search { ACCENT } else { DIM })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if query.is_empty() && !state.editing_search {
        spans.push(Span::styled(
            "Search applications by name, id, source, description…",
            base.fg(DIM),
        ));
    } else {
        spans.push(Span::styled(query.to_string(), base.fg(TEXT)));
        if state.editing_search {
            spans.push(Span::styled("▏", base.fg(ACCENT)));
        }
    }
    if !state.editing_search && !query.is_empty() {
        spans.push(Span::styled("   Esc clear · / edit", base.fg(DIM)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
    if state.editing_search {
        let x = area.x + 3 + query.chars().count() as u16;
        if x < area.x + area.width {
            frame.set_cursor_position((x, area.y));
        }
    }
}

fn draw_chips(frame: &mut Frame, area: Rect, state: &AppState) {
    let titles: Vec<Line> = CHIPS
        .iter()
        .map(|chip| {
            let count = state.apps.iter().filter(|app| chip.matches(app)).count();
            Line::from(format!(" {} {} ", chip.label(), count))
        })
        .collect();
    let selected = chip_index(state.chip);
    let tabs = Tabs::new(titles)
        .select(selected)
        .style(Style::default().fg(DIM))
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        )
        .divider(Span::styled(" ", Style::default().fg(DIM)))
        .padding(" ", " ");
    frame.render_widget(tabs, area);
}

fn source_badge(source: SourceKind) -> Span<'static> {
    Span::styled(
        format!(" {} ", source.label()),
        Style::default()
            .fg(source_color(source))
            .add_modifier(Modifier::BOLD),
    )
}

fn draw_table(frame: &mut Frame, area: Rect, state: &mut AppState, filtered: &[usize]) {
    let block = Block::bordered()
        .title(format!(" Applications · {} shown ", filtered.len()))
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(Color::Rgb(64, 68, 84)));

    if state.meta.is_none() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("  {}  Discovering installed applications…", spinner(state.tick)),
                Style::default().fg(ACCENT),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "  Querying DNF, APT, Pacman, Zypper, APK, Nix, Flatpak, Snap,",
                Style::default().fg(DIM),
            )),
            Line::from(Span::styled(
                "  AppImage, Distrobox, Cargo, pipx, npm, Homebrew and ~/.local/bin.",
                Style::default().fg(DIM),
            )),
        ];
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    if filtered.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let message = if state.search.trim().is_empty() {
            "No applications in this category."
        } else {
            "No applications match your search.\nTry fewer characters, or press Esc to clear the search."
        };
        frame.render_widget(
            Paragraph::new(message)
                .style(Style::default().fg(DIM))
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .block(Block::new().style(Style::default()).padding(ratatui::widgets::Padding::uniform(1))),
            inner,
        );
        return;
    }

    let narrow = area.width < 64;
    let rows: Vec<Row> = filtered
        .iter()
        .map(|index| {
            let app = &state.apps[*index];
            let name = if app.is_other {
                Span::styled(app.name.clone(), Style::default().fg(DIM))
            } else {
                Span::styled(app.name.clone(), Style::default().fg(TEXT))
            };
            let primary = app.primary_source();
            let mut source_spans = vec![Span::styled(
                primary.label().to_string(),
                Style::default()
                    .fg(source_color(primary))
                    .add_modifier(Modifier::BOLD),
            )];
            if app.sources.len() > 1 {
                source_spans.push(Span::styled(
                    format!(" +{}", app.sources.len() - 1),
                    Style::default().fg(DIM),
                ));
            }
            let type_style = Style::default().fg(app_type_color(app.app_type));
            let mut cells = vec![
                Cell::from(Line::from(name)),
                Cell::from(Line::from(Span::styled(app.app_type.label(), type_style))),
                Cell::from(Line::from(source_spans)),
            ];
            if !narrow {
                cells.push(Cell::from(Line::from(Span::styled(
                    app.version.clone().unwrap_or_else(|| "—".to_string()),
                    Style::default().fg(DIM),
                ))));
            }
            Row::new(cells)
        })
        .collect();

    let header = if narrow {
        Row::new(vec!["NAME", "TYPE", "SOURCE"])
    } else {
        Row::new(vec!["NAME", "TYPE", "SOURCE", "VERSION"])
    }
    .style(
        Style::default()
            .fg(Color::Rgb(150, 154, 170))
            .add_modifier(Modifier::BOLD),
    );

    let widths: Vec<Constraint> = if narrow {
        vec![
            Constraint::Min(14),
            Constraint::Length(9),
            Constraint::Length(12),
        ]
    } else {
        vec![
            Constraint::Min(18),
            Constraint::Length(9),
            Constraint::Length(14),
            Constraint::Length(12),
        ]
    };

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(1)
        .highlight_symbol("▌ ")
        .row_highlight_style(
            Style::default()
                .bg(BG_SELECTED)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    let mut table_state = TableState::default()
        .with_selected(Some(state.selected))
        .with_offset(state.table_state.offset());
    frame.render_stateful_widget(table, area, &mut table_state);
    state.table_state = table_state;
}

fn label_span(label: &'static str) -> Span<'static> {
    Span::styled(
        format!(" {label:<12}"),
        Style::default().fg(DIM).add_modifier(Modifier::BOLD),
    )
}

fn value_or_dash(value: Option<&str>) -> String {
    match value {
        Some(text) if !text.trim().is_empty() => text.to_string(),
        _ => "—".to_string(),
    }
}

fn detail_lines(app: &InstalledApp) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(" {}", app.name),
        Style::default()
            .fg(Color::White)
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
        Span::styled(
            app.app_type.label().to_string(),
            Style::default()
                .fg(app_type_color(app.app_type))
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(vec![
        label_span("Version"),
        Span::styled(
            value_or_dash(app.version.as_deref()),
            Style::default().fg(TEXT),
        ),
    ]));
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
                Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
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
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        if app.sources.len() > 1 {
            " Merged from multiple providers — app appears once."
        } else {
            " Press u to preview safe removal."
        },
        Style::default().fg(DIM),
    )));
    lines
}

fn draw_detail(frame: &mut Frame, area: Rect, state: &AppState, filtered: &[usize]) {
    let block = Block::bordered()
        .title(" Details ")
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(Color::Rgb(64, 68, 84)));
    let inner = block.inner(area);
    let Some(app) = state.selected_app(filtered) else {
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new("Select an application to inspect it.")
                .style(Style::default().fg(DIM))
                .block(Block::new().padding(ratatui::widgets::Padding::uniform(1))),
            inner,
        );
        return;
    };
    let lines = detail_lines(app);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_status(frame: &mut Frame, area: Rect, state: &AppState, visible: usize) {
    if let Some(status) = &state.status {
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled("● ", status.style()),
            Span::styled(status.text.clone(), status.style()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    let (text, color) = if state.loading {
        (
            format!(" {} Refreshing providers in the background…", spinner(state.tick)),
            ACCENT,
        )
    } else if state.meta.is_some() {
        (
            format!(
                " Ready · {} visible in this view · {} hidden system/meta package(s) under Other / System",
                visible,
                state.apps.iter().filter(|app| app.is_other).count()
            ),
            DIM,
        )
    } else {
        (
            format!(" {} Scanning providers in parallel…", spinner(state.tick)),
            ACCENT,
        )
    };
    frame.render_widget(
        Paragraph::new(Span::styled(text, Style::default().fg(color))),
        area,
    );
}

fn draw_hints(frame: &mut Frame, area: Rect, state: &AppState) {
    let hint = match &state.modal {
        Modal::Preview { plan, .. } if plan.protected => {
            " Type the package id above, then Enter to confirm   ·   Esc cancel   ·   nothing runs without it"
        }
        Modal::Preview { .. } => {
            " Enter confirm uninstall   ·   Esc cancel   ·   dry-run preview only until you confirm"
        }
        Modal::Planning { .. } => " Dry-run preview is running…   ·   Esc cancel",
        Modal::Message { .. } => " Esc / Enter close",
        Modal::None if state.editing_search => {
            " Type to filter (fuzzy)   ·   Enter apply   ·   Ctrl+U clear   ·   Esc stop editing"
        }
        Modal::None => {
            " ↑↓/jk move · PgUp/PgDn page · Tab/←→ chips · / search · u uninstall · r rescan · ? help · q quit"
        }
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            hint,
            Style::default().fg(Color::Rgb(116, 120, 138)),
        )),
        area,
    );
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
        .title(" Uninstall preview ")
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_MODAL));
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

fn draw_message(frame: &mut Frame, area: Rect, title: &str, body: &str) {
    let width = 78.min(area.width.saturating_sub(4)).max(20);
    let inner_width = width.saturating_sub(4);
    let width_usize = (inner_width.max(1)) as usize;
    let lines: usize = body
        .lines()
        .map(|line| {
            let chars = line.chars().count();
            if chars == 0 {
                1
            } else {
                chars.div_ceil(width_usize)
            }
        })
        .sum();
    let height = (lines as u16 + 4).min(area.height.saturating_sub(2)).max(5);
    let rect = centered_rect(area, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(format!(" {title} "))
        .title_alignment(Alignment::Center)
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_MODAL));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(
        Paragraph::new(body.to_string())
            .style(Style::default().fg(TEXT))
            .wrap(Wrap { trim: false })
            .block(Block::new().padding(ratatui::widgets::Padding::uniform(1))),
        inner,
    );
}

fn preview_lines(app: &InstalledApp, plan: &UninstallPlan) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {}  ", app.name),
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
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
    if !plan.dry_run_output.trim().is_empty() {
        let preview: Vec<&str> = plan
            .dry_run_output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(4)
            .collect();
        if !preview.is_empty() {
            lines.push(Line::from(label_span("Output")));
            for line in preview {
                let line: String = line.chars().take(110).collect();
                lines.push(Line::from(Span::styled(
                    format!("   {line}"),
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

fn draw_preview(
    frame: &mut Frame,
    area: Rect,
    app: &InstalledApp,
    plan: &UninstallPlan,
    typed: &str,
    error: Option<&str>,
) {
    let width = 92.min(area.width.saturating_sub(2)).max(30);
    // inner width minus border (2) and one-cell padding on each side (2)
    let text_width = width.saturating_sub(4).max(1) as usize;
    let body_lines = preview_lines(app, plan);
    let estimated_body: usize = body_lines
        .iter()
        .map(|line| {
            let chars = line.width();
            if chars == 0 {
                1
            } else {
                chars.div_ceil(text_width)
            }
        })
        .sum();
    let footer_height: u16 = if plan.protected { 3 } else { 2 };
    let height = (estimated_body as u16 + footer_height + 3)
        .min(area.height.saturating_sub(2))
        .max(8);
    let rect = centered_rect(area, width, height);

    let border_color = if !plan.can_uninstall {
        DIM
    } else if plan.protected {
        RED
    } else {
        ACCENT
    };

    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(if plan.protected {
            " Uninstall preview · protected system component "
        } else {
            " Uninstall preview (dry run) "
        })
        .title_alignment(Alignment::Center)
        .title_style(
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        )
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(BG_MODAL));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let [body_area, footer_area] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(footer_height),
    ])
    .areas(inner);

    frame.render_widget(
        Paragraph::new(body_lines)
            .wrap(Wrap { trim: false })
            .block(Block::new().padding(ratatui::widgets::Padding::uniform(1))),
        body_area,
    );

    let footer_lines: Vec<Line> = if !plan.can_uninstall {
        vec![
            Line::from(Span::styled(
                " This application cannot be uninstalled by Almari.",
                Style::default().fg(RED).add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                " Esc close",
                Style::default().fg(DIM),
            )),
        ]
    } else if plan.protected {
        let expected = plan
            .typed_confirmation
            .as_deref()
            .unwrap_or(app.id.as_str());
        let mut input_spans = vec![
            Span::raw("   Type "),
            Span::styled(
                expected.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" to confirm: "),
            Span::styled(
                typed.to_string(),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("▏", Style::default().fg(ACCENT)),
        ];
        let _ = &mut input_spans;
        let mut lines = vec![
            Line::from(""),
            Line::from(input_spans).style(Style::default().bg(Color::Rgb(46, 26, 30))),
        ];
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
                Span::styled("   ·   Esc cancel (nothing changes)", Style::default().fg(DIM)),
            ]));
        }
        lines
    } else {
        vec![
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "   Enter confirm & uninstall",
                    Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
                ),
                Span::styled("   ·   Esc cancel", Style::default().fg(DIM)),
            ]),
        ]
    };
    frame.render_widget(
        Paragraph::new(footer_lines).wrap(Wrap { trim: false }),
        footer_area,
    );
}
