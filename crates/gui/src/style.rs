//! Styling and runtime icon registration for the Almari GNOME GUI.

use gtk::gdk;
use gtk::prelude::*;
use libadwaita as adw;
use std::fs;
use std::path::PathBuf;

const APP_ICON_SVG: &str = include_str!("../assets/io.github.almari.Almari.svg");

/// Write the bundled application icon into the user cache and expose it to the
/// icon theme. Returns the icon directory (for optional diagnostics).
pub fn install_runtime_icon() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache"))
        })?;
    let icons_root = base.join("almari").join("icons");
    let apps_dir = icons_root
        .join("hicolor")
        .join("scalable")
        .join("apps");
    let icon_file = apps_dir.join("io.github.almari.Almari.svg");
    if fs::read_to_string(&icon_file).ok().as_deref() != Some(APP_ICON_SVG) {
        if fs::create_dir_all(&apps_dir).is_err() {
            return None;
        }
        let tmp = icon_file.with_extension("svg.tmp");
        if fs::write(&tmp, APP_ICON_SVG).is_ok() && fs::rename(&tmp, &icon_file).is_ok() {
            // installed
        } else {
            return None;
        }
    }
    let display = gdk::Display::default()?;
    let theme = gtk::IconTheme::for_display(&display);
    theme.add_search_path(&icons_root);
    // Flatpak exports are normally already on XDG_DATA_DIRS; add explicit
    // search paths so icons resolve when Almari is launched outside a login
    // session too.
    for extra in [
        "/var/lib/flatpak/exports/share/icons",
    ] {
        let path = PathBuf::from(extra);
        if path.is_dir() {
            theme.add_search_path(&path);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let local_flatpak = PathBuf::from(home).join(".local/share/flatpak/exports/share/icons");
        if local_flatpak.is_dir() {
            theme.add_search_path(&local_flatpak);
        }
    }
    Some(icon_file)
}

pub fn install_css(display: &gdk::Display) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

/// Keep our own "dark" style class on the window in sync with the system
/// color scheme so the custom badges and cards stay legible in both themes.
pub fn watch_color_scheme(window: &adw::ApplicationWindow) {
    let style = adw::StyleManager::default();
    apply_dark(window, style.is_dark());
    let window = window.clone();
    style.connect_dark_notify(move |sm| apply_dark(&window, sm.is_dark()));
}

fn apply_dark(window: &adw::ApplicationWindow, dark: bool) {
    if dark {
        window.add_css_class("dark");
    } else {
        window.remove_css_class("dark");
    }
}

const CSS: &str = r#"
/* ---------- app list ---------- */
listview.app-list {
  background: transparent;
  padding: 0 4px 8px 4px;
}
listview.app-list > row {
  border-radius: 10px;
  margin: 1px 0;
  padding: 0;
  transition: background-color 120ms ease-out;
}
listview.app-list > row:hover {
  background-color: alpha(@window_fg_color, 0.05);
}
listview.app-list > row:selected {
  background-color: alpha(@accent_bg_color, 0.16);
}
listview.app-list > row:selected:hover {
  background-color: alpha(@accent_bg_color, 0.22);
}
.app-row {
  padding: 6px 8px;
}
.app-row-name {
  font-weight: 700;
}
.app-row-summary {
  font-size: 0.86em;
}
.app-row-badges {
  margin-top: 2px;
}

/* ---------- sidebar ---------- */
listbox.sidebar-nav {
  background: transparent;
  padding: 0 6px 6px 6px;
}
.sidebar-heading {
  font-size: 0.74em;
  font-weight: 700;
  letter-spacing: 0.06em;
  padding: 9px 10px 3px 10px;
  opacity: 0.6;
}
.sidebar-footer {
  padding: 8px 12px 10px 12px;
  font-size: 0.78em;
  opacity: 0.65;
}
.source-dot {
  min-width: 10px;
  min-height: 10px;
  border-radius: 9999px;
  background-color: #9a9996;
}
.dark .source-dot { background-color: #b8b7b4; }
.source-dot.c-blue { background-color: #3584e4; }
.source-dot.c-red { background-color: #e01b24; }
.source-dot.c-orange { background-color: #ff7800; }
.source-dot.c-green { background-color: #2ec27e; }
.source-dot.c-teal { background-color: #2190a4; }
.source-dot.c-purple { background-color: #9141ac; }
.source-dot.c-yellow { background-color: #e5a50a; }
.source-dot.c-gray { background-color: #9a9996; }
.dark .source-dot.c-blue { background-color: #62a0ea; }
.dark .source-dot.c-red { background-color: #f66151; }
.dark .source-dot.c-orange { background-color: #ffa348; }
.dark .source-dot.c-green { background-color: #57e389; }
.dark .source-dot.c-teal { background-color: #5bd1e6; }
.dark .source-dot.c-purple { background-color: #dc8add; }
.dark .source-dot.c-yellow { background-color: #f6d32d; }
.dark .source-dot.c-gray { background-color: #b0afb3; }

/* ---------- badges ---------- */
.badge {
  border-radius: 5px;
  padding: 1px 6px;
  font-size: 0.72em;
  font-weight: 700;
  letter-spacing: 0.02em;
  background-color: alpha(#5e5c64, 0.11);
  color: #4a4850;
}
.badge.neutral {
  background-color: alpha(#5e5c64, 0.11);
  color: #4a4850;
}
.dark .badge, .dark .badge.neutral {
  background-color: alpha(#deddda, 0.13);
  color: #d4d3d8;
}
.badge.c-blue { background-color: alpha(#1c71d8, 0.13); color: #1a5fb4; }
.dark .badge.c-blue { background-color: alpha(#62a0ea, 0.20); color: #99c1f1; }
.badge.c-red { background-color: alpha(#c01c28, 0.12); color: #a51d2d; }
.dark .badge.c-red { background-color: alpha(#f66151, 0.18); color: #ff8f87; }
.badge.c-orange { background-color: alpha(#c64600, 0.13); color: #a63d00; }
.dark .badge.c-orange { background-color: alpha(#ff7800, 0.20); color: #ffbe6f; }
.badge.c-green { background-color: alpha(#26a269, 0.14); color: #1a7f52; }
.dark .badge.c-green { background-color: alpha(#33d17a, 0.18); color: #8ff0a4; }
.badge.c-teal { background-color: alpha(#2190a4, 0.14); color: #146b7c; }
.dark .badge.c-teal { background-color: alpha(#5bd1e6, 0.16); color: #8be0ee; }
.badge.c-purple { background-color: alpha(#813d9c, 0.13); color: #613583; }
.dark .badge.c-purple { background-color: alpha(#c061cb, 0.20); color: #dc8add; }
.badge.c-yellow { background-color: alpha(#e5a50a, 0.20); color: #7a5600; }
.dark .badge.c-yellow { background-color: alpha(#f6d32d, 0.18); color: #f8e45c; }
.badge.c-gray { background-color: alpha(#5e5c64, 0.11); color: #4a4850; }
.dark .badge.c-gray { background-color: alpha(#deddda, 0.13); color: #d4d3d8; }

/* ---------- detail pane ---------- */
.detail-pane {
  background-color: @view_bg_color;
}
.detail-id {
  font-size: 0.9em;
}
.detail-description {
  font-size: 1.0em;
}
.app-icon-hero {
  background-color: alpha(@window_fg_color, 0.05);
  border-radius: 14px;
  padding: 7px;
}
.detail-button-row {
  margin-top: 2px;
}

/* ---------- warnings, cards and text accents ---------- */
.warning-card {
  background-color: alpha(#e5a50a, 0.14);
  border-radius: 10px;
  padding: 8px 10px;
}
.dark .warning-card {
  background-color: alpha(#f6d32d, 0.09);
}
.error-card {
  background-color: alpha(#e01b24, 0.09);
  border-radius: 10px;
  padding: 8px 10px;
}
.dark .error-card {
  background-color: alpha(#f66151, 0.12);
}
.info-card {
  background-color: alpha(@window_fg_color, 0.05);
  border-radius: 10px;
  padding: 8px 10px;
}
.warning-title { font-weight: 700; color: #7a5200; }
.dark .warning-title { color: #f8e45c; }
.warning-text { color: #6b4a00; }
.dark .warning-text { color: #f3df8a; }
.error-title { font-weight: 700; color: #a51d2d; }
.dark .error-title { color: #ff8f87; }
.error-text { color: #8f1d25; }
.dark .error-text { color: #ff9c94; }
.protect-note { color: #a51d2d; }
.dark .protect-note { color: #ff8f87; }
.success-text { color: #1a7f52; }
.dark .success-text { color: #8ff0a4; }
.caption-dim { font-size: 0.86em; opacity: 0.72; }
.section-heading { font-weight: 700; }
.command-output {
  font-size: 0.84em;
  padding: 6px;
}
.output-view {
  font-size: 0.88em;
}

/* ---------- dialog bits ---------- */
.uninstall-app-row {
  padding: 4px 0 2px 0;
}
.preview-section-title {
  font-weight: 700;
  margin-top: 4px;
}
.pkg-target-tag {
  font-size: 0.78em;
  font-weight: 700;
  opacity: 0.65;
}
.mono { font-family: monospace; }
.command-text { font-size: 0.92em; }
.field-caption { font-size: 0.78em; font-weight: 700; letter-spacing: 0.06em; opacity: 0.55; }
/* ---------- compact sizing ---------- */
window button {
  padding: 4px 10px;
  min-height: 24px;
}
window button.pill {
  padding: 3px 12px;
}
window button.suggested-action,
window button.destructive-action {
  padding: 3px 12px;
}
window button.image-button,
window button.circular {
  padding: 4px;
  min-width: 26px;
  min-height: 26px;
}
window headerbar button {
  padding: 4px 8px;
  min-height: 26px;
}
window headerbar menubutton > button {
  padding: 4px 6px;
  min-width: 28px;
}
window dropdown > button,
window dropdown > menubutton > button,
window entry,
window spinbutton {
  min-height: 26px;
  padding-top: 2px;
  padding-bottom: 2px;
}
window preferencesgroup row {
  padding-top: 4px;
  padding-bottom: 4px;
  min-height: 32px;
}
window preferencesgroup {
  margin-bottom: 4px;
}
window switch {
  min-width: 40px;
  min-height: 22px;
}
"#;
