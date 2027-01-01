//! Almari GUI — a native GNOME application for inspecting installed Linux
//! applications and uninstalling them safely.
//!
//! Built with GTK 4 and libadwaita: Adwaita styling, live fuzzy search,
//! sidebar filtering by category and source, a detail inspector, dry-run
//! uninstall previews with typed confirmation for protected packages, and
//! JSON/CSV export.

mod style;
mod view;

use adw::prelude::*;
use almari::changelog::{current_version, latest_release, release_for, whats_new_title};
use almari::config::{load_config, save_config, AlmariConfig};
use almari::data_paths::detect_leftover_paths;
use almari::exec::SystemRunner;
use almari::export::{export_inventory, write_export, ExportFormat};
use almari::filter::{fuzzy_score_app, SortKey};
use almari::guide::GUIDE_STEPS;
use almari::model::{AppType, InstalledApp, SourceKind, UninstallPlan, UninstallResult};
use almari::providers::ProviderReport;
use almari::self_update::{apply_self_update, check_self_update, should_auto_apply, SelfUpdateStatus};
use almari::snapshot::{
    diff_snapshot_against_current, format_diff, maybe_auto_snapshot, resolve_snapshot,
    save_snapshot,
};
use almari::state::{load_state, now_unix, save_state, AlmariState};
use almari::uninstall::{build_uninstall_plan, execute_uninstall_with_options};
use almari::update::{
    auto_update_plan, build_update_all_plan, build_update_plan, check_all_updates,
    execute_update, execute_update_all, UpdateAllPlan,
};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

const APP_ID: &str = "io.github.almari.Almari";
const APP_NAME: &str = "Almari";
const PROJECT_URL: &str = "https://github.com/Snehishere/Almari";

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Sidebar / filter mode. `All` and the type categories never show `is_other`
/// records; `Other` shows only those.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterMode {
    All,
    Updates,
    Pinned,
    Broken,
    Gui,
    Cli,
    Hybrid,
    Container,
    Other,
    Source(SourceKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskKind {
    Scan,
    CheckUpdates,
    Update { #[allow(dead_code)] uid: String },
    UpdateAll,
    Plan { #[allow(dead_code)] uid: String },
    Uninstall { #[allow(dead_code)] uid: String },
}

struct AppState {
    apps: Vec<InstalledApp>,
    providers: Vec<ProviderReport>,
    duration_ms: u64,
    uid_index: HashMap<String, usize>,
    visible: Vec<usize>,
    mode: FilterMode,
    query: String,
    selected_uid: Option<String>,
    task: Option<TaskKind>,
    loaded_once: bool,
    scanned_at: Option<String>,
    config: AlmariConfig,
    persisted: AlmariState,
    sort: SortKey,
    self_update: Option<SelfUpdateStatus>,
    last_auto_update: Option<std::time::Instant>,
}

impl AppState {
    fn new() -> Self {
        Self {
            apps: Vec::new(),
            providers: Vec::new(),
            duration_ms: 0,
            uid_index: HashMap::new(),
            visible: Vec::new(),
            mode: FilterMode::All,
            query: String::new(),
            selected_uid: None,
            task: None,
            loaded_once: false,
            scanned_at: None,
            config: load_config(),
            persisted: load_state(),
            sort: SortKey::Name,
            self_update: None,
            last_auto_update: None,
        }
    }
}

fn rebuild_uid_index(state: &mut AppState) {
    state.uid_index.clear();
    let index: Vec<(String, usize)> = state
        .apps
        .iter()
        .enumerate()
        .map(|(i, app)| (app.uid.clone(), i))
        .collect();
    state.uid_index.extend(index);
}

struct Ui {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    split: adw::OverlaySplitView,
    sidebar_list: gtk::ListBox,
    sidebar_footer: gtk::Label,
    sidebar_toggle: gtk::Button,
    title_stack: gtk::Stack,
    window_title: adw::WindowTitle,
    search_entry: gtk::SearchEntry,
    search_toggle: gtk::ToggleButton,
    refresh_button: gtk::Button,
    refresh_stack: gtk::Stack,
    check_updates_button: gtk::Button,
    update_all_button: gtk::Button,
    banner: adw::Banner,
    content_stack: gtk::Stack,
    list_stack: gtk::Stack,
    list_view: gtk::ListView,
    list_store: gio::ListStore,
    selection: gtk::SingleSelection,
    list_count: gtk::Label,
    sort_dropdown: gtk::DropDown,
    empty_page: adw::StatusPage,
    empty_action: gtk::Button,
    detail_stack: gtk::Stack,
    detail_scroll: gtk::ScrolledWindow,
    detail_holder: gtk::Box,
}

pub struct Ctx {
    pub app: adw::Application,
    pub(crate) s: RefCell<AppState>,
    pub(crate) ui: Ui,
    pub detail_buttons: RefCell<Vec<gtk::Button>>,
    sidebar_map: RefCell<Vec<(i32, FilterMode)>>,
    updating_sidebar: Cell<bool>,
    updating_selection: Cell<bool>,
    dialog_open: Cell<bool>,
    self_updating: Cell<bool>,
}

impl Ctx {
    pub fn copy_text(&self, text: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
            toast(self, "Copied to clipboard");
        }
    }

    pub fn start_dry_run(self: &Rc<Self>, uid: &str) {
        start_dry_run(self, uid);
    }

    fn app_by_uid(&self, uid: &str) -> Option<InstalledApp> {
        let s = self.s.borrow();
        s.uid_index
            .get(uid)
            .and_then(|&index| s.apps.get(index))
            .cloned()
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() -> glib::ExitCode {
    glib::set_application_name(APP_NAME);
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::empty())
        .build();

    app.connect_startup(|app| {
        if let Some(display) = gdk::Display::default() {
            style::install_css(&display);
        }
        let quit = gio::SimpleAction::new("quit", None);
        let app_weak = app.downgrade();
        quit.connect_activate(move |_, _| {
            if let Some(app) = app_weak.upgrade() {
                app.quit();
            }
        });
        app.add_action(&quit);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
    });

    app.connect_activate(build_ui);
    app.run()
}

fn build_ui(app: &adw::Application) {
    style::install_runtime_icon();
    gtk::Window::set_default_icon_name(APP_ID);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(APP_NAME)
        .default_width(1120)
        .default_height(720)
        .width_request(620)
        .height_request(420)
        .build();
    style::watch_color_scheme(&window);

    // --- header bar --------------------------------------------------------
    let header = adw::HeaderBar::new();

    let sidebar_toggle = gtk::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Toggle sidebar (F9)")
        .build();
    header.pack_start(&sidebar_toggle);

    let window_title = adw::WindowTitle::new(APP_NAME, "Scanning applications…");
    let search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search applications")
        .width_request(260)
        .build();
    let title_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    title_stack.add_named(&window_title, Some("title"));
    title_stack.add_named(&search_entry, Some("search"));
    title_stack.set_visible_child_name("title");
    header.set_title_widget(Some(&title_stack));

    let refresh_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    let refresh_icon = gtk::Image::from_icon_name("view-refresh-symbolic");
    let refresh_spinner = gtk::Spinner::builder().spinning(true).build();
    refresh_stack.add_named(&refresh_icon, Some("icon"));
    refresh_stack.add_named(&refresh_spinner, Some("spinner"));
    refresh_stack.set_visible_child_name("icon");
    let refresh_button = gtk::Button::builder()
        .tooltip_text("Rescan (F5)")
        .child(&refresh_stack)
        .build();

    let search_toggle = gtk::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text("Search (Ctrl+F)")
        .build();

    let check_updates_button = gtk::Button::builder()
        .label("Check Updates")
        .tooltip_text("Check all providers for available updates")
        .build();
    let update_all_button = gtk::Button::builder()
        .label("Update All")
        .tooltip_text("Update every unpinned application, grouped by provider")
        .sensitive(false)
        .build();
    update_all_button.add_css_class("suggested-action");

    let menu = gio::Menu::new();
    let section_scan = gio::Menu::new();
    section_scan.append(Some("Rescan"), Some("win.rescan"));
    section_scan.append(Some("Check for Updates"), Some("win.check-updates"));
    section_scan.append(Some("Update All"), Some("win.update-all"));
    let section_organize = gio::Menu::new();
    section_organize.append(Some("Save Snapshot"), Some("win.save-snapshot"));
    section_organize.append(Some("View Diff"), Some("win.view-diff"));
    let section_export = gio::Menu::new();
    section_export.append(Some("Export as JSON…"), Some("win.export-json"));
    section_export.append(Some("Export as CSV…"), Some("win.export-csv"));
    section_export.append(Some("Export as Markdown…"), Some("win.export-markdown"));
    section_export.append(Some("Export Reinstall Script…"), Some("win.export-script"));
    let section_help = gio::Menu::new();
    section_help.append(Some("What's New"), Some("win.whats-new"));
    section_help.append(Some("Quick Guide / Tutorial"), Some("win.guide"));
    section_help.append(Some("Preferences"), Some("win.preferences"));
    section_help.append(Some("Keyboard Shortcuts"), Some("win.show-help"));
    section_help.append(Some("About Almari"), Some("app.about"));
    let section_quit = gio::Menu::new();
    section_quit.append(Some("Quit"), Some("app.quit"));
    menu.append_section(None, &section_scan);
    menu.append_section(None, &section_organize);
    menu.append_section(None, &section_export);
    menu.append_section(None, &section_help);
    menu.append_section(None, &section_quit);

    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .primary(true)
        .tooltip_text("Main Menu")
        .menu_model(&menu)
        .build();

    header.pack_end(&menu_button);
    header.pack_end(&search_toggle);
    header.pack_end(&refresh_button);
    header.pack_end(&check_updates_button);
    header.pack_end(&update_all_button);

    // --- sidebar -----------------------------------------------------------
    let sidebar_list = gtk::ListBox::new();
    sidebar_list.add_css_class("navigation-sidebar");
    sidebar_list.add_css_class("sidebar-nav");
    sidebar_list.set_selection_mode(gtk::SelectionMode::Single);

    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&sidebar_list)
        .build();

    let sidebar_footer = gtk::Label::new(Some("Scanning installed applications…"));
    sidebar_footer.add_css_class("sidebar-footer");
    sidebar_footer.set_xalign(0.0);
    sidebar_footer.set_wrap(true);
    sidebar_footer.set_wrap_mode(pango::WrapMode::WordChar);

    let sidebar_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar_box.append(&sidebar_scroll);
    let footer_sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sidebar_box.append(&footer_sep);
    sidebar_box.append(&sidebar_footer);

    // --- list --------------------------------------------------------------
    let list_store = gio::ListStore::new::<gtk::StringObject>();
    let selection = gtk::SingleSelection::new(Some(list_store.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);
    selection.set_selected(gtk::INVALID_LIST_POSITION);

    let factory = gtk::SignalListItemFactory::new();
    let list_view = gtk::ListView::new(Some(selection.clone()), Some(factory.clone()));
    // GNOME-style: single click selects and updates the detail pane; opening
    // the uninstall preview is an explicit action (double click or Enter).
    list_view.set_single_click_activate(false);
    list_view.set_show_separators(false);
    list_view.add_css_class("app-list");

    let list_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .child(&list_view)
        .build();

    let empty_action = gtk::Button::builder()
        .label("Show all applications")
        .halign(gtk::Align::Center)
        .build();
    empty_action.add_css_class("pill");

    let empty_page = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No applications found")
        .description("Almari did not find any installed applications in this view.")
        .build();
    empty_page.set_child(Some(&empty_action));

    let list_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();
    list_stack.add_named(&list_scroll, Some("list"));
    list_stack.add_named(&empty_page, Some("empty"));
    list_stack.set_visible_child_name("list");

    let list_count = gtk::Label::new(Some("0 applications"));
    list_count.set_xalign(0.0);
    list_count.add_css_class("section-heading");

    let sort_dropdown = gtk::DropDown::from_strings(&[
        "Name (A–Z)",
        "Size (Largest First)",
        "Install Date (Newest First)",
        "Source",
    ]);
    sort_dropdown.set_tooltip_text(Some("Sort applications"));
    sort_dropdown.set_valign(gtk::Align::Center);

    let list_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    list_header.set_margin_top(6);
    list_header.set_margin_bottom(6);
    list_header.set_margin_start(12);
    list_header.set_margin_end(12);
    list_header.append(&list_count);
    let header_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    header_spacer.set_hexpand(true);
    list_header.append(&header_spacer);
    list_header.append(&sort_dropdown);

    let list_pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list_pane.set_size_request(300, -1);
    list_pane.append(&list_header);
    list_pane.append(&list_stack);

    // --- detail inspector --------------------------------------------------
    let detail_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let detail_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .child(&detail_holder)
        .build();

    let detail_empty = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("Select an application")
        .description("Choose an application from the list to inspect its source, files and uninstall command.")
        .vexpand(true)
        .hexpand(true)
        .build();

    let detail_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();
    detail_stack.add_css_class("detail-pane");
    detail_stack.add_named(&detail_empty, Some("empty"));
    detail_stack.add_named(&detail_scroll, Some("detail"));
    detail_stack.set_visible_child_name("empty");

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_start_child(Some(&list_pane));
    paned.set_end_child(Some(&detail_stack));
    paned.set_resize_start_child(false);
    paned.set_shrink_start_child(false);
    paned.set_resize_end_child(true);
    paned.set_shrink_end_child(false);
    paned.set_position(380);
    paned.set_wide_handle(true);
    paned.set_vexpand(true);

    let browse = gtk::Box::new(gtk::Orientation::Vertical, 0);
    browse.append(&paned);

    // --- content stack -----------------------------------------------------
    let content_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();
    content_stack.add_named(&view::loading_page(), Some("loading"));
    content_stack.add_named(&browse, Some("browse"));
    content_stack.set_visible_child_name("loading");

    // --- split view + toolbar view + window --------------------------------
    let split = adw::OverlaySplitView::new();
    split.set_sidebar(Some(&sidebar_box));
    split.set_content(Some(&content_stack));
    split.set_sidebar_width_fraction(0.235);
    split.set_min_sidebar_width(244.0);
    split.set_max_sidebar_width(330.0);
    split.set_show_sidebar(true);
    split.set_collapsed(false);

    let banner = adw::Banner::new("");
    banner.set_button_label(Some("View Command"));
    banner.set_revealed(false);

    let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_box.append(&banner);
    content_box.append(&split);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_top_bar_style(adw::ToolbarStyle::Raised);
    toolbar_view.set_content(Some(&content_box));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar_view));
    window.set_content(Some(&toast_overlay));

    if let Ok(condition) = adw::BreakpointCondition::parse("max-width: 900sp") {
        let breakpoint = adw::Breakpoint::new(condition);
        breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
        breakpoint.add_setter(&split, "show-sidebar", Some(&false.to_value()));
        window.add_breakpoint(breakpoint);
    }

    let ui = Ui {
        window,
        toast_overlay,
        split,
        sidebar_list,
        sidebar_footer,
        sidebar_toggle,
        title_stack,
        window_title,
        search_entry,
        search_toggle,
        refresh_button,
        refresh_stack,
        check_updates_button,
        update_all_button,
        banner,
        content_stack,
        list_stack,
        list_view,
        list_store,
        selection,
        list_count,
        sort_dropdown,
        empty_page,
        empty_action,
        detail_stack,
        detail_scroll,
        detail_holder,
    };

    let ctx = Rc::new(Ctx {
        app: app.clone(),
        s: RefCell::new(AppState::new()),
        ui,
        detail_buttons: RefCell::new(Vec::new()),
        sidebar_map: RefCell::new(Vec::new()),
        updating_sidebar: Cell::new(false),
        updating_selection: Cell::new(false),
        dialog_open: Cell::new(false),
        self_updating: Cell::new(false),
    });

    wire_ui(&ctx, &factory, &menu);
    rebuild_sidebar(&ctx);
    sync_busy(&ctx);

    ctx.ui.window.present();
    present_launch_prompts(&ctx);
    start_scan(&ctx, false);
    start_self_update_check(&ctx);
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

fn wire_ui(ctx: &Rc<Ctx>, factory: &gtk::SignalListItemFactory, _menu: &gio::Menu) {
    // Sidebar toggle
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.sidebar_toggle.connect_clicked(move |_| {
            let show = !c.ui.split.shows_sidebar();
            c.ui.split.set_show_sidebar(show);
        });
    }

    // Search toggle + entry
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.search_toggle.connect_toggled(move |button| {
            if button.is_active() {
                c.ui.title_stack.set_visible_child_name("search");
                c.ui.search_entry.grab_focus();
            } else {
                c.ui.title_stack.set_visible_child_name("title");
                if !c.ui.search_entry.text().is_empty() {
                    c.ui.search_entry.set_text("");
                }
            }
        });
    }
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.search_entry.connect_search_changed(move |entry| {
            let text = entry.text().trim().to_string();
            let changed = {
                let mut s = c.s.borrow_mut();
                if s.query == text {
                    false
                } else {
                    s.query = text;
                    true
                }
            };
            if changed {
                refresh_list(&c, None);
            }
        });
    }
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.search_entry.connect_stop_search(move |_| {
            c.ui.search_toggle.set_active(false);
        });
    }

    // Refresh button
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.refresh_button.connect_clicked(move |_| {
            start_scan(&c, true);
        });
    }

    // Check Updates / Update All / Banner / Sort
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.check_updates_button.connect_clicked(move |_| {
            start_update_check(&c, true);
        });
    }
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.update_all_button.connect_clicked(move |_| {
            show_update_all_dialog(&c);
        });
    }
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.banner.connect_button_clicked(move |_| {
            let status = c.s.borrow().self_update.clone();
            match status {
                Some(status) if status.update_available => {
                    if status.can_self_apply() {
                        start_self_update_apply(&c, status);
                    } else {
                        show_self_update_command(&c, &status);
                    }
                }
                _ => {
                    c.ui.banner.set_revealed(false);
                }
            }
        });
    }
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.sort_dropdown.connect_selected_notify(move |dropdown| {
            let index = dropdown.selected() as usize;
            let key = SortKey::ALL
                .get(index)
                .copied()
                .unwrap_or(SortKey::Name);
            let changed = {
                let mut s = c.s.borrow_mut();
                if s.sort == key {
                    false
                } else {
                    s.sort = key;
                    true
                }
            };
            if changed {
                refresh_list(&c, None);
            }
        });
    }

    // Sidebar selection
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.sidebar_list.connect_row_selected(move |_, row| {
            if c.updating_sidebar.get() {
                return;
            }
            let Some(row) = row else { return };
            let index = row.index();
            let mode = c
                .sidebar_map
                .borrow()
                .iter()
                .find(|(i, _)| *i == index)
                .map(|(_, mode)| *mode);
            let Some(mode) = mode else { return };
            let already = c.s.borrow().mode == mode;
            if !already {
                c.s.borrow_mut().mode = mode;
                refresh_list(&c, None);
            }
            if c.ui.split.is_collapsed() {
                c.ui.split.set_show_sidebar(false);
            }
        });
    }

    // Empty-state action
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.empty_action.connect_clicked(move |_| {
            reset_to_all(&c);
        });
    }

    // List item factory
    {
        factory.connect_setup(move |_, object| {
            let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let placeholder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            placeholder.set_size_request(-1, 44);
            item.set_child(Some(&placeholder));
        });
    }
    {
        let c = Rc::clone(ctx);
        factory.connect_bind(move |_, object| {
            let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let position = item.position();
            let Some(obj) = c.ui.list_store.item(position) else {
                return;
            };
            let Some(string) = obj.downcast_ref::<gtk::StringObject>() else {
                return;
            };
            let uid = string.string();
            if let Some(app) = c.app_by_uid(&uid) {
                item.set_child(Some(&view::build_app_row(&c, &app)));
            }
        });
    }
    {
        factory.connect_unbind(|_, object| {
            if let Some(item) = object.downcast_ref::<gtk::ListItem>() {
                let placeholder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                placeholder.set_size_request(-1, 44);
                item.set_child(Some(&placeholder));
            }
        });
    }

    // Selection changes update the inspector
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.selection.connect_selected_notify(move |selection| {
            if c.updating_selection.get() {
                return;
            }
            let position = selection.selected();
            let uid = if position == gtk::INVALID_LIST_POSITION {
                None
            } else {
                c.ui
                    .list_store
                    .item(position)
                    .and_then(|obj| obj.downcast::<gtk::StringObject>().ok())
                    .map(|string| string.string().to_string())
            };
            c.s.borrow_mut().selected_uid = uid.clone();
            match uid {
                Some(uid) => show_detail(&c, &uid),
                None => show_detail_empty(&c),
            }
        });
    }

    // Activating a row (double click / Enter) starts the dry-run preview
    {
        let receiver = Rc::clone(ctx);
        let c = Rc::clone(ctx);
        receiver.ui.list_view.connect_activate(move |_, position| {
            let uid = c
                .ui
                .list_store
                .item(position)
                .and_then(|obj| obj.downcast::<gtk::StringObject>().ok())
                .map(|string| string.string().to_string());
            if let Some(uid) = uid {
                start_dry_run(&c, &uid);
            }
        });
    }

    // Window actions + keyboard accelerators
    add_window_action(ctx, "rescan", &["F5", "<Control>r"], |ctx| {
        start_scan(ctx, true);
    });
    add_window_action(ctx, "search", &["<Control>f"], |ctx| {
        ctx.ui.search_toggle.set_active(true);
        ctx.ui.search_entry.grab_focus();
    });
    add_window_action(ctx, "sidebar", &["F9"], |ctx| {
        let show = !ctx.ui.split.shows_sidebar();
        ctx.ui.split.set_show_sidebar(show);
    });
    add_window_action(ctx, "uninstall", &["<Control>Delete"], |ctx| {
        let uid = ctx.s.borrow().selected_uid.clone();
        match uid {
            Some(uid) => start_dry_run(ctx, &uid),
            None => toast(ctx, "Select an application first"),
        }
    });
    add_window_action(ctx, "check-updates", &["<Control>u"], |ctx| {
        start_update_check(ctx, true);
    });
    add_window_action(ctx, "update-all", &["<Control><Shift>u"], |ctx| {
        show_update_all_dialog(ctx);
    });
    add_window_action(ctx, "save-snapshot", &["<Control>s"], |ctx| {
        save_current_snapshot(ctx);
    });
    add_window_action(ctx, "view-diff", &["<Control>d"], |ctx| {
        show_diff_dialog(ctx);
    });
    add_window_action(ctx, "export-json", &["<Control>e"], |ctx| {
        start_export(ctx, ExportFormat::Json);
    });
    add_window_action(ctx, "export-csv", &["<Control><Shift>e"], |ctx| {
        start_export(ctx, ExportFormat::Csv);
    });
    add_window_action(ctx, "export-markdown", &[], |ctx| {
        start_export(ctx, ExportFormat::Markdown);
    });
    add_window_action(ctx, "export-script", &[], |ctx| {
        start_export(ctx, ExportFormat::Script);
    });
    add_window_action(ctx, "whats-new", &[], |ctx| {
        show_whats_new_dialog(ctx, false);
    });
    add_window_action(ctx, "guide", &[], |ctx| {
        show_guide_dialog(ctx, false);
    });
    add_window_action(ctx, "preferences", &["<Control>comma"], |ctx| {
        show_preferences_dialog(ctx);
    });
    add_window_action(ctx, "show-help", &["F1"], |ctx| {
        show_help(ctx);
    });

    // App action: About
    let about = gio::SimpleAction::new("about", None);
    let ctx_about = Rc::clone(ctx);
    about.connect_activate(move |_, _| show_about(&ctx_about));
    ctx.app.add_action(&about);
}

fn add_window_action<F>(ctx: &Rc<Ctx>, name: &str, accels: &[&str], handler: F)
where
    F: Fn(&Rc<Ctx>) + 'static,
{
    let action = gio::SimpleAction::new(name, None);
    let ctx_handler = Rc::clone(ctx);
    action.connect_activate(move |_, _| handler(&ctx_handler));
    ctx.ui.window.add_action(&action);
    if !accels.is_empty() {
        ctx.app
            .set_accels_for_action(&format!("win.{name}"), accels);
    }
}

// ---------------------------------------------------------------------------
// Filtering and list/sidebar/detail refresh
// ---------------------------------------------------------------------------

fn matches_mode(app: &InstalledApp, mode: FilterMode, pinned_uids: &[String]) -> bool {
    match mode {
        FilterMode::All => !app.is_other,
        FilterMode::Updates => !app.is_other && app.has_update(),
        FilterMode::Pinned => {
            !app.is_other && pinned_uids.iter().any(|uid| uid == &app.uid)
        }
        FilterMode::Broken => app.is_broken,
        FilterMode::Gui => !app.is_other && app.app_type.matches_gui_filter(),
        FilterMode::Cli => !app.is_other && app.app_type.matches_cli_filter(),
        FilterMode::Hybrid => !app.is_other && app.app_type == AppType::Hybrid,
        FilterMode::Container => !app.is_other && app.app_type == AppType::Container,
        FilterMode::Other => app.is_other,
        FilterMode::Source(source) => !app.is_other && app.sources.contains(&source),
    }
}

fn compare_apps(left: &InstalledApp, right: &InstalledApp, sort: SortKey) -> std::cmp::Ordering {
    let name_key = |app: &InstalledApp| (app.name.to_lowercase(), app.uid.clone());
    match sort {
        SortKey::Name => name_key(left).cmp(&name_key(right)),
        SortKey::Size => right
            .size_bytes()
            .cmp(&left.size_bytes())
            .then_with(|| name_key(left).cmp(&name_key(right))),
        SortKey::Date => {
            let left_date = left
                .install_date
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let right_date = right
                .install_date
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            match (left_date, right_date) {
                (Some(a), Some(b)) => b.cmp(a).then_with(|| name_key(left).cmp(&name_key(right))),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => name_key(left).cmp(&name_key(right)),
            }
        }
        SortKey::Source => (
            left.primary_source().label().to_lowercase(),
            left.name.to_lowercase(),
            left.uid.clone(),
        )
            .cmp(&(
                right.primary_source().label().to_lowercase(),
                right.name.to_lowercase(),
                right.uid.clone(),
            )),
    }
}

fn compute_visible(
    apps: &[InstalledApp],
    mode: FilterMode,
    query: &str,
    pinned_uids: &[String],
    sort: SortKey,
) -> Vec<usize> {
    let query = query.trim();
    let mut rows: Vec<usize> = if query.is_empty() {
        apps.iter()
            .enumerate()
            .filter(|(_, app)| matches_mode(app, mode, pinned_uids))
            .map(|(i, _)| i)
            .collect()
    } else {
        apps.iter()
            .enumerate()
            .filter(|(_, app)| matches_mode(app, mode, pinned_uids))
            .filter(|(_, app)| fuzzy_score_app(app, query).is_some())
            .map(|(i, _)| i)
            .collect()
    };
    rows.sort_by(|&a, &b| compare_apps(&apps[a], &apps[b], sort));
    rows
}

fn count_mode(apps: &[InstalledApp], mode: FilterMode, pinned_uids: &[String]) -> usize {
    apps.iter()
        .filter(|app| matches_mode(app, mode, pinned_uids))
        .count()
}

fn app_count_label(count: usize) -> String {
    if count == 1 {
        "1 application".to_string()
    } else {
        format!("{count} applications")
    }
}

fn category_label(mode: FilterMode) -> &'static str {
    match mode {
        FilterMode::All => "All applications",
        FilterMode::Updates => "Updates Available",
        FilterMode::Pinned => "Pinned",
        FilterMode::Broken => "Orphaned / Broken",
        FilterMode::Gui => "GUI applications",
        FilterMode::Cli => "Command-line tools",
        FilterMode::Hybrid => "Hybrid (GUI + CLI)",
        FilterMode::Container => "Containers",
        FilterMode::Other => "Other / System",
        FilterMode::Source(_) => "Source",
    }
}

fn mode_title(mode: FilterMode) -> String {
    match mode {
        FilterMode::All => "All applications".to_string(),
        FilterMode::Updates => "Updates Available".to_string(),
        FilterMode::Pinned => "Pinned applications".to_string(),
        FilterMode::Broken => "Orphaned / Broken".to_string(),
        FilterMode::Gui => "GUI applications".to_string(),
        FilterMode::Cli => "Command-line tools".to_string(),
        FilterMode::Hybrid => "Hybrid applications".to_string(),
        FilterMode::Container => "Containers".to_string(),
        FilterMode::Other => "Other / System".to_string(),
        FilterMode::Source(source) => source.label().to_string(),
    }
}

fn refresh_title(ctx: &Ctx) {
    let (title, subtitle) = {
        let s = ctx.s.borrow();
        let total = count_mode(&s.apps, s.mode, &s.config.pinned_uids);
        let shown = s.visible.len();
        let subtitle = if s.query.is_empty() {
            if s.mode == FilterMode::Other {
                if total == 1 {
                    "1 system record".to_string()
                } else {
                    format!("{total} system records")
                }
            } else {
                app_count_label(total)
            }
        } else if total == 1 {
            format!("{shown} of 1 application")
        } else {
            format!("{shown} of {total} applications")
        };
        (mode_title(s.mode), subtitle)
    };
    ctx.ui.window_title.set_title(&title);
    ctx.ui.window_title.set_subtitle(&subtitle);
}

fn refresh_list(ctx: &Rc<Ctx>, select_uid: Option<String>) {
    let (visible, query, mode, total_mode, previous_uid) = {
        let mut s = ctx.s.borrow_mut();
        let visible = compute_visible(&s.apps, s.mode, &s.query, &s.config.pinned_uids, s.sort);
        s.visible = visible.clone();
        let total_mode = count_mode(&s.apps, s.mode, &s.config.pinned_uids);
        (visible, s.query.clone(), s.mode, total_mode, s.selected_uid.clone())
    };
    let shown = visible.len();
    let query_empty = query.is_empty();
    let uids: Vec<String> = {
        let s = ctx.s.borrow();
        visible
            .iter()
            .filter_map(|&i| s.apps.get(i).map(|app| app.uid.clone()))
            .collect()
    };

    ctx.updating_selection.set(true);
    ctx.ui.list_store.remove_all();
    for uid in &uids {
        ctx.ui.list_store.append(&gtk::StringObject::new(uid));
    }

    let wanted = select_uid.or(previous_uid);
    let mut position = wanted
        .as_deref()
        .and_then(|uid| uids.iter().position(|candidate| candidate == uid))
        .map(|index| index as u32)
        .unwrap_or(gtk::INVALID_LIST_POSITION);
    if position == gtk::INVALID_LIST_POSITION && !uids.is_empty() {
        position = 0;
    }
    ctx.ui.selection.set_selected(position);
    ctx.updating_selection.set(false);

    let new_uid = if position == gtk::INVALID_LIST_POSITION {
        None
    } else {
        uids.get(position as usize).cloned()
    };
    ctx.s.borrow_mut().selected_uid = new_uid.clone();

    // Header labels
    let count_text = if query_empty {
        app_count_label(shown)
    } else if total_mode == 1 {
        format!("{shown} of 1 application")
    } else {
        format!("{shown} of {total_mode} applications")
    };
    ctx.ui.list_count.set_text(&count_text);

    refresh_title(ctx);

    // Empty state
    if shown == 0 {
        let (title, description) = if !query_empty {
            (
                format!("No results for “{}”", truncate_chars(&query, 36)),
                "Try a different search term or show all applications.".to_string(),
            )
        } else {
            match mode {
                FilterMode::All => (
                    "No applications found".to_string(),
                    "Almari did not find any installed applications.".to_string(),
                ),
                FilterMode::Updates => (
                    "Everything is up to date".to_string(),
                    "No updates are currently known. Use Check Updates to query all providers again.".to_string(),
                ),
                FilterMode::Pinned => (
                    "No pinned applications".to_string(),
                    "Pin an application from its detail pane to skip it during Update All.".to_string(),
                ),
                FilterMode::Broken => (
                    "No orphaned or broken entries".to_string(),
                    "Every desktop entry and local binary symlink points to a valid target.".to_string(),
                ),
                FilterMode::Gui => (
                    "No GUI applications found".to_string(),
                    "No graphical applications were discovered on this system.".to_string(),
                ),
                FilterMode::Cli => (
                    "No command-line tools found".to_string(),
                    "No CLI tools were discovered on this system.".to_string(),
                ),
                FilterMode::Hybrid => (
                    "No hybrid applications found".to_string(),
                    "No applications with both a GUI and a CLI were discovered.".to_string(),
                ),
                FilterMode::Container => (
                    "No container applications found".to_string(),
                    "No Distrobox or other container applications were discovered.".to_string(),
                ),
                FilterMode::Other => (
                    "No system records".to_string(),
                    "Nothing was hidden from the main views.".to_string(),
                ),
                FilterMode::Source(source) => (
                    format!("No applications from {}", source.label()),
                    "This source did not report any applications in the current scan.".to_string(),
                ),
            }
        };
        ctx.ui.empty_page.set_title(&title);
        ctx.ui.empty_page.set_description(Some(&description));
        ctx.ui.list_stack.set_visible_child_name("empty");
    } else {
        ctx.ui.list_stack.set_visible_child_name("list");
    }

    match new_uid.as_deref() {
        Some(uid) => show_detail(ctx, uid),
        None => show_detail_empty(ctx),
    }
}

fn clear_detail(ctx: &Ctx) {
    while let Some(child) = ctx.ui.detail_holder.first_child() {
        ctx.ui.detail_holder.remove(&child);
    }
    ctx.detail_buttons.borrow_mut().clear();
}

fn show_detail(ctx: &Rc<Ctx>, uid: &str) {
    clear_detail(ctx);
    let Some(app) = ctx.app_by_uid(uid) else {
        show_detail_empty(ctx);
        return;
    };
    let widget = view::build_detail(ctx, &app);
    ctx.ui.detail_holder.append(&widget);
    ctx.ui.detail_stack.set_visible_child_name("detail");
    ctx.ui.detail_scroll.vadjustment().set_value(0.0);
}

fn show_detail_empty(ctx: &Ctx) {
    clear_detail(ctx);
    ctx.ui.detail_stack.set_visible_child_name("empty");
}

fn rebuild_sidebar(ctx: &Rc<Ctx>) {
    ctx.updating_sidebar.set(true);
    let list = &ctx.ui.sidebar_list;
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }

    let (categories, sources, current_mode, footer_text, footer_tooltip) = {
        let s = ctx.s.borrow();
        let apps = &s.apps;
        let pinned_uids = s.config.pinned_uids.clone();
        let categories: Vec<(FilterMode, usize)> = [
            FilterMode::All,
            FilterMode::Updates,
            FilterMode::Pinned,
            FilterMode::Broken,
            FilterMode::Gui,
            FilterMode::Cli,
            FilterMode::Hybrid,
            FilterMode::Container,
            FilterMode::Other,
        ]
        .into_iter()
        .map(|mode| (mode, count_mode(apps, mode, &pinned_uids)))
        .collect();

        let mut source_counts: HashMap<SourceKind, usize> = HashMap::new();
        for app in apps.iter().filter(|app| !app.is_other) {
            for source in &app.sources {
                *source_counts.entry(*source).or_insert(0) += 1;
            }
        }
        let mut sources: Vec<(SourceKind, usize)> = source_counts.into_iter().collect();
        sources.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.label().cmp(b.0.label())));

        let errors: Vec<&ProviderReport> =
            s.providers.iter().filter(|p| p.error.is_some()).collect();
        let available = s.providers.iter().filter(|p| p.available).count();
        let total = apps.len();
        let visible = apps.iter().filter(|app| !app.is_other).count();
        let seconds = s.duration_ms as f64 / 1000.0;

        let (footer_text, footer_tooltip) = if let Some(at) = s.scanned_at.as_deref() {
            let mut text = format!(
                "{} · {:.2} s\n{} · scanned {}",
                if available == 1 {
                    "1 source".to_string()
                } else {
                    format!("{available} sources")
                },
                seconds,
                if total == 1 {
                    "1 record".to_string()
                } else {
                    format!("{total} records")
                },
                at
            );
            let mut tip = format!("{visible} visible applications, {total} records in total.");
            if !errors.is_empty() {
                text.push_str(&format!(
                    "\n{} source warning{}",
                    errors.len(),
                    if errors.len() == 1 { "" } else { "s" }
                ));
                tip.push('\n');
                for report in &errors {
                    tip.push_str(&format!(
                        "\n{}: {}",
                        report.name,
                        report.error.as_deref().unwrap_or("unknown error")
                    ));
                }
            }
            (text, tip)
        } else {
            (
                "Scanning installed applications…".to_string(),
                "Providers are being queried in parallel.".to_string(),
            )
        };

        (categories, sources, s.mode, footer_text, footer_tooltip)
    };

    let mut map: Vec<(i32, FilterMode)> = Vec::new();

    if !ctx.s.borrow().loaded_once {
        // Skeleton rows while the first scan is still running.
        for (mode, _) in &categories {
            let (row, _) = view::nav_row(
                Some(view::category_icon(mode)),
                None,
                category_label(*mode),
                "–",
            );
            list.append(&row);
            map.push((row.index(), *mode));
        }
    } else {
        list.append(&view::section_row("Applications"));
        for (mode, count) in &categories {
            let (row, _) = view::nav_row(
                Some(view::category_icon(mode)),
                None,
                category_label(*mode),
                &count.to_string(),
            );
            list.append(&row);
            map.push((row.index(), *mode));
        }
        if !sources.is_empty() {
            list.append(&view::section_row("Sources"));
            for (source, count) in &sources {
                let (row, _) = view::nav_row(
                    None,
                    Some(*source),
                    source.label(),
                    &count.to_string(),
                );
                list.append(&row);
                map.push((row.index(), FilterMode::Source(*source)));
            }
        }
    }

    *ctx.sidebar_map.borrow_mut() = map;
    ctx.ui.sidebar_footer.set_text(&footer_text);
    ctx.ui.sidebar_footer.set_tooltip_text(Some(&footer_tooltip));

    if let Some(index) = ctx
        .sidebar_map
        .borrow()
        .iter()
        .find(|(_, mode)| *mode == current_mode)
        .map(|(index, _)| *index)
    {
        if let Some(row) = list.row_at_index(index) {
            list.select_row(Some(&row));
        }
    }
    ctx.updating_sidebar.set(false);
}

fn select_sidebar_visual(ctx: &Ctx) {
    ctx.updating_sidebar.set(true);
    let mode = ctx.s.borrow().mode;
    let target = ctx
        .sidebar_map
        .borrow()
        .iter()
        .find(|(_, candidate)| *candidate == mode)
        .map(|(index, _)| *index)
        .and_then(|index| ctx.ui.sidebar_list.row_at_index(index));
    match target {
        Some(row) => ctx.ui.sidebar_list.select_row(Some(&row)),
        None => ctx
            .ui
            .sidebar_list
            .select_row(None::<&gtk::ListBoxRow>),
    }
    ctx.updating_sidebar.set(false);
}

fn reset_to_all(ctx: &Rc<Ctx>) {
    ctx.s.borrow_mut().mode = FilterMode::All;
    select_sidebar_visual(ctx);
    if ctx.ui.search_toggle.is_active() {
        ctx.ui.search_toggle.set_active(false);
    }
    if !ctx.ui.search_entry.text().is_empty() {
        ctx.ui.search_entry.set_text("");
    }
    refresh_list(ctx, None);
}

fn sync_busy(ctx: &Ctx) {
    let (busy, scanning, has_updates) = {
        let s = ctx.s.borrow();
        let has_updates =
            !build_update_all_plan(&s.apps, &s.config.pinned_uids).groups.is_empty();
        (s.task.is_some(), matches!(s.task, Some(TaskKind::Scan)), has_updates)
    };
    ctx.ui.refresh_button.set_sensitive(!busy);
    ctx.ui.check_updates_button.set_sensitive(!busy);
    ctx.ui.update_all_button.set_sensitive(!busy && has_updates);
    ctx.ui
        .refresh_stack
        .set_visible_child_name(if scanning { "spinner" } else { "icon" });
    for button in ctx.detail_buttons.borrow().iter() {
        button.set_sensitive(!busy);
    }
}

// ---------------------------------------------------------------------------
// Background tasks (scan / dry-run plan / uninstall)
// ---------------------------------------------------------------------------

/// Spawn `work` on a worker thread and deliver its result (or panic message)
/// back on the GTK main loop.
fn spawn_bg<T, F, D>(work: F, done: D)
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    D: FnOnce(Result<T, String>) + 'static,
{
    let (tx, rx) = mpsc::channel::<Result<T, String>>();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .map_err(|_| "background task panicked".to_string());
        let _ = tx.send(outcome);
    });
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
        Ok(outcome) => {
            if let Some(callback) = done.take() {
                callback(outcome);
            }
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => {
            if let Some(callback) = done.take() {
                callback(Err("background task stopped unexpectedly".to_string()));
            }
            glib::ControlFlow::Break
        }
    });
}

fn start_scan(ctx: &Rc<Ctx>, announce: bool) {
    {
        let s = ctx.s.borrow();
        if let Some(task) = s.task.as_ref() {
            if !matches!(task, TaskKind::Scan) {
                drop(s);
                toast(ctx, "Another operation is already in progress");
            }
            return;
        }
        let first = !s.loaded_once;
        drop(s);
        if first {
            ctx.ui.content_stack.set_visible_child_name("loading");
        }
    }
    ctx.s.borrow_mut().task = Some(TaskKind::Scan);
    sync_busy(ctx);

    let ctx_done = Rc::clone(ctx);
    spawn_bg(move || almari::scan_all(), move |outcome| match outcome {
        Ok(report) => finish_scan(&ctx_done, report, announce),
        Err(error) => {
            {
                let mut s = ctx_done.s.borrow_mut();
                s.task = None;
                if !s.loaded_once {
                    s.loaded_once = true;
                    s.visible.clear();
                }
            }
            ctx_done.ui.content_stack.set_visible_child_name("browse");
            rebuild_sidebar(&ctx_done);
            refresh_list(&ctx_done, None);
            sync_busy(&ctx_done);
            toast_high(&ctx_done, &format!("Scan failed: {error}"));
        }
    });
}

fn current_time_label() -> Option<String> {
    glib::DateTime::now_local()
        .ok()
        .and_then(|dt| dt.format("%H:%M").ok())
        .map(|s| s.to_string())
}

fn finish_scan(ctx: &Rc<Ctx>, report: almari::ScanReport, announce: bool) {
    let mut toast_message: Option<String> = None;
    let config = ctx.s.borrow().config.clone();
    {
        let mut s = ctx.s.borrow_mut();
        s.apps = report.apps;
        s.providers = report.providers;
        s.duration_ms = report.duration_ms;
        s.task = None;
        s.loaded_once = true;
        s.scanned_at = current_time_label();
        rebuild_uid_index(&mut s);

        // If the selected source disappeared after the rescan, fall back to All.
        if let FilterMode::Source(source) = s.mode {
            let present = s
                .apps
                .iter()
                .any(|app| !app.is_other && app.sources.contains(&source));
            if !present {
                s.mode = FilterMode::All;
            }
        }
        s.visible = compute_visible(
            &s.apps,
            s.mode,
            &s.query,
            &s.config.pinned_uids,
            s.sort,
        );
        if announce {
            let visible = s.apps.iter().filter(|app| !app.is_other).count();
            let seconds = s.duration_ms as f64 / 1000.0;
            toast_message = Some(format!(
                "Inventory refreshed — {} in {:.1} s",
                app_count_label(visible),
                seconds
            ));
        }
    }
    let _ = maybe_auto_snapshot(&ctx.s.borrow().apps, &config);
    ctx.ui.content_stack.set_visible_child_name("browse");
    rebuild_sidebar(ctx);
    refresh_list(ctx, None);
    sync_busy(ctx);
    if let Some(message) = toast_message {
        toast(ctx, &message);
    }
    let should_check = config.auto_check_updates && {
        let s = ctx.s.borrow();
        s.persisted
            .apps_update_check_due(now_unix(), s.config.auto_check_interval_mins)
    };
    if should_check {
        start_update_check(ctx, false);
    }
}

fn start_dry_run(ctx: &Rc<Ctx>, uid: &str) {
    if ctx.dialog_open.get() {
        return;
    }
    if let Some(task) = ctx.s.borrow().task.clone() {
        let message = match task {
            TaskKind::Scan => "Please wait for the inventory scan to finish",
            TaskKind::CheckUpdates => "An update check is already running",
            TaskKind::Update { .. } => "An update is already running",
            TaskKind::UpdateAll => "Update All is already running",
            TaskKind::Plan { .. } => "A dry-run preview is already being prepared",
            TaskKind::Uninstall { .. } => "An uninstall is already running",
        };
        toast(ctx, message);
        return;
    }
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    if !app.can_uninstall() {
        toast_high(ctx, "Almari has no uninstall command for this application");
        return;
    }

    ctx.s.borrow_mut().task = Some(TaskKind::Plan { uid: app.uid.clone() });
    sync_busy(ctx);
    toast(
        ctx,
        &format!("Running dry-run preview for {}…", truncate_chars(&app.name, 40)),
    );

    let app_for_plan = app.clone();
    let app_for_work = app.clone();
    let ctx_done = Rc::clone(ctx);
    spawn_bg(
        move || build_uninstall_plan(&app_for_work, &SystemRunner),
        move |outcome| {
            ctx_done.s.borrow_mut().task = None;
            sync_busy(&ctx_done);
            match outcome {
                Ok(plan) => show_uninstall_dialog(&ctx_done, &app_for_plan, plan),
                Err(error) => toast_high(
                    &ctx_done,
                    &format!("Couldn't prepare uninstall preview: {error}"),
                ),
            }
        },
    );
}

// ---------------------------------------------------------------------------
// Uninstall dialog
// ---------------------------------------------------------------------------

fn notice_card(
    card_css: &str,
    icon_name: &str,
    title: &str,
    title_css: &str,
    lines: &[String],
    text_css: &str,
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    card.add_css_class(card_css);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_valign(gtk::Align::Start);
    icon.set_margin_top(3);
    icon.add_css_class(title_css);
    card.append(&icon);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    col.set_hexpand(true);
    col.append(&view::wrap_label(title, &[title_css]));
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let label = view::wrap_label(trimmed, &[text_css]);
        label.set_selectable(true);
        col.append(&label);
    }
    card.append(&col);
    card
}

fn show_uninstall_dialog(ctx: &Rc<Ctx>, app: &InstalledApp, plan: UninstallPlan) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);

    let token: Option<String> = if plan.protected {
        Some(
            plan.typed_confirmation
                .clone()
                .unwrap_or_else(|| app.id.clone()),
        )
    } else {
        None
    };
    let blocked = !plan.can_uninstall;

    let dialog = adw::Dialog::builder()
        .title(format!("Uninstall {}", app.name))
        .content_width(540)
        .content_height(600)
        .can_close(true)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let dialog_toasts = adw::ToastOverlay::new();

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_vexpand(true);

    // ---- preview page -----------------------------------------------------
    let preview_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);

    let clamp = adw::Clamp::builder()
        .maximum_size(560)
        .tightening_threshold(420)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    content.set_margin_top(8);
    content.set_margin_bottom(12);
    content.set_margin_start(16);
    content.set_margin_end(16);

    // Identity
    let identity = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    let app_icon = view::app_icon(app.icon_name.as_deref(), app.app_type, 56);
    app_icon.set_valign(gtk::Align::Start);
    identity.append(&app_icon);
    let id_col = gtk::Box::new(gtk::Orientation::Vertical, 3);
    id_col.set_hexpand(true);
    id_col.append(&view::wrap_label(&app.name, &["title-3"]));
    let mut id_text = app.id.clone();
    if let Some(version) = app
        .version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        id_text.push_str("  ·  ");
        id_text.push_str(version);
    }
    if let Some(size) = app
        .size
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        id_text.push_str("  ·  ");
        id_text.push_str(size);
    }
    let id_label = gtk::Label::new(Some(&id_text));
    id_label.set_xalign(0.0);
    id_label.set_wrap(true);
    id_label.set_wrap_mode(pango::WrapMode::WordChar);
    id_label.set_selectable(true);
    id_label.add_css_class("dim-label");
    id_col.append(&id_label);
    let badges = view::badge_flow();
    for source in &app.sources {
        badges.insert(&view::source_badge(*source), -1);
    }
    badges.insert(&view::neutral_badge(app.app_type.label()), -1);
    let badge_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    badge_holder.set_margin_top(3);
    badge_holder.append(&badges);
    id_col.append(&badge_holder);
    identity.append(&id_col);
    content.append(&identity);

    // Blocked / warnings
    if !plan.can_uninstall {
        let reason = plan
            .blocked_reason
            .clone()
            .unwrap_or_else(|| "Almari cannot uninstall this application.".to_string());
        content.append(&notice_card(
            "error-card",
            "dialog-error-symbolic",
            "Uninstall blocked",
            "error-title",
            &[reason],
            "error-text",
        ));
    }
    if !plan.warnings.is_empty() {
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            "Review before uninstalling",
            "warning-title",
            &plan.warnings,
            "warning-text",
        ));
    }

    // Protected system component: typed confirmation
    let mut confirm_entry: Option<gtk::Entry> = None;
    if let Some(token) = token.as_deref() {
        let protect_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        protect_card.add_css_class("warning-card");
        let protect_head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let protect_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        protect_icon.set_valign(gtk::Align::Start);
        protect_icon.set_margin_top(2);
        protect_icon.add_css_class("warning-title");
        protect_head.append(&protect_icon);
        let protect_text = gtk::Box::new(gtk::Orientation::Vertical, 3);
        protect_text.set_hexpand(true);
        protect_text.append(&view::wrap_label(
            "Protected system component",
            &["warning-title"],
        ));
        protect_text.append(&view::wrap_label(
            &format!(
                "Uninstalling {} can break your system or desktop session. Type “{}” below to enable the uninstall button.",
                app.name, token
            ),
            &["warning-text"],
        ));
        protect_head.append(&protect_text);
        protect_card.append(&protect_head);

        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some(&format!("Type {token} to confirm")));
        entry.set_max_length(200);
        protect_card.append(&entry);
        content.append(&protect_card);
        confirm_entry = Some(entry);
    }

    // Packages that will be removed
    let section = gtk::Label::new(Some("What will be removed"));
    section.set_xalign(0.0);
    section.set_halign(gtk::Align::Start);
    section.add_css_class("preview-section-title");
    content.append(&section);

    if !plan.would_remove.is_empty() {
        let list_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        list_card.add_css_class("info-card");
        const MAX_PACKAGES: usize = 14;
        let total = plan.would_remove.len();
        for package in plan.would_remove.iter().take(MAX_PACKAGES) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = gtk::Label::new(Some(package));
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(pango::EllipsizeMode::End);
            name.set_selectable(false);
            name.add_css_class("mono");
            name.set_tooltip_text(Some(package));
            row.append(&name);
            if package.eq_ignore_ascii_case(&app.id) {
                let tag = view::neutral_badge("Target");
                tag.set_valign(gtk::Align::Center);
                row.append(&tag);
            }
            list_card.append(&row);
        }
        if total > MAX_PACKAGES {
            let more = gtk::Label::new(Some(&format!("… and {} more", total - MAX_PACKAGES)));
            more.set_xalign(0.0);
            more.add_css_class("caption-dim");
            list_card.append(&more);
        }
        if plan.additional_package_count > 0 {
            let note = view::wrap_label(
                &format!(
                    "{} additional package{} would also be removed.",
                    plan.additional_package_count,
                    if plan.additional_package_count == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
                &["caption-dim"],
            );
            list_card.append(&note);
        }
        content.append(&list_card);
    } else if plan.preview_available {
        content.append(&notice_card(
            "info-card",
            "dialog-information-symbolic",
            "Package list not reported",
            "section-heading",
            &["The dry run did not enumerate individual packages. Almari will verify the result after the command finishes.".to_string()],
            "",
        ));
    } else if plan.can_uninstall {
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            "Dry-run preview unavailable",
            "warning-title",
            &["Almari could not simulate this removal. Review the planned command and warnings carefully before continuing.".to_string()],
            "warning-text",
        ));
    }

    // Reverse dependencies / orphans
    let additional = plan.additional_packages_removed();
    if !additional.is_empty() {
        let deps_section = gtk::Label::new(Some("Reverse dependencies / orphans also removed"));
        deps_section.set_xalign(0.0);
        deps_section.set_halign(gtk::Align::Start);
        deps_section.add_css_class("preview-section-title");
        content.append(&deps_section);
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            &format!(
                "{} additional package{}",
                additional.len(),
                if additional.len() == 1 { "" } else { "s" }
            ),
            "warning-title",
            &additional,
            "warning-text",
        ));
    }

    // Leftover user data / config paths and opt-in cleanup switch
    let leftover_paths = plan.leftover_data_paths().to_vec();
    let leftover_section = gtk::Label::new(Some("User data & config"));
    leftover_section.set_xalign(0.0);
    leftover_section.set_halign(gtk::Align::Start);
    leftover_section.add_css_class("preview-section-title");
    content.append(&leftover_section);
    if leftover_paths.is_empty() {
        content.append(&notice_card(
            "info-card",
            "dialog-information-symbolic",
            "No leftover data detected",
            "section-heading",
            &["No user config, data or cache directories were found for this application.".to_string()],
            "",
        ));
    } else {
        let path_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        path_card.add_css_class("info-card");
        for path in leftover_paths.iter().take(12) {
            let row = gtk::Label::new(Some(&path.display().to_string()));
            row.set_xalign(0.0);
            row.set_wrap(true);
            row.set_wrap_mode(pango::WrapMode::WordChar);
            row.set_selectable(true);
            row.add_css_class("mono");
            path_card.append(&row);
        }
        if leftover_paths.len() > 12 {
            let more = gtk::Label::new(Some(&format!(
                "… and {} more",
                leftover_paths.len() - 12
            )));
            more.set_xalign(0.0);
            more.add_css_class("caption-dim");
            path_card.append(&more);
        }
        content.append(&path_card);
    }
    let purge_row = adw::ActionRow::builder()
        .title("Also remove user data/config")
        .subtitle(if leftover_paths.is_empty() {
            "No detected paths to clean up"
        } else {
            "Moves the listed paths to Trash after a successful uninstall"
        })
        .build();
    purge_row.set_activatable(false);
    let purge_switch = gtk::Switch::builder()
        .active(false)
        .valign(gtk::Align::Center)
        .sensitive(!leftover_paths.is_empty())
        .build();
    purge_row.add_suffix(&purge_switch);
    let purge_group = adw::PreferencesGroup::new();
    purge_group.add(&purge_row);
    content.append(&purge_group);

    // Planned command
    let command_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    command_card.add_css_class("info-card");
    let command_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let command_caption = gtk::Label::new(Some("PLANNED COMMAND"));
    command_caption.set_xalign(0.0);
    command_caption.set_hexpand(true);
    command_caption.add_css_class("field-caption");
    command_header.append(&command_caption);
    let copy_button = gtk::Button::from_icon_name("edit-copy-symbolic");
    copy_button.add_css_class("flat");
    copy_button.set_valign(gtk::Align::Center);
    copy_button.set_tooltip_text(Some("Copy command"));
    let command_text = plan.shell_command();
    {
        let overlay_copy = dialog_toasts.clone();
        let command_copy = command_text.clone();
        copy_button.connect_clicked(move |_| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&command_copy);
                let t = adw::Toast::new("Copied to clipboard");
                t.set_timeout(2);
                overlay_copy.add_toast(t);
            }
        });
    }
    command_header.append(&copy_button);
    command_card.append(&command_header);
    let command_label = gtk::Label::new(Some(&command_text));
    command_label.set_xalign(0.0);
    command_label.set_wrap(true);
    command_label.set_wrap_mode(pango::WrapMode::WordChar);
    command_label.set_selectable(true);
    command_label.add_css_class("mono");
    command_label.add_css_class("command-text");
    command_card.append(&command_label);
    content.append(&command_card);

    // Dry-run output
    let dry_output = plan.dry_run_output.trim();
    if !dry_output.is_empty() {
        let status = match (plan.dry_run_succeeded, plan.dry_run_exit_code) {
            (true, _) => "succeeded".to_string(),
            (false, Some(code)) => format!("failed, exit {code}"),
            (false, None) => "failed".to_string(),
        };
        let expander = gtk::Expander::new(Some(&format!("Dry-run output ({status})")));
        let text_view = gtk::TextView::new();
        text_view.set_editable(false);
        text_view.set_cursor_visible(false);
        text_view.set_wrap_mode(gtk::WrapMode::WordChar);
        text_view.set_monospace(true);
        text_view.set_left_margin(10);
        text_view.set_right_margin(10);
        text_view.set_top_margin(8);
        text_view.set_bottom_margin(8);
        text_view.buffer().set_text(dry_output);
        let output_scroll = gtk::ScrolledWindow::new();
        output_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        output_scroll.set_propagate_natural_height(true);
        output_scroll.set_max_content_height(140);
        output_scroll.set_child(Some(&text_view));
        output_scroll.add_css_class("info-card");
        expander.set_child(Some(&output_scroll));
        content.append(&expander);
    }

    // Assemble preview page + footer
    clamp.set_child(Some(&content));
    scroller.set_child(Some(&clamp));
    preview_box.append(&scroller);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.set_halign(gtk::Align::End);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(16);
    footer.set_margin_end(16);
    let cancel_button = gtk::Button::with_label("Cancel");
    let uninstall_button = gtk::Button::builder()
        .label(if plan.protected {
            "Uninstall anyway"
        } else {
            "Uninstall"
        })
        .build();
    uninstall_button.add_css_class("pill");
    uninstall_button.add_css_class("destructive-action");
    if blocked {
        uninstall_button.set_sensitive(false);
        uninstall_button.set_tooltip_text(Some(
            "Almari cannot uninstall this application",
        ));
    } else if token.is_none() {
        uninstall_button.set_sensitive(true);
    } else {
        uninstall_button.set_sensitive(false);
    }
    footer.append(&cancel_button);
    footer.append(&uninstall_button);
    preview_box.append(&footer);
    stack.add_named(&preview_box, Some("preview"));

    // ---- progress page ----------------------------------------------------
    let progress_description = if plan.source.needs_system_uninstall() {
        "Almari is running the removal with administrator privileges via pkexec. Enter your password in the authentication dialog if prompted."
    } else {
        "Almari is running the uninstall command. This can take a moment."
    };
    let progress_page = adw::StatusPage::builder()
        .title(format!("Removing {}…", app.name))
        .description(progress_description)
        .build();
    progress_page.set_vexpand(true);
    progress_page.set_hexpand(true);
    let progress_spinner = gtk::Spinner::builder()
        .spinning(true)
        .width_request(36)
        .height_request(36)
        .build();
    progress_page.set_child(Some(&progress_spinner));
    stack.add_named(&progress_page, Some("progress"));
    stack.set_visible_child_name("preview");

    toolbar.set_content(Some(&stack));
    dialog_toasts.set_child(Some(&toolbar));
    dialog.set_child(Some(&dialog_toasts));

    // ---- signals ----------------------------------------------------------
    {
        let dialog_close = dialog.clone();
        cancel_button.connect_clicked(move |_| {
            dialog_close.close();
        });
    }

    if let (Some(entry), Some(token)) = (confirm_entry.as_ref(), token.as_deref()) {
        let button = uninstall_button.clone();
        let token = token.to_string();
        entry.connect_changed(move |entry| {
            let text = entry.text();
            let trimmed = text.trim();
            let complete = trimmed == token;
            if !blocked {
                button.set_sensitive(complete);
            }
            entry.remove_css_class("error");
            if !trimmed.is_empty() && !complete && !token.starts_with(trimmed) {
                entry.add_css_class("error");
            }
        });
    }

    {
        let ctx_click = Rc::clone(ctx);
        let app_click = app.clone();
        let plan_click = plan.clone();
        let token_click = token.clone();
        let entry_click = confirm_entry.clone();
        let dialog_click = dialog.clone();
        let header_click = header.clone();
        let stack_click = stack.clone();
        let uninstall_click = uninstall_button.clone();
        let cancel_click = cancel_button.clone();
        let purge_click = purge_switch.clone();
        uninstall_button.connect_clicked(move |_| {
            if ctx_click.s.borrow().task.is_some() {
                return;
            }
            if !plan_click.can_uninstall {
                return;
            }
            let typed: Option<String> = match (&token_click, &entry_click) {
                (Some(expected), Some(entry)) => {
                    let text = entry.text().trim().to_string();
                    if &text != expected {
                        return;
                    }
                    Some(text)
                }
                _ => None,
            };

            dialog_click.set_can_close(false);
            header_click.set_show_end_title_buttons(false);
            stack_click.set_visible_child_name("progress");
            uninstall_click.set_sensitive(false);
            cancel_click.set_sensitive(false);

            ctx_click.s.borrow_mut().task = Some(TaskKind::Uninstall {
                uid: app_click.uid.clone(),
            });
            sync_busy(&ctx_click);

            let ctx_done = Rc::clone(&ctx_click);
            let app_run = app_click.clone();
            let app_report = app_click.clone();
            let plan_run = plan_click.clone();
            let dialog_run = dialog_click.clone();
            let purge_data = purge_click.is_active() && !leftover_paths.is_empty();
            spawn_bg(
                move || {
                    execute_uninstall_with_options(
                        &app_run,
                        &plan_run,
                        typed.as_deref(),
                        Arc::new(SystemRunner),
                        purge_data,
                    )
                },
                move |outcome| {
                    dialog_run.force_close();
                    ctx_done.s.borrow_mut().task = None;
                    sync_busy(&ctx_done);
                    match outcome {
                        Err(error) => show_alert(
                            &ctx_done,
                            "Uninstall failed",
                            &format!(
                                "The uninstall task for {} could not be completed: {error}",
                                app_report.name
                            ),
                        ),
                        Ok(result) => handle_uninstall_result(&ctx_done, &app_report, result),
                    }
                },
            );
        });
    }

    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }

    dialog.present(Some(&ctx.ui.window));
}

fn handle_uninstall_result(ctx: &Rc<Ctx>, app: &InstalledApp, result: UninstallResult) {
    if result.cancelled {
        let detail = result.verification_note.as_deref().unwrap_or("");
        let message = if detail.contains("authorization") {
            format!("Uninstall cancelled — authentication was dismissed")
        } else {
            let stderr = result.stderr.trim();
            if stderr.is_empty() {
                "Uninstall cancelled".to_string()
            } else {
                format!("Uninstall cancelled — {}", summarize_line(stderr, 80))
            }
        };
        toast(ctx, &message);
        return;
    }

    if result.success {
        let purge_note = result.purge_note.clone();
        match result.verified_removed {
            Some(true) => toast(ctx, &format!("Uninstalled {}", app.name)),
            Some(false) => toast_high(
                ctx,
                &format!(
                    "Command finished, but {} still appears in the inventory",
                    app.name
                ),
            ),
            None => {
                let note = result
                    .verification_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty());
                match note {
                    Some(note) => toast(
                        ctx,
                        &format!("Uninstalled {} — {}", app.name, summarize_line(note, 80)),
                    ),
                    None => toast(ctx, &format!("Uninstalled {}", app.name)),
                }
            }
        }
        if let Some(note) = purge_note.filter(|note| !note.trim().is_empty()) {
            toast(ctx, &format!("Data cleanup: {note}"));
        }
        start_scan(ctx, false);
        return;
    }

    let summary = result.summary();
    let mut body = String::new();
    let mut details = String::new();
    let stderr = result.stderr.trim();
    let stdout = result.stdout.trim();
    if !stderr.is_empty() {
        details.push_str(stderr);
    }
    if !stdout.is_empty() && stdout != stderr {
        if !details.is_empty() {
            details.push_str("\n\n");
        }
        details.push_str(stdout);
    }
    if !details.is_empty() {
        body.push_str(&tail_chars(&details, 1400));
    }
    if let Some(note) = result
        .verification_note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(note);
    }
    if body.is_empty() {
        body.push_str("The package manager did not provide any output.");
    }
    show_alert(
        ctx,
        &format!("Couldn't uninstall {}", app.name),
        &format!("{summary}\n\n{body}"),
    );
}

fn show_alert(ctx: &Rc<Ctx>, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
    dialog.set_default_response(Some("close"));
    let ctx_closed = Rc::clone(ctx);
    ctx.dialog_open.set(true);
    dialog.connect_closed(move |_| {
        ctx_closed.dialog_open.set(false);
    });
    dialog.present(Some(&ctx.ui.window));
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

fn export_dialog_spec(format: ExportFormat) -> (&'static str, String, &'static str, &'static str, &'static str) {
    match format {
        ExportFormat::Json => (
            "Export applications as JSON",
            format!("almari-applications-{}.json", timestamp_compact()),
            "json",
            "JSON files (*.json)",
            "application/json",
        ),
        ExportFormat::Csv => (
            "Export applications as CSV",
            format!("almari-applications-{}.csv", timestamp_compact()),
            "csv",
            "CSV files (*.csv)",
            "text/csv",
        ),
        ExportFormat::Markdown => (
            "Export applications as Markdown",
            format!("almari-applications-{}.md", timestamp_compact()),
            "md",
            "Markdown files (*.md)",
            "text/markdown",
        ),
        ExportFormat::Script => (
            "Export reinstall shell script",
            format!("almari-reinstall-{}.sh", timestamp_compact()),
            "sh",
            "Shell scripts (*.sh)",
            "application/x-shellscript",
        ),
    }
}

fn start_export(ctx: &Rc<Ctx>, format: ExportFormat) {
    if ctx.dialog_open.get() {
        return;
    }
    let apps: Vec<InstalledApp> = {
        let s = ctx.s.borrow();
        s.visible
            .iter()
            .filter_map(|&index| s.apps.get(index).cloned())
            .collect()
    };
    if apps.is_empty() {
        toast(ctx, "Nothing to export — the current view is empty");
        return;
    }

    let (title, default_name, extension, filter_name, mime) = export_dialog_spec(format);

    let file_dialog = gtk::FileDialog::builder()
        .title(title)
        .initial_name(&default_name)
        .modal(true)
        .build();

    let format_filter = gtk::FileFilter::new();
    format_filter.set_name(Some(filter_name));
    format_filter.add_suffix(extension);
    format_filter.add_mime_type(mime);
    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some("All files"));
    all_filter.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&format_filter);
    filters.append(&all_filter);
    file_dialog.set_filters(Some(&filters));
    file_dialog.set_default_filter(Some(&format_filter));

    let ctx_done = Rc::clone(ctx);
    file_dialog.save(
        Some(&ctx.ui.window),
        None::<&gio::Cancellable>,
        move |result| match result {
            Ok(file) => {
                let Some(mut path) = file.path() else {
                    toast_high(&ctx_done, "Export failed: the selected location is not a local file");
                    return;
                };
                if path.extension().is_none() {
                    path.set_extension(extension);
                }
                let payload = export_inventory(&apps, format);
                match write_export(&path, &payload, format) {
                    Ok(()) => {
                        let file_name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        let message = format!(
                            "Exported {} as {} to {}",
                            app_count_label(apps.len()),
                            format.as_str(),
                            truncate_chars(&file_name, 44)
                        );
                        toast(&ctx_done, &message);
                    }
                    Err(error) => {
                        toast_high(&ctx_done, &format!("Export failed: {error}"));
                    }
                }
            }
            Err(error) => {
                if error.matches(gtk::DialogError::Dismissed) {
                    return;
                }
                toast_high(&ctx_done, &format!("Export failed: {error}"));
            }
        },
    );
}

fn timestamp_compact() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|dt| dt.format("%Y%m%d-%H%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "export".to_string())
}

// ---------------------------------------------------------------------------
// v0.2.0: updates, pinning, self-update, snapshots, guide, preferences
// ---------------------------------------------------------------------------

fn persist_state_update<F>(ctx: &Rc<Ctx>, update: F)
where
    F: FnOnce(&mut AlmariState),
{
    let mut state = load_state();
    update(&mut state);
    if let Err(err) = save_state(&state) {
        toast_high(ctx, &format!("Could not save Almari state: {err}"));
    }
    ctx.s.borrow_mut().persisted = state;
}

fn app_data_paths(app: &InstalledApp) -> Vec<PathBuf> {
    let mut paths = detect_leftover_paths(app);
    for path in &app.data_paths {
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    paths
}

fn toggle_pin(ctx: &Rc<Ctx>, uid: &str) {
    let (was_pinned, mut config) = {
        let s = ctx.s.borrow();
        (s.config.is_pinned(uid), s.config.clone())
    };
    if was_pinned {
        config.unpin(uid);
    } else {
        config.pin(uid);
    }
    match save_config(&config) {
        Ok(()) => {
            ctx.s.borrow_mut().config = config;
            toast(
                ctx,
                if was_pinned {
                    "Unpinned — Update All will include it again"
                } else {
                    "Pinned — Update All will skip it"
                },
            );
            sync_busy(ctx);
            rebuild_sidebar(ctx);
            refresh_list(ctx, Some(uid.to_string()));
        }
        Err(err) => toast_high(ctx, &format!("Could not save pin: {err}")),
    }
}

fn start_update_check(ctx: &Rc<Ctx>, announce: bool) {
    {
        let s = ctx.s.borrow();
        if s.task.is_some() {
            drop(s);
            if announce {
                toast(ctx, "Another operation is already in progress");
            }
            return;
        }
    }
    ctx.s.borrow_mut().task = Some(TaskKind::CheckUpdates);
    sync_busy(ctx);
    if announce {
        toast(ctx, "Checking for updates across providers…");
    }
    let mut apps = ctx.s.borrow().apps.clone();
    let ctx_done = Rc::clone(ctx);
    spawn_bg(
        move || {
            let report = check_all_updates(&mut apps, Arc::new(SystemRunner));
            (apps, report)
        },
        move |outcome| {
            ctx_done.s.borrow_mut().task = None;
            match outcome {
                Ok((apps, report)) => {
                    {
                        let mut s = ctx_done.s.borrow_mut();
                        s.apps = apps;
                        rebuild_uid_index(&mut s);
                    }
                    persist_state_update(&ctx_done, |state| {
                        state.mark_apps_update_check(now_unix());
                    });
                    rebuild_sidebar(&ctx_done);
                    refresh_list(&ctx_done, None);
                    sync_busy(&ctx_done);

                    // Avoid an automatic update/scan/check retry loop when a
                    // configured auto-update command keeps failing (or the
                    // check interval is set to zero).
                    let auto_guard_ok = ctx_done
                        .s
                        .borrow()
                        .last_auto_update
                        .map(|at| at.elapsed() >= Duration::from_secs(600))
                        .unwrap_or(true);
                    let auto_plan = if auto_guard_ok {
                        let s = ctx_done.s.borrow();
                        auto_update_plan(&s.apps, &s.config)
                    } else {
                        Default::default()
                    };
                    if !auto_plan.groups.is_empty() {
                        let count = auto_plan.update_count;
                        ctx_done.s.borrow_mut().last_auto_update =
                            Some(std::time::Instant::now());
                        toast(
                            &ctx_done,
                            &format!("Auto-updating {count} configured update(s)…"),
                        );
                        run_update_all_plan(&ctx_done, auto_plan, false);
                    } else if announce {
                        if report.updates_found == 0 {
                            toast(&ctx_done, "All applications are up to date");
                        } else if report.errors.is_empty() {
                            toast(
                                &ctx_done,
                                &format!(
                                    "{} update(s) available across {} provider(s)",
                                    report.updates_found, report.providers_checked
                                ),
                            );
                        } else {
                            toast(
                                &ctx_done,
                                &format!(
                                    "{} update(s) available — {} provider warning(s)",
                                    report.updates_found,
                                    report.errors.len()
                                ),
                            );
                        }
                    }
                }
                Err(error) => {
                    sync_busy(&ctx_done);
                    toast_high(&ctx_done, &format!("Update check failed: {error}"));
                }
            }
        },
    );
}

fn show_single_update_dialog(ctx: &Rc<Ctx>, uid: &str) {
    if ctx.dialog_open.get() {
        return;
    }
    if let Some(task) = ctx.s.borrow().task.clone() {
        let message = match task {
            TaskKind::Scan => "Please wait for the inventory scan to finish",
            TaskKind::CheckUpdates => "An update check is running — try again once it finishes",
            TaskKind::Update { .. } => "An update is already running",
            TaskKind::UpdateAll => "Update All is already running",
            TaskKind::Plan { .. } => "A dry-run preview is being prepared",
            TaskKind::Uninstall { .. } => "An uninstall is running",
        };
        toast(ctx, message);
        return;
    }
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    let plan = build_update_plan(&app, &ctx.s.borrow().config);
    if !plan.can_update {
        toast_high(
            ctx,
            &plan
                .blocked_reason
                .clone()
                .unwrap_or_else(|| "No update command is available".to_string()),
        );
        return;
    }
    ctx.dialog_open.set(true);

    let dialog = adw::Dialog::builder()
        .title(format!("Update {}", plan.name))
        .content_width(520)
        .content_height(460)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(16);
    content.set_margin_end(16);

    let version_line = format!(
        "{}  →  {}",
        plan.current_version.as_deref().unwrap_or("—"),
        plan.available_version.as_deref().unwrap_or("latest")
    );
    content.append(&view::wrap_label(&version_line, &["title-2"]));

    let scope = plan
        .source
        .label()
        .to_string();
    content.append(&view::wrap_label(
        &format!("Source: {scope}"),
        &["dim-label"],
    ));

    let command_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    command_card.add_css_class("info-card");
    let caption = gtk::Label::new(Some("UPDATE COMMAND"));
    caption.set_xalign(0.0);
    caption.add_css_class("field-caption");
    command_card.append(&caption);
    let command_label = gtk::Label::new(Some(&plan.shell_command()));
    command_label.set_xalign(0.0);
    command_label.set_wrap(true);
    command_label.set_wrap_mode(pango::WrapMode::WordChar);
    command_label.set_selectable(true);
    command_label.add_css_class("mono");
    command_card.append(&command_label);
    if let Some(dry) = plan.dry_run_shell_command() {
        let dry_label = gtk::Label::new(Some(&format!("Dry-run: {dry}")));
        dry_label.set_xalign(0.0);
        dry_label.set_wrap(true);
        dry_label.set_wrap_mode(pango::WrapMode::WordChar);
        dry_label.set_selectable(true);
        dry_label.add_css_class("caption-dim");
        command_card.append(&dry_label);
    }
    content.append(&command_card);

    let elevation = if plan.requires_elevation {
        "This command asks for administrator privileges via pkexec (Polkit) for this single command only."
    } else {
        "This update runs in your user session without administrator privileges."
    };
    content.append(&view::wrap_label(elevation, &["caption-dim"]));

    if plan.pinned {
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            "Pinned application",
            "warning-title",
            &["This app is pinned, so Update All skips it. This explicit single update will still proceed.".to_string()],
            "warning-text",
        ));
    }
    if !plan.warnings.is_empty() {
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            "Review before updating",
            "warning-title",
            &plan.warnings,
            "warning-text",
        ));
    }

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&content));
    toolbar.set_content(Some(&scroller));

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.set_halign(gtk::Align::End);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(16);
    footer.set_margin_end(16);
    let cancel_button = gtk::Button::with_label("Cancel");
    let update_button = gtk::Button::with_label("Update");
    update_button.add_css_class("pill");
    update_button.add_css_class("suggested-action");
    footer.append(&cancel_button);
    footer.append(&update_button);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&toolbar);
    root.append(&footer);
    dialog.set_child(Some(&root));

    {
        let dialog_close = dialog.clone();
        cancel_button.connect_clicked(move |_| {
            dialog_close.close();
        });
    }
    {
        let ctx_click = Rc::clone(ctx);
        let dialog_click = dialog.clone();
        let plan_click = plan.clone();
        update_button.connect_clicked(move |_| {
            if ctx_click.s.borrow().task.is_some() {
                return;
            }
            dialog_click.close();
            let uid = plan_click.uid.clone();
            ctx_click.s.borrow_mut().task = Some(TaskKind::Update { uid });
            sync_busy(&ctx_click);
            let ctx_done = Rc::clone(&ctx_click);
            let plan_run = plan_click.clone();
            let plan_name = plan_click.name.clone();
            spawn_bg(
                move || execute_update(&plan_run, Arc::new(SystemRunner)),
                move |outcome| {
                    ctx_done.s.borrow_mut().task = None;
                    sync_busy(&ctx_done);
                    match outcome {
                        Ok(result) => {
                            if result.success && !result.cancelled {
                                toast(
                                    &ctx_done,
                                    &format!("{}: {}", plan_name, result.summary()),
                                );
                            } else if result.cancelled {
                                toast(
                                    &ctx_done,
                                    &format!("Update of {} was cancelled", plan_name),
                                );
                            } else {
                                toast_high(
                                    &ctx_done,
                                    &format!(
                                        "Update of {} failed: {}",
                                        plan_name,
                                        result.summary()
                                    ),
                                );
                            }
                        }
                        Err(error) => {
                            toast_high(&ctx_done, &format!("Update failed: {error}"));
                        }
                    }
                    start_scan(&ctx_done, false);
                },
            );
        });
    }
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn run_update_all_plan(ctx: &Rc<Ctx>, plan: UpdateAllPlan, interactive: bool) {
    if ctx.s.borrow().task.is_some() {
        return;
    }
    let group_count = plan.groups.len();
    let update_count = plan.update_count;
    let commands: Vec<String> = plan
        .groups
        .iter()
        .map(|group| {
            let scope = group
                .container
                .clone()
                .map(|container| format!("Distrobox · {container}"))
                .unwrap_or_else(|| group.source.label().to_string());
            format!("{scope}: {}", group.shell_command())
        })
        .collect();
    ctx.s.borrow_mut().task = Some(TaskKind::UpdateAll);
    sync_busy(ctx);
    let ctx_done = Rc::clone(ctx);
    spawn_bg(
        move || execute_update_all(&plan, Arc::new(SystemRunner)),
        move |outcome| {
            ctx_done.s.borrow_mut().task = None;
            sync_busy(&ctx_done);
            match outcome {
                Ok(results) => {
                    let succeeded = results
                        .iter()
                        .filter(|result| result.success && !result.cancelled)
                        .count();
                    if succeeded == group_count {
                        toast(
                            &ctx_done,
                            &format!(
                                "Update All finished — {} update(s) in {} group(s)",
                                update_count, group_count
                            ),
                        );
                    } else {
                        let mut detail = format!(
                            "{succeeded} of {group_count} provider group(s) succeeded."
                        );
                        for (command, result) in commands.iter().zip(results.iter()) {
                            if !(result.success && !result.cancelled) {
                                detail.push_str(&format!(
                                    "\n\n$ {command}\n{}",
                                    result.summary()
                                ));
                                let stderr = result.stderr.trim();
                                if !stderr.is_empty() {
                                    detail.push('\n');
                                    detail.push_str(&tail_chars(stderr, 600));
                                }
                            }
                        }
                        if interactive {
                            show_alert(&ctx_done, "Update All incomplete", &detail);
                        } else {
                            toast_high(
                                &ctx_done,
                                &format!("Auto-update incomplete: {succeeded}/{group_count} group(s) succeeded"),
                            );
                        }
                    }
                }
                Err(error) => {
                    toast_high(&ctx_done, &format!("Update All failed: {error}"));
                }
            }
            start_scan(&ctx_done, false);
        },
    );
}

fn show_update_all_dialog(ctx: &Rc<Ctx>) {
    if ctx.dialog_open.get() {
        return;
    }
    if let Some(task) = ctx.s.borrow().task.clone() {
        let message = match task {
            TaskKind::Scan => "Please wait for the inventory scan to finish",
            TaskKind::CheckUpdates => "An update check is running — try again once it finishes",
            TaskKind::Update { .. } => "An update is already running",
            TaskKind::UpdateAll => "Update All is already running",
            TaskKind::Plan { .. } => "A dry-run preview is being prepared",
            TaskKind::Uninstall { .. } => "An uninstall is running",
        };
        toast(ctx, message);
        return;
    }
    let plan = {
        let s = ctx.s.borrow();
        build_update_all_plan(&s.apps, &s.config.pinned_uids)
    };
    if plan.groups.is_empty() {
        toast(ctx, "No updates are available — use Check Updates first");
        return;
    }
    ctx.dialog_open.set(true);

    let dialog = adw::Dialog::builder()
        .title("Update All")
        .content_width(560)
        .content_height(540)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(16);
    content.set_margin_end(16);

    content.append(&view::wrap_label(
        &format!(
            "{} update(s) grouped into {} provider command(s). Pinned applications are skipped.",
            plan.update_count,
            plan.groups.len()
        ),
        &["dim-label"],
    ));

    for group in &plan.groups {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 5);
        card.add_css_class("info-card");
        let scope = group
            .container
            .as_deref()
            .map(|container| format!("Distrobox container · {container}"))
            .unwrap_or_else(|| group.source.label().to_string());
        card.append(&view::wrap_label(
            &format!("{scope} — {}", group.app_names.join(", ")),
            &["section-heading"],
        ));
        let cmd = gtk::Label::new(Some(&group.shell_command()));
        cmd.set_xalign(0.0);
        cmd.set_wrap(true);
        cmd.set_wrap_mode(pango::WrapMode::WordChar);
        cmd.set_selectable(true);
        cmd.add_css_class("mono");
        cmd.add_css_class("command-text");
        card.append(&cmd);
        if let Some(dry) = group.dry_run_shell_command() {
            let dry_label = gtk::Label::new(Some(&format!("Dry-run: {dry}")));
            dry_label.set_xalign(0.0);
            dry_label.set_wrap(true);
            dry_label.set_wrap_mode(pango::WrapMode::WordChar);
            dry_label.set_selectable(true);
            dry_label.add_css_class("caption-dim");
            card.append(&dry_label);
        }
        for warning in &group.warnings {
            card.append(&view::wrap_label(
                &format!("⚠ {warning}"),
                &["warning-text"],
            ));
        }
        content.append(&card);
    }
    if !plan.skipped_pinned.is_empty() {
        content.append(&view::wrap_label(
            &format!("Skipped pinned: {}", plan.skipped_pinned.join(", ")),
            &["caption-dim"],
        ));
    }
    for warning in &plan.warnings {
        content.append(&notice_card(
            "warning-card",
            "dialog-warning-symbolic",
            "Review before updating",
            "warning-title",
            std::slice::from_ref(warning),
            "warning-text",
        ));
    }

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.set_halign(gtk::Align::End);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(16);
    footer.set_margin_end(16);
    let cancel_button = gtk::Button::with_label("Cancel");
    let confirm_button = gtk::Button::with_label("Update All");
    confirm_button.add_css_class("pill");
    confirm_button.add_css_class("suggested-action");
    footer.append(&cancel_button);
    footer.append(&confirm_button);

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&content));
    toolbar.set_content(Some(&scroller));

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&toolbar);
    root.append(&footer);
    dialog.set_child(Some(&root));

    {
        let dialog_close = dialog.clone();
        cancel_button.connect_clicked(move |_| {
            dialog_close.close();
        });
    }
    {
        let ctx_click = Rc::clone(ctx);
        let dialog_click = dialog.clone();
        let plan_click = plan.clone();
        confirm_button.connect_clicked(move |_| {
            if ctx_click.s.borrow().task.is_some() {
                return;
            }
            dialog_click.close();
            run_update_all_plan(&ctx_click, plan_click.clone(), true);
        });
    }
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn start_self_update_check(ctx: &Rc<Ctx>) {
    let enabled = ctx.s.borrow().config.auto_check_self_update;
    if !enabled {
        return;
    }
    let ctx_done = Rc::clone(ctx);
    spawn_bg(
        move || check_self_update(false),
        move |outcome| {
            if let Ok(Ok(status)) = outcome {
                finish_self_update_status(&ctx_done, status);
            }
        },
    );
}

fn finish_self_update_status(ctx: &Rc<Ctx>, status: SelfUpdateStatus) {
    if !status.update_available {
        return;
    }
    let auto = {
        let s = ctx.s.borrow();
        should_auto_apply(&s.config, &status)
    };
    ctx.s.borrow_mut().self_update = Some(status.clone());
    if auto {
        start_self_update_apply(ctx, status);
        return;
    }
    let button_label = if status.can_self_apply() {
        "Update Almari"
    } else {
        "View Command"
    };
    ctx.ui.banner.set_button_label(Some(button_label));
    ctx.ui.banner.set_title(&format!(
        "Almari v{} is available — you have v{}.",
        status.latest_version, status.current_version
    ));
    ctx.ui.banner.set_revealed(true);
}

fn start_self_update_apply(ctx: &Rc<Ctx>, status: SelfUpdateStatus) {
    if ctx.self_updating.get() {
        return;
    }
    ctx.self_updating.set(true);
    let ctx_done = Rc::clone(ctx);
    spawn_bg(
        move || apply_self_update(&status, Arc::new(SystemRunner)),
        move |outcome| {
            ctx_done.self_updating.set(false);
            match outcome {
                Ok(Ok(outcome)) => {
                    let message = outcome.message().to_string();
                    if outcome.updated() {
                        ctx_done.ui.banner.set_revealed(false);
                        ctx_done.s.borrow_mut().self_update = None;
                        toast(&ctx_done, &message);
                    } else {
                        show_alert(&ctx_done, "Update Almari", &message);
                    }
                }
                Ok(Err(error)) => {
                    toast_high(&ctx_done, &format!("Almari self-update failed: {error}"));
                }
                Err(error) => {
                    toast_high(&ctx_done, &format!("Almari self-update failed: {error}"));
                }
            }
        },
    );
}

fn show_self_update_command(ctx: &Rc<Ctx>, status: &SelfUpdateStatus) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    let command = status
        .manual_upgrade_command()
        .unwrap_or_else(|| "Use your package manager to upgrade almari".to_string());

    let dialog = adw::Dialog::builder()
        .title("Update Almari")
        .content_width(500)
        .content_height(300)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(16);
    content.set_margin_end(16);
    content.append(&view::wrap_label(
        &format!(
            "Almari v{} is installed via {}. Almari never overwrites system-managed binaries; upgrade it with your package manager.",
            status.current_version,
            status.install_method.label()
        ),
        &[],
    ));
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("info-card");
    let caption = gtk::Label::new(Some("UPGRADE COMMAND"));
    caption.set_xalign(0.0);
    caption.add_css_class("field-caption");
    card.append(&caption);
    let command_label = gtk::Label::new(Some(&command));
    command_label.set_xalign(0.0);
    command_label.set_wrap(true);
    command_label.set_wrap_mode(pango::WrapMode::WordChar);
    command_label.set_selectable(true);
    command_label.add_css_class("mono");
    card.append(&command_label);
    content.append(&card);

    toolbar.set_content(Some(&content));

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.set_halign(gtk::Align::End);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(16);
    footer.set_margin_end(16);
    let copy_button = gtk::Button::with_label("Copy Uninstall Command");
    let close_button = gtk::Button::with_label("Close");
    close_button.add_css_class("suggested-action");
    footer.append(&copy_button);
    footer.append(&close_button);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&toolbar);
    root.append(&footer);
    dialog.set_child(Some(&root));

    {
        let c = Rc::clone(ctx);
        let text = command.clone();
        copy_button.connect_clicked(move |_| c.copy_text(&text));
    }
    {
        let d = dialog.clone();
        close_button.connect_clicked(move |_| {
            d.close();
        });
    }
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn save_current_snapshot(ctx: &Rc<Ctx>) {
    let apps = ctx.s.borrow().apps.clone();
    if apps.is_empty() {
        toast(ctx, "No applications to snapshot yet");
        return;
    }
    match save_snapshot(&apps, Some("manual")) {
        Ok(path) => {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            toast(
                ctx,
                &format!("Snapshot saved: {} ({} apps)", truncate_chars(&name, 44), apps.len()),
            );
        }
        Err(err) => toast_high(ctx, &format!("Could not save snapshot: {err}")),
    }
}

fn show_diff_dialog(ctx: &Rc<Ctx>) {
    if ctx.dialog_open.get() {
        return;
    }
    let (title, baseline) = match resolve_snapshot(None) {
        Ok(saved) => {
            let apps = ctx.s.borrow().apps.clone();
            let diff = diff_snapshot_against_current(&saved.snapshot, &apps);
            let text = format_diff(&diff, &saved.file_name, "current inventory");
            (format!("Snapshot diff — {}", saved.file_name), text)
        }
        Err(_) => (
            "Snapshot diff".to_string(),
            "No snapshots saved yet.\n\nUse the menu item “Save Snapshot” to save the current inventory, then open View Diff again to compare."
                .to_string(),
        ),
    };
    show_text_dialog(ctx, "Snapshot diff", &title, &baseline, 640, 560);
}

fn show_text_dialog(
    ctx: &Rc<Ctx>,
    window_title: &str,
    heading: &str,
    text: &str,
    width: i32,
    height: i32,
) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    let dialog = adw::Dialog::builder()
        .title(window_title)
        .content_width(width)
        .content_height(height)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(16);
    root.set_margin_end(16);
    root.append(&view::wrap_label(heading, &["title-3"]));

    let text_view = gtk::TextView::new();
    text_view.set_editable(false);
    text_view.set_cursor_visible(false);
    text_view.set_wrap_mode(gtk::WrapMode::WordChar);
    text_view.set_monospace(true);
    text_view.set_left_margin(10);
    text_view.set_right_margin(10);
    text_view.set_top_margin(8);
    text_view.set_bottom_margin(8);
    text_view.buffer().set_text(text);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&text_view));
    scroller.add_css_class("info-card");
    root.append(&scroller);

    toolbar.set_content(Some(&root));
    dialog.set_child(Some(&toolbar));
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn add_preference_switch<F>(
    group: &adw::PreferencesGroup,
    ctx: &Rc<Ctx>,
    title: &str,
    subtitle: &str,
    initial: bool,
    apply: F,
) where
    F: Fn(&mut AlmariConfig, bool) + 'static,
{
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .subtitle_lines(0)
        .build();
    row.set_activatable(false);
    let switch = gtk::Switch::builder()
        .active(initial)
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&switch);
    group.add(&row);

    let c = Rc::clone(ctx);
    switch.connect_active_notify(move |switch| {
        let config = {
            let mut s = c.s.borrow_mut();
            apply(&mut s.config, switch.is_active());
            s.config.clone()
        };
        if let Err(err) = save_config(&config) {
            toast_high(&c, &format!("Could not save preferences: {err}"));
        }
        sync_busy(&c);
        rebuild_sidebar(&c);
        refresh_list(&c, None);
    });
}

fn show_preferences_dialog(ctx: &Rc<Ctx>) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    let config = ctx.s.borrow().config.clone();

    let dialog = adw::Dialog::builder()
        .title("Preferences")
        .content_width(560)
        .content_height(560)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let page = adw::PreferencesPage::new();
    page.set_margin_top(8);
    page.set_margin_bottom(16);

    let updates_group = adw::PreferencesGroup::builder()
        .title("Application Updates")
        .build();
    add_preference_switch(
        &updates_group,
        ctx,
        "Check for updates automatically",
        "Query providers for available updates in the background after scanning",
        config.auto_check_updates,
        |cfg, value| cfg.auto_check_updates = value,
    );
    add_preference_switch(
        &updates_group,
        ctx,
        "Auto-update user-space apps",
        "Silently update Flatpak user, Homebrew, pipx, Cargo, npm and mise apps when updates are found",
        config.auto_update_userspace,
        |cfg, value| cfg.auto_update_userspace = value,
    );
    add_preference_switch(
        &updates_group,
        ctx,
        "Auto-update system packages",
        "WARNING: runs pkexec package updates without asking. Only enable this if you understand the risk.",
        config.auto_update_system,
        |cfg, value| cfg.auto_update_system = value,
    );
    page.add(&updates_group);

    let self_group = adw::PreferencesGroup::builder()
        .title("Almari Self-Update")
        .build();
    add_preference_switch(
        &self_group,
        ctx,
        "Check for Almari updates automatically",
        "Check GitHub Releases on launch (at most once every 6 hours)",
        config.auto_check_self_update,
        |cfg, value| cfg.auto_check_self_update = value,
    );
    add_preference_switch(
        &self_group,
        ctx,
        "Auto-update Almari",
        "Only applies to user-space installs; SHA-256 verified before replacing binaries",
        config.auto_self_update,
        |cfg, value| cfg.auto_self_update = value,
    );
    page.add(&self_group);

    let snapshot_group = adw::PreferencesGroup::builder()
        .title("Snapshots")
        .build();
    add_preference_switch(
        &snapshot_group,
        ctx,
        "Save automatic snapshots",
        "Periodically save a snapshot of the installed inventory for diffing",
        config.auto_snapshot_enabled,
        |cfg, value| cfg.auto_snapshot_enabled = value,
    );
    page.add(&snapshot_group);

    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn show_whats_new_dialog(ctx: &Rc<Ctx>, mark_seen: bool) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    let version = current_version();
    let release = release_for(version).unwrap_or_else(|| latest_release());
    let title = whats_new_title(version);

    let dialog = adw::Dialog::builder()
        .title(title.clone())
        .content_width(560)
        .content_height(540)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(18);
    content.set_margin_end(18);
    content.append(&view::wrap_label(release.title, &["title-1"]));
    content.append(&view::wrap_label(
        &format!("Released {} — {}", release.date, release.summary),
        &["dim-label"],
    ));
    for highlight in release.highlights {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = gtk::Image::from_icon_name("object-select-symbolic");
        icon.set_valign(gtk::Align::Start);
        icon.set_margin_top(3);
        row.append(&icon);
        row.append(&view::wrap_label(highlight, &[]));
        content.append(&row);
    }
    if let Some(status) = ctx.s.borrow().self_update.clone() {
        if status.update_available {
            let mut lines = vec![format!(
                "Almari v{} is available (you have v{}).",
                status.latest_version, status.current_version
            )];
            if let Some(command) = status.manual_upgrade_command() {
                lines.push(format!("Upgrade command: {command}"));
            } else {
                lines.push("Run `almari self-update` to download, verify SHA-256 and replace the user-space install.".to_string());
            }
            content.append(&notice_card(
                "info-card",
                "software-update-available-symbolic",
                "Almari update available",
                "section-heading",
                &lines,
                "",
            ));
        }
    }

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&content));
    toolbar.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar));
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
            if mark_seen {
                persist_state_update(&ctx_closed, |state| {
                    state.mark_version_seen(current_version());
                });
            }
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn render_guide_card(
    index: usize,
    progress: &gtk::Label,
    title: &gtk::Label,
    summary: &gtk::Label,
    details: &gtk::Box,
    back: &gtk::Button,
    next: &gtk::Button,
) {
    let total = GUIDE_STEPS.len();
    let index = index.min(total.saturating_sub(1));
    let step = &GUIDE_STEPS[index];
    progress.set_text(&format!("Card {} of {}", index + 1, total));
    title.set_text(step.title);
    summary.set_text(step.summary);
    while let Some(child) = details.first_child() {
        details.remove(&child);
    }
    for detail in step.details {
        details.append(&view::wrap_label(&format!("•  {detail}"), &[]));
    }
    back.set_sensitive(index > 0);
    next.set_label(if index + 1 >= total { "Finish" } else { "Next" });
}

fn show_guide_dialog(ctx: &Rc<Ctx>, first_run: bool) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    let dialog = adw::Dialog::builder()
        .title(if first_run { "Welcome to Almari" } else { "Quick Guide" })
        .content_width(620)
        .content_height(560)
        .can_close(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(18);
    content.set_margin_end(18);

    let progress = gtk::Label::new(None);
    progress.set_xalign(0.0);
    progress.add_css_class("caption-dim");
    content.append(&progress);

    let title = gtk::Label::new(None);
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(pango::WrapMode::WordChar);
    title.add_css_class("title-1");
    content.append(&title);

    let summary = gtk::Label::new(None);
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_wrap_mode(pango::WrapMode::WordChar);
    summary.add_css_class("detail-description");
    content.append(&summary);

    let details = gtk::Box::new(gtk::Orientation::Vertical, 10);
    details.set_margin_top(6);
    content.append(&details);

    toolbar.set_content(Some(&content));

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(18);
    footer.set_margin_end(18);
    let skip_button = gtk::Button::with_label("Skip");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let back_button = gtk::Button::with_label("Back");
    let next_button = gtk::Button::with_label("Next");
    next_button.add_css_class("suggested-action");
    footer.append(&skip_button);
    footer.append(&spacer);
    footer.append(&back_button);
    footer.append(&next_button);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&toolbar);
    root.append(&footer);
    dialog.set_child(Some(&root));

    render_guide_card(
        0,
        &progress,
        &title,
        &summary,
        &details,
        &back_button,
        &next_button,
    );
    let index = Rc::new(Cell::new(0usize));
    {
        let dialog_close = dialog.clone();
        skip_button.connect_clicked(move |_| {
            dialog_close.close();
        });
    }
    {
        let idx = Rc::clone(&index);
        let p = progress.clone();
        let t = title.clone();
        let s = summary.clone();
        let d = details.clone();
        let b = back_button.clone();
        let n = next_button.clone();
        back_button.connect_clicked(move |_| {
            let current = idx.get();
            if current > 0 {
                let next_index = current - 1;
                idx.set(next_index);
                render_guide_card(next_index, &p, &t, &s, &d, &b, &n);
            }
        });
    }
    {
        let idx = Rc::clone(&index);
        let dialog_next = dialog.clone();
        let p = progress.clone();
        let t = title.clone();
        let s = summary.clone();
        let d = details.clone();
        let b = back_button.clone();
        let n = next_button.clone();
        next_button.connect_clicked(move |_| {
            let current = idx.get();
            if current + 1 >= GUIDE_STEPS.len() {
                dialog_next.close();
            } else {
                let next_index = current + 1;
                idx.set(next_index);
                render_guide_card(next_index, &p, &t, &s, &d, &b, &n);
            }
        });
    }
    {
        let ctx_closed = Rc::clone(ctx);
        dialog.connect_closed(move |_| {
            ctx_closed.dialog_open.set(false);
            persist_state_update(&ctx_closed, |state| {
                state.complete_tutorial();
                if first_run {
                    state.mark_version_seen(current_version());
                }
            });
        });
    }
    dialog.present(Some(&ctx.ui.window));
}

fn present_launch_prompts(ctx: &Rc<Ctx>) {
    let version = current_version();
    let (needs_tutorial, needs_whats_new) = {
        let s = ctx.s.borrow();
        (
            s.persisted.needs_tutorial(version),
            s.persisted.needs_whats_new(version),
        )
    };
    if needs_tutorial {
        show_guide_dialog(ctx, true);
    } else if needs_whats_new {
        show_whats_new_dialog(ctx, true);
    }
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

fn launch_app(ctx: &Rc<Ctx>, uid: &str) {
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    if !matches!(app.app_type, AppType::Gui | AppType::Hybrid) {
        toast(ctx, "Only GUI applications can be launched — use Copy Uninstall Command for CLI tools");
        return;
    }
    if let Some(desktop) = app.desktop_file.as_ref() {
        if let Some(stem) = desktop.file_stem().and_then(|stem| stem.to_str()) {
            if spawn_detached("gtk-launch", &[stem.to_string()]).is_ok() {
                toast(ctx, &format!("Launched {}", app.name));
                return;
            }
        }
        if spawn_detached(
            "gio",
            &["launch".to_string(), desktop.display().to_string()],
        )
        .is_ok()
        {
            toast(ctx, &format!("Launched {}", app.name));
            return;
        }
    }
    if let Some(exec) = app.exec_path.as_deref().filter(|path| !path.trim().is_empty()) {
        if spawn_detached(exec, &[]).is_ok() {
            toast(ctx, &format!("Launched {}", app.name));
            return;
        }
    }
    toast_high(ctx, &format!("Could not launch {}", app.name));
}

fn open_data_folder(ctx: &Rc<Ctx>, uid: &str) {
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    let Some(path) = app_data_paths(&app).into_iter().find(|path| path.exists()) else {
        toast(ctx, &format!("No data or config folder detected for {}", app.name));
        return;
    };
    let target = if path.is_dir() {
        path
    } else {
        path.parent().map(PathBuf::from).unwrap_or(path)
    };
    let target_arg = target.display().to_string();
    if spawn_detached("xdg-open", &[target_arg.clone()]).is_ok()
        || spawn_detached("gio", &["open".to_string(), target_arg]).is_ok()
    {
        toast(ctx, &format!("Opened {}", target.display()));
    } else {
        toast_high(ctx, &format!("Could not open {}", target.display()));
    }
}

fn copy_uninstall_command(ctx: &Rc<Ctx>, uid: &str) {
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    match app.uninstall_display() {
        Some(command) => ctx.copy_text(&command),
        None => toast(ctx, "No uninstall command is available for this application"),
    }
}

fn copy_update_command(ctx: &Rc<Ctx>, uid: &str) {
    let Some(app) = ctx.app_by_uid(uid) else {
        return;
    };
    let display = app
        .update_available()
        .and_then(|info| info.update_display());
    match display {
        Some(command) => ctx.copy_text(&command),
        None => toast(ctx, "No update command is available for this application"),
    }
}

// ---------------------------------------------------------------------------
// Helpers: toasts, dialogs, text
// ---------------------------------------------------------------------------

fn toast(ctx: &Ctx, title: &str) {
    push_toast(ctx, title, false, 3);
}

fn toast_high(ctx: &Ctx, title: &str) {
    push_toast(ctx, title, true, 6);
}

fn push_toast(ctx: &Ctx, title: &str, high: bool, timeout: u32) {
    let toast = adw::Toast::new(&truncate_chars(&summarize_line(title, 160), 160));
    toast.set_timeout(timeout);
    if high {
        toast.set_priority(adw::ToastPriority::High);
    }
    ctx.ui.toast_overlay.add_toast(toast);
}

fn summarize_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&flat, max)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out = String::from("…");
    out.extend(text.chars().skip(count - keep));
    out
}

fn show_help(ctx: &Rc<Ctx>) {
    if ctx.dialog_open.get() {
        return;
    }
    ctx.dialog_open.set(true);
    // Built from standard Adwaita 1.5 widgets so the GUI also runs on distros
    // that ship libadwaita 1.5/1.6/1.7 (for example Ubuntu 24.04).
    let dialog = adw::Dialog::builder()
        .title("Keyboard Shortcuts")
        .content_width(500)
        .content_height(660)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    toolbar.add_top_bar(&header);

    let page = adw::PreferencesPage::new();
    page.set_margin_top(8);
    page.set_margin_bottom(16);

    let groups: [(&str, &[(&str, &str)]); 3] = [
        (
            "Application",
            &[
                ("Search applications", "<Control>f"),
                ("Rescan applications", "F5"),
                ("Check for updates", "<Control>u"),
                ("Update All", "<Control><Shift>u"),
                ("Save snapshot", "<Control>s"),
                ("View snapshot diff", "<Control>d"),
                ("Preferences", "<Control>comma"),
                ("Toggle sidebar", "F9"),
                ("Uninstall selected application", "<Control>Delete"),
                ("Export visible applications as JSON", "<Control>e"),
                ("Export visible applications as CSV", "<Control><Shift>e"),
                ("Keyboard shortcuts", "F1"),
                ("Quit", "<Control>q"),
            ],
        ),
        (
            "Navigation",
            &[
                ("Move selection up", "Up"),
                ("Move selection down", "Down"),
                ("Open uninstall preview", "Return"),
                ("Close search or dialog", "Escape"),
            ],
        ),
        (
            "Menus",
            &[
                ("Save Snapshot", "Main menu"),
                ("View Diff", "Main menu"),
                ("Export Reinstall Script", "Main menu"),
                ("What's New", "Main menu"),
                ("Quick Guide / Tutorial", "Main menu"),
            ],
        ),
    ];

    for (title, shortcuts) in groups {
        let group = adw::PreferencesGroup::builder().title(title).build();
        for (action, accelerator) in shortcuts {
            let row = adw::ActionRow::builder().title(*action).build();
            row.set_activatable(false);
            let keys = gtk::ShortcutLabel::new(accelerator);
            keys.set_valign(gtk::Align::Center);
            keys.set_halign(gtk::Align::End);
            row.add_suffix(&keys);
            group.add(&row);
        }
        page.add(&group);
    }

    toolbar.set_content(Some(&page));
    dialog.set_child(Some(&toolbar));
    let ctx_closed = Rc::clone(ctx);
    dialog.connect_closed(move |_| {
        ctx_closed.dialog_open.set(false);
    });
    dialog.present(Some(&ctx.ui.window));
}

fn show_about(ctx: &Rc<Ctx>) {
    let about = adw::AboutDialog::builder()
        .application_icon(APP_ID)
        .application_name(APP_NAME)
        .developer_name("Almari contributors")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("Inspect and safely uninstall applications from every Linux package source — native package managers, Flatpak, Snap, Distrobox, AppImages and developer toolchains — in one native GNOME app.")
        .website(PROJECT_URL)
        .issue_url("https://github.com/Snehishere/Almari/issues")
        .copyright("© 2026 Almari contributors")
        .license_type(gtk::License::MitX11)
        .developers(vec!["Almari contributors"])
        .build();
    about.present(Some(&ctx.ui.window));
}
