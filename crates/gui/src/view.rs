//! Widget builders for the Almari GNOME GUI: rows, badges, inspector and pages.

use crate::Ctx;
use adw::prelude::*;
use almari::model::{AppType, InstalledApp, SourceKind, SourceTone};
use almari::uninstall::protected_reason;
use gtk::gdk;
use gtk::prelude::*;
use libadwaita as adw;
use std::rc::Rc;

pub fn source_color_class(source: SourceKind) -> &'static str {
    match source.tone() {
        SourceTone::Blue => "c-blue",
        SourceTone::Red => "c-red",
        SourceTone::Orange => "c-orange",
        SourceTone::Green => "c-green",
        SourceTone::Teal => "c-teal",
        SourceTone::Purple => "c-purple",
        SourceTone::Yellow => "c-yellow",
        SourceTone::Gray => "c-gray",
    }
}

pub fn category_icon(mode: &crate::FilterMode) -> &'static str {
    use crate::FilterMode::*;
    match mode {
        All => "view-grid-symbolic",
        Updates => "software-update-available-symbolic",
        Pinned => "starred-symbolic",
        Broken => "dialog-warning-symbolic",
        Gui => "applications-graphics-symbolic",
        Cli => "utilities-terminal-symbolic",
        Hybrid => "view-dual-symbolic",
        Container => "package-x-generic-symbolic",
        Other => "emblem-system-symbolic",
        Source(_) => "package-x-generic-symbolic",
    }
}

fn fallback_icon(app_type: AppType) -> &'static str {
    match app_type {
        AppType::Gui => "applications-graphics-symbolic",
        AppType::Cli => "utilities-terminal-symbolic",
        AppType::Hybrid => "view-dual-symbolic",
        AppType::Container => "package-x-generic-symbolic",
    }
}

/// Resolve an application icon to a real image (icon theme name, absolute
/// path or XDG lookup) and fall back to a symbolic icon per application type.
pub fn app_icon(icon_name: Option<&str>, app_type: AppType, pixel: i32) -> gtk::Image {
    if let Some(name) = icon_name.map(str::trim).filter(|n| !n.is_empty()) {
        let path = std::path::Path::new(name);
        if path.is_absolute() {
            if let Ok(texture) = gdk::Texture::from_filename(path) {
                let image = gtk::Image::from_paintable(Some(&texture));
                image.set_pixel_size(pixel);
                return image;
            }
        } else if let Some(display) = gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            if theme.has_icon(name) {
                let image = gtk::Image::from_icon_name(name);
                image.set_pixel_size(pixel);
                return image;
            }
            if let Some(resolved) = almari::desktop::resolve_icon(name) {
                if let Ok(texture) = gdk::Texture::from_filename(&resolved) {
                    let image = gtk::Image::from_paintable(Some(&texture));
                    image.set_pixel_size(pixel);
                    return image;
                }
            }
        }
    }
    let image = gtk::Image::from_icon_name(fallback_icon(app_type));
    image.set_pixel_size(pixel);
    image
}

pub fn wrap_label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_selectable(false);
    for class in classes {
        label.add_css_class(class);
    }
    label
}

pub fn badge(text: &str, color_class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("badge");
    if !color_class.is_empty() {
        label.add_css_class(color_class);
    }
    label.set_valign(gtk::Align::Center);
    label
}

pub fn source_badge(source: SourceKind) -> gtk::Label {
    badge(source.label(), source_color_class(source))
}

pub fn neutral_badge(text: &str) -> gtk::Label {
    badge(text, "neutral")
}

pub fn badge_flow() -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_column_spacing(6);
    flow.set_row_spacing(6);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(12);
    flow.set_homogeneous(false);
    flow.set_valign(gtk::Align::Start);
    flow.set_halign(gtk::Align::Start);
    flow.set_can_focus(false);
    flow.set_focus_on_click(false);
    flow
}

fn action_flow() -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_column_spacing(6);
    flow.set_row_spacing(6);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(6);
    flow.set_homogeneous(false);
    flow.set_valign(gtk::Align::Start);
    flow.set_halign(gtk::Align::Start);
    flow.set_can_focus(false);
    flow.set_focus_on_click(false);
    flow
}

fn type_description(app_type: AppType) -> &'static str {
    match app_type {
        AppType::Gui => "GUI application",
        AppType::Cli => "Command-line tool",
        AppType::Hybrid => "GUI application with CLI (hybrid)",
        AppType::Container => "Container",
    }
}

fn labeled_button(icon_name: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&gtk::Image::from_icon_name(icon_name));
    content.append(&gtk::Label::new(Some(label)));
    button.set_child(Some(&content));
    button
}

fn extra_badges(app: &InstalledApp, pinned: bool) -> Vec<gtk::Label> {
    let mut out = Vec::new();
    if let Some(info) = app.update_available() {
        let available = if info.available_version.trim().is_empty() {
            "update".to_string()
        } else {
            info.available_version.clone()
        };
        out.push(badge(&format!("↑ {available}"), "c-orange"));
    }
    if pinned {
        out.push(badge("Pinned", "c-yellow"));
    }
    if app.is_broken {
        out.push(badge("Broken", "c-red"));
    }
    out
}

/// One row in the application list (used by the `GtkListView` factory).
pub fn build_app_row(ctx: &Rc<Ctx>, app: &InstalledApp) -> gtk::Widget {
    let pinned = ctx.s.borrow().config.is_pinned(&app.uid);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class("app-row");

    let icon = app_icon(app.icon_name.as_deref(), app.app_type, 30);
    icon.set_valign(gtk::Align::Center);
    row.append(&icon);

    let text_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk::Align::Center);

    let name = gtk::Label::new(Some(&app.name));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.add_css_class("app-row-name");

    let summary_text = app
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .and_then(|d| d.lines().next())
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
        .or_else(|| app.broken_reason.clone())
        .unwrap_or_else(|| app.id.clone());
    let summary = gtk::Label::new(Some(&summary_text));
    summary.set_xalign(0.0);
    summary.set_hexpand(true);
    summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
    summary.add_css_class("dim-label");
    summary.add_css_class("app-row-summary");

    text_col.append(&name);
    text_col.append(&summary);
    row.append(&text_col);

    let end_col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    end_col.set_valign(gtk::Align::Center);
    end_col.set_halign(gtk::Align::End);

    let badges_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    badges_row.set_halign(gtk::Align::End);
    let primary_badge = source_badge(app.primary_source());
    primary_badge.set_halign(gtk::Align::End);
    badges_row.append(&primary_badge);
    for extra in extra_badges(app, pinned) {
        badges_row.append(&extra);
    }
    end_col.append(&badges_row);

    let mut meta = if app.is_other {
        "System".to_string()
    } else {
        app.app_type.label().to_string()
    };
    if let Some(size) = app.size.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        meta.push_str(" · ");
        meta.push_str(size);
    }
    let type_label = gtk::Label::new(Some(&meta));
    type_label.set_halign(gtk::Align::End);
    type_label.add_css_class("caption-dim");
    end_col.append(&type_label);
    row.append(&end_col);

    row.upcast()
}

fn info_row(field: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(field)
        .subtitle(value)
        .subtitle_lines(0)
        .subtitle_selectable(true)
        .build();
    row.set_activatable(false);
    row
}

fn add_field(group: &adw::PreferencesGroup, field: &str, value: Option<&str>) {
    if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) {
        group.add(&info_row(field, value));
    }
}

/// Full detail inspector for the selected application.
pub fn build_detail(ctx: &Rc<Ctx>, app: &InstalledApp) -> gtk::Widget {
    let pinned = ctx.s.borrow().config.is_pinned(&app.uid);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.set_margin_top(12);
    root.set_margin_bottom(18);
    root.set_margin_start(16);
    root.set_margin_end(16);

    // --- hero -------------------------------------------------------------
    let hero = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon_wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
    icon_wrap.add_css_class("app-icon-hero");
    icon_wrap.set_valign(gtk::Align::Start);
    icon_wrap.append(&app_icon(app.icon_name.as_deref(), app.app_type, 48));
    hero.append(&icon_wrap);

    let head = gtk::Box::new(gtk::Orientation::Vertical, 2);
    head.set_hexpand(true);
    let name = wrap_label(&app.name, &["title-2"]);
    head.append(&name);

    let mut id_text = app.id.clone();
    if let Some(version) = app.version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        id_text.push_str("  ·  ");
        id_text.push_str(version);
    }
    if let Some(size) = app.size.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        id_text.push_str("  ·  ");
        id_text.push_str(size);
    }
    let id_label = gtk::Label::new(Some(&id_text));
    id_label.set_xalign(0.0);
    id_label.set_wrap(true);
    id_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    id_label.set_selectable(true);
    id_label.add_css_class("dim-label");
    id_label.add_css_class("detail-id");
    head.append(&id_label);

    let badges = badge_flow();
    for source in &app.sources {
        badges.insert(&source_badge(*source), -1);
    }
    badges.insert(&neutral_badge(app.app_type.label()), -1);
    for extra in extra_badges(app, pinned) {
        badges.insert(&extra, -1);
    }
    let protected = protected_reason(&app.id).or_else(|| protected_reason(&app.name));
    if protected.is_some() {
        let badge = badge("Protected", "c-red");
        badges.insert(&badge, -1);
    }
    if app.is_other {
        badges.insert(&neutral_badge("System / Other"), -1);
    }
    let badges_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    badges_holder.set_margin_top(4);
    badges_holder.append(&badges);
    head.append(&badges_holder);
    hero.append(&head);
    root.append(&hero);

    // --- broken / orphaned warning ---------------------------------------
    if app.is_broken {
        let reason = app
            .broken_reason
            .clone()
            .unwrap_or_else(|| "This entry points to a missing or invalid target.".to_string());
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("warning-card");
        card.append(&wrap_label("Orphaned / broken entry", &["warning-title"]));
        card.append(&wrap_label(&reason, &["warning-text"]));
        card.append(&wrap_label(
            "You can clean it up with Uninstall…, which moves the broken entry to Trash when possible.",
            &["warning-text"],
        ));
        root.append(&card);
    }

    // --- update banner ----------------------------------------------------
    if let Some(info) = app.update_available() {
        let current = if info.current_version.trim().is_empty() {
            app.version.clone().unwrap_or_else(|| "unknown".to_string())
        } else {
            info.current_version.clone()
        };
        let available = if info.available_version.trim().is_empty() {
            "latest".to_string()
        } else {
            info.available_version.clone()
        };

        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("warning-card");

        let heading_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::from_icon_name("software-update-available-symbolic");
        icon.set_valign(gtk::Align::Start);
        icon.set_margin_top(2);
        icon.add_css_class("warning-title");
        heading_row.append(&icon);
        let heading_col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        heading_col.set_hexpand(true);
        heading_col.append(&wrap_label("Update available", &["warning-title"]));
        heading_col.append(&wrap_label(
            &format!("v{current}  →  v{available}"),
            &["warning-text"],
        ));
        heading_row.append(&heading_col);
        card.append(&heading_row);

        if let Some(command) = info.update_display() {
            let command_label = gtk::Label::new(Some(&command));
            command_label.set_xalign(0.0);
            command_label.set_wrap(true);
            command_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            command_label.set_selectable(true);
            command_label.add_css_class("mono");
            command_label.add_css_class("warning-text");
            card.append(&command_label);
        }

        let update_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        update_actions.set_halign(gtk::Align::Start);
        let update_button = labeled_button("software-update-available-symbolic", "Update…");
        update_button.add_css_class("pill");
        update_button.add_css_class("suggested-action");
        let busy = ctx.s.borrow().task.is_some();
        update_button.set_sensitive(!busy);
        {
            let ctx_click = Rc::clone(ctx);
            let uid = app.uid.clone();
            update_button.connect_clicked(move |_| {
                crate::show_single_update_dialog(&ctx_click, &uid);
            });
        }
        ctx.detail_buttons.borrow_mut().push(update_button.clone());

        let pin_button = labeled_button(
            if pinned { "starred-symbolic" } else { "non-starred-symbolic" },
            if pinned { "Unpin" } else { "Pin" },
        );
        pin_button.add_css_class("pill");
        pin_button.set_tooltip_text(Some(if pinned {
            "Allow Update All to update this application again"
        } else {
            "Skip this application during Update All"
        }));
        {
            let ctx_click = Rc::clone(ctx);
            let uid = app.uid.clone();
            pin_button.connect_clicked(move |_| {
                crate::toggle_pin(&ctx_click, &uid);
            });
        }
        update_actions.append(&update_button);
        update_actions.append(&pin_button);
        card.append(&update_actions);
        root.append(&card);
    }

    // --- primary action row: uninstall + pin ------------------------------
    let can_uninstall = app.can_uninstall();
    let primary_source = app.primary_source();
    let action_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let button = gtk::Button::new();
    button.add_css_class("pill");
    if can_uninstall {
        button.add_css_class("destructive-action");
    }
    let button_content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    button_content.append(&gtk::Image::from_icon_name("user-trash-symbolic"));
    let button_label = gtk::Label::new(Some(if app.is_broken {
        "Clean Up…"
    } else {
        "Uninstall…"
    }));
    button_content.append(&button_label);
    button.set_child(Some(&button_content));
    button.set_halign(gtk::Align::Start);
    if can_uninstall {
        let busy = ctx.s.borrow().task.is_some();
        button.set_sensitive(!busy);
        let ctx_click = Rc::clone(ctx);
        let uid = app.uid.clone();
        button.connect_clicked(move |_| ctx_click.start_dry_run(&uid));
        ctx.detail_buttons.borrow_mut().push(button.clone());
    } else {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(
            "Almari has no uninstall command for this application",
        ));
    }
    action_row.append(&button);

    let pin_button = labeled_button(
        if pinned { "starred-symbolic" } else { "non-starred-symbolic" },
        if pinned { "Unpin" } else { "Pin" },
    );
    pin_button.add_css_class("pill");
    pin_button.set_tooltip_text(Some(if pinned {
        "Allow Update All to update this application again"
    } else {
        "Skip this application during Update All"
    }));
    {
        let ctx_click = Rc::clone(ctx);
        let uid = app.uid.clone();
        pin_button.connect_clicked(move |_| {
            crate::toggle_pin(&ctx_click, &uid);
        });
    }
    action_row.append(&pin_button);

    if !can_uninstall {
        let reason = match primary_source {
            SourceKind::DesktopOnly => {
                "No package owns this desktop entry, so Almari cannot remove it."
            }
            _ => "Almari has no uninstall command for this source.",
        };
        let note = wrap_label(reason, &["caption-dim"]);
        note.set_valign(gtk::Align::Center);
        action_row.append(&note);
    }
    root.append(&action_row);

    // --- quick actions ----------------------------------------------------
    let quick_flow = action_flow();
    let is_gui = matches!(app.app_type, AppType::Gui | AppType::Hybrid);
    if is_gui {
        let launch_button = labeled_button("media-playback-start-symbolic", "Launch");
        launch_button.add_css_class("pill");
        launch_button.set_tooltip_text(Some("Launch the application"));
        {
            let ctx_click = Rc::clone(ctx);
            let uid = app.uid.clone();
            launch_button.connect_clicked(move |_| {
                crate::launch_app(&ctx_click, &uid);
            });
        }
        quick_flow.insert(&launch_button, -1);
    }
    {
        let open_button = labeled_button("folder-symbolic", "Open Data Folder");
        open_button.add_css_class("pill");
        open_button.set_tooltip_text(Some(
            "Open the detected config or data folder for this application",
        ));
        {
            let ctx_click = Rc::clone(ctx);
            let uid = app.uid.clone();
            open_button.connect_clicked(move |_| {
                crate::open_data_folder(&ctx_click, &uid);
            });
        }
        quick_flow.insert(&open_button, -1);
    }
    {
        let copy_button = labeled_button("edit-copy-symbolic", "Copy Uninstall Command");
        copy_button.add_css_class("pill");
        copy_button.set_sensitive(can_uninstall);
        copy_button.set_tooltip_text(Some("Copy the exact command used to uninstall this application"));
        {
            let ctx_click = Rc::clone(ctx);
            let uid = app.uid.clone();
            copy_button.connect_clicked(move |_| {
                crate::copy_uninstall_command(&ctx_click, &uid);
            });
        }
        quick_flow.insert(&copy_button, -1);
    }
    if let Some(info) = app.update_available() {
        if info.update_display().is_some() {
            let copy_update = labeled_button(
                "software-update-available-symbolic",
                "Copy Update Command",
            );
            copy_update.add_css_class("pill");
            copy_update.set_tooltip_text(Some(
                "Copy the exact command used to update this application",
            ));
            {
                let ctx_click = Rc::clone(ctx);
                let uid = app.uid.clone();
                copy_update.connect_clicked(move |_| {
                    crate::copy_update_command(&ctx_click, &uid);
                });
            }
            quick_flow.insert(&copy_update, -1);
        }
    }
    root.append(&quick_flow);

    if let Some(reason) = protected {
        let note_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let warn_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        warn_icon.set_valign(gtk::Align::Start);
        warn_icon.set_margin_top(2);
        note_box.append(&warn_icon);
        let text = format!(
            "Protected system component ({reason}). Removing it requires typing “{}” to confirm.",
            app.id
        );
        note_box.append(&wrap_label(&text, &["protect-note", "app-row-summary"]));
        root.append(&note_box);
    }

    // --- description ------------------------------------------------------
    if let Some(desc) = app
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        root.append(&wrap_label(desc, &["detail-description"]));
    }

    // --- details ----------------------------------------------------------
    let details = adw::PreferencesGroup::builder().title("Details").build();
    details.add(&info_row("Package ID", &app.id));
    add_field(&details, "Version", app.version.as_deref());
    add_field(&details, "Installed size", app.size.as_deref());
    add_field(&details, "Install date", app.install_date.as_deref());
    details.add(&info_row("Type", type_description(app.app_type)));
    add_field(&details, "Origin", app.origin_detail.as_deref());
    add_field(&details, "Distrobox container", app.distrobox_container.as_deref());
    add_field(&details, "Executable", app.exec_path.as_deref());
    if let Some(desktop) = app.desktop_file.as_ref() {
        details.add(&info_row("Desktop entry", &desktop.display().to_string()));
    }
    add_field(&details, "Icon", app.icon_name.as_deref());
    let sources = app
        .sources
        .iter()
        .map(|s| s.label())
        .collect::<Vec<_>>()
        .join(", ");
    details.add(&info_row("Sources", &sources));
    details.add(&info_row("UID", &app.uid));
    if let Some(reason) = app.broken_reason.as_deref() {
        add_field(&details, "Broken reason", Some(reason));
    }
    root.append(&details);

    // --- user data / leftover paths --------------------------------------
    let data_paths = crate::app_data_paths(app);
    if !data_paths.is_empty() {
        let data_group = adw::PreferencesGroup::builder()
            .title("User data &amp; config")
            .description(
                "Detected leftover directories for this application. They are only removed if you explicitly opt in during uninstall.",
            )
            .build();
        for path in data_paths.iter().take(12) {
            let exists = if path.exists() { "exists" } else { "recorded" };
            let row = adw::ActionRow::builder()
                .title(path.display().to_string())
                .subtitle(exists)
                .subtitle_lines(0)
                .subtitle_selectable(true)
                .build();
            row.set_activatable(false);
            data_group.add(&row);
        }
        if data_paths.len() > 12 {
            data_group.add(&info_row(
                "More paths",
                &format!("… and {} more", data_paths.len() - 12),
            ));
        }
        root.append(&data_group);
    }

    // --- uninstall info ---------------------------------------------------
    let preview_hint = if app.is_broken {
        "Broken entries are cleaned up with a trash-aware command. Review the exact command before continuing."
    } else if app.dry_run_cmd.is_some() {
        "Almari simulates the removal with a dry run before anything is changed."
    } else {
        "This source has no dry-run preview — review the exact command before removing."
    };
    let uninstall_group = adw::PreferencesGroup::builder()
        .title("Uninstall")
        .description(preview_hint)
        .build();
    let command = app
        .uninstall_display()
        .unwrap_or_else(|| "No uninstall command available".to_string());
    let command_row = adw::ActionRow::builder()
        .title("Command")
        .subtitle(&command)
        .subtitle_lines(0)
        .subtitle_selectable(true)
        .build();
    command_row.set_activatable(false);
    let terminal_icon = gtk::Image::from_icon_name("utilities-terminal-symbolic");
    terminal_icon.set_valign(gtk::Align::Center);
    command_row.add_prefix(&terminal_icon);
    if can_uninstall {
        let copy_button = gtk::Button::from_icon_name("edit-copy-symbolic");
        copy_button.add_css_class("flat");
        copy_button.set_valign(gtk::Align::Center);
        copy_button.set_tooltip_text(Some("Copy command"));
        let ctx_copy = Rc::clone(ctx);
        let copy_text = command.clone();
        copy_button.connect_clicked(move |_| ctx_copy.copy_text(&copy_text));
        command_row.add_suffix(&copy_button);
    }
    uninstall_group.add(&command_row);
    if let Some(dry_run) = app.dry_run_display() {
        let dry_run_row = adw::ActionRow::builder()
            .title("Dry-run preview")
            .subtitle(&dry_run)
            .subtitle_lines(0)
            .subtitle_selectable(true)
            .build();
        dry_run_row.set_activatable(false);
        let dry_icon = gtk::Image::from_icon_name("media-playback-start-symbolic");
        dry_icon.set_valign(gtk::Align::Center);
        dry_run_row.add_prefix(&dry_icon);
        uninstall_group.add(&dry_run_row);
    }
    root.append(&uninstall_group);

    let clamp = adw::Clamp::builder()
        .maximum_size(620)
        .tightening_threshold(420)
        .child(&root)
        .build();
    clamp.set_hexpand(true);
    clamp.upcast()
}

pub fn loading_page() -> adw::StatusPage {
    let spinner = gtk::Spinner::builder()
        .spinning(true)
        .width_request(36)
        .height_request(36)
        .build();
    adw::StatusPage::builder()
        .title("Scanning installed applications…")
        .description("Querying package managers, Flatpak, Snap, Distrobox, AppImages and developer toolchains in parallel.")
        .child(&spinner)
        .build()
}

/// Sidebar navigation row with optional leading symbolic icon or colored
/// source dot, a label and a count label. Returns the row and count label so
/// the caller can update it after a scan.
pub fn nav_row(
    icon: Option<&str>,
    dot: Option<SourceKind>,
    label: &str,
    count: &str,
) -> (gtk::ListBoxRow, gtk::Label) {
    let row = gtk::ListBoxRow::new();
    let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    hbox.set_margin_top(7);
    hbox.set_margin_bottom(7);
    hbox.set_margin_start(10);
    hbox.set_margin_end(10);
    if let Some(icon_name) = icon {
        let image = gtk::Image::from_icon_name(icon_name);
        image.set_pixel_size(16);
        image.set_valign(gtk::Align::Center);
        image.set_size_request(16, 16);
        hbox.append(&image);
    } else if let Some(source) = dot {
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        holder.set_size_request(16, 16);
        holder.set_hexpand(false);
        holder.set_valign(gtk::Align::Center);
        let dot_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dot_box.add_css_class("source-dot");
        dot_box.add_css_class(source_color_class(source));
        dot_box.set_size_request(10, 10);
        dot_box.set_halign(gtk::Align::Center);
        dot_box.set_valign(gtk::Align::Center);
        holder.append(&dot_box);
        hbox.append(&holder);
    }
    let title = gtk::Label::new(Some(label));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    hbox.append(&title);
    let count_label = gtk::Label::new(Some(count));
    count_label.add_css_class("dim-label");
    count_label.add_css_class("numeric");
    count_label.set_valign(gtk::Align::Center);
    hbox.append(&count_label);
    row.set_child(Some(&hbox));
    (row, count_label)
}

pub fn section_row(text: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.set_focusable(false);
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("sidebar-heading");
    row.set_child(Some(&label));
    row
}
