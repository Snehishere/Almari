//! `almari` — command-line interface for the Almari application inventory.
//!
//! Default action (no subcommand) lists discovered applications in a table,
//! or as a JSON array with `--json`. Subcommands add provider diagnostics
//! (`sources`), single-record inspection (`show`), and dry-run-first safe
//! removal (`uninstall`).

use almari::changelog::{format_all, RELEASES};
use almari::config::{load_config, pin_uid, unpin_uid};
use almari::exec::SystemRunner;
use almari::export::{export_inventory, write_export, ExportFormat};
use almari::filter::{parse_source_selectors, Filter, SortKey};
use almari::guide::{guide_text, GUIDE_STEPS};
use almari::model::{AppType, InstalledApp, UninstallPlan};
use almari::self_update::{apply_self_update, check_self_update, SelfUpdateOutcome};
use almari::snapshot::{
    diff_snapshot_against_current, format_diff, list_snapshots, resolve_snapshot, save_snapshot,
};
use almari::uninstall::{build_uninstall_plan, execute_uninstall_with_options};
use almari::update::{
    build_update_all_plan, build_update_plan, check_all_updates, execute_update, execute_update_all,
    UpdateAllPlan, UpdatePlan,
};
use almari::{scan_all, scan_with_cache, ScanReport};
use clap::{Parser, Subcommand};
use comfy_table::{presets::UTF8_FULL, Cell, ContentArrangement, Table};
use serde::Serialize;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "almari",
    version,
    about = "Almari — inventory of installed Linux applications across package managers, Flatpak, Snap, Distrobox, AppImages and developer toolchains",
    long_about = "Almari discovers user-facing applications from native package managers (DNF, APT, Pacman, Zypper, APK, Nix), universal formats (Flatpak, Snap, AppImage), Distrobox containers, developer toolchains (Cargo, pipx, npm, Homebrew, mise) and ~/.local/bin. Desktop entries are merged into their owning package so each application appears once.\n\nRun without a subcommand to list applications."
)]
struct Cli {
    /// Output machine-readable JSON instead of human-readable text.
    #[arg(long, global = true)]
    json: bool,

    /// Restrict to a source or source group. Repeatable or comma-separated.
    /// Values: dnf, apt, pacman, zypper, apk, nix, flatpak, snap, appimage,
    /// distrobox, cargo, pipx, npm, homebrew, localbin, desktoponly; groups:
    /// native, universal, dev, local, containers, desktop, all.
    #[arg(long, value_name = "SOURCE", global = true)]
    source: Vec<String>,

    /// Restrict to an application type: gui (includes hybrid), cli (includes
    /// hybrid), hybrid or container.
    #[arg(long = "type", value_name = "TYPE", global = true)]
    r#type: Option<String>,

    /// Case-insensitive search across name, id, description, version, origin
    /// and executable path. All whitespace-separated words must match.
    #[arg(long, value_name = "QUERY", global = true)]
    search: Option<String>,

    /// Also show system/meta packages without user-facing executables
    /// (fonts, libraries, config-only packages).
    #[arg(long, global = true)]
    all: bool,

    /// Use a cached inventory snapshot if it is at most SECONDS old; a live
    /// scan refreshes the snapshot when it is missing or stale. Use 0 to force
    /// a live scan.
    #[arg(long, value_name = "SECONDS", global = true)]
    cache: Option<u64>,

    /// Show only applications with an available update (runs a live update
    /// check before filtering).
    #[arg(long, global = true)]
    updates: bool,

    /// Show only orphaned .desktop entries and broken ~/.local/bin symlinks.
    #[arg(long, global = true)]
    broken: bool,

    /// Show only applications pinned in the Almari config.
    #[arg(long, global = true)]
    pinned: bool,

    /// Sort results by name, size, date or source.
    #[arg(long, value_name = "KEY", global = true)]
    sort: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// List installed applications (the default when no subcommand is given).
    List,
    /// Show provider availability, record counts, timing and errors.
    Sources,
    /// Show every known field for one application (UID or unique ID).
    Show {
        /// Application UID (from the table) or package/application ID.
        target: String,
    },
    /// Preview (dry-run) and uninstall one application safely.
    ///
    /// Runs the provider's uninstall simulation first, prints affected
    /// packages and warnings, then asks for confirmation before executing the
    /// exact prepared argv. System changes go through `pkexec` individually.
    Uninstall {
        /// Application UID (from the table) or package/application ID.
        uid: String,
        /// Only show the dry-run preview; never execute the uninstall command.
        #[arg(long)]
        dry_run: bool,
        /// Skip the yes/no prompt for non-protected applications. Protected
        /// system components still require --confirm-name or an interactive
        /// typed confirmation.
        #[arg(long)]
        yes: bool,
        /// Typed confirmation for protected system components: must equal the
        /// package ID exactly (for example `gnome-shell`).
        #[arg(long, value_name = "NAME")]
        confirm_name: Option<String>,
        /// Also move detected leftover user data/config paths to Trash after
        /// the application has been removed successfully.
        #[arg(long)]
        purge_data: bool,
    },
    /// Check every provider for available updates and print a summary table.
    Updates,
    /// Update one application, or every unpinned app with --all.
    Update {
        /// Application UID (from the table) or package/application ID.
        uid: Option<String>,
        /// Update every application with an available update, skipping pinned apps.
        #[arg(long)]
        all: bool,
        /// Show the exact update command(s) without executing them.
        #[arg(long)]
        dry_run: bool,
        /// Execute without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Check for and apply updates to Almari itself.
    SelfUpdate {
        /// Only check GitHub Releases and report the result; never download.
        #[arg(long)]
        check: bool,
    },
    /// Print embedded release notes ("What's New").
    Changelog,
    /// Print the built-in quick-start guide.
    Guide,
    /// Pin an application UID so Update All skips it.
    Pin {
        uid: String,
    },
    /// Remove an application UID from the pinned list.
    Unpin {
        uid: String,
    },
    /// Save and list inventory snapshots.
    Snapshot {
        #[command(subcommand)]
        action: SnapshotCommand,
    },
    /// Diff a saved snapshot (default: latest) against the live inventory.
    Diff {
        /// Snapshot filename, label, or substring; defaults to the latest.
        snapshot: Option<String>,
    },
    /// Export the inventory as JSON, CSV, Markdown or a reinstall script.
    Export {
        /// Export format: json, csv, markdown or script.
        #[arg(long, value_name = "FORMAT", default_value = "json")]
        format: String,
        /// Write to a file instead of stdout (scripts are marked executable).
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum SnapshotCommand {
    /// Capture the current inventory into a new snapshot.
    Save {
        /// Optional label included in the filename (for example `baseline`).
        #[arg(long, value_name = "NAME")]
        label: Option<String>,
    },
    /// List saved snapshots, newest first.
    List,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("almari: {err}");
            ExitCode::from(2)
        }
    }
}

fn run(mut cli: Cli) -> Result<u8, String> {
    let command = cli.command.take().unwrap_or(Command::List);
    match command {
        Command::List => cmd_list(&cli),
        Command::Sources => cmd_sources(&cli),
        Command::Show { target } => cmd_show(&cli, &target),
        Command::Uninstall {
            uid,
            dry_run,
            yes,
            confirm_name,
            purge_data,
        } => cmd_uninstall(&cli, &uid, dry_run, yes, confirm_name.as_deref(), purge_data),
        Command::Updates => cmd_updates(&cli),
        Command::Update {
            uid,
            all,
            dry_run,
            yes,
        } => cmd_update(&cli, uid.as_deref(), all, dry_run, yes),
        Command::SelfUpdate { check } => cmd_self_update(&cli, check),
        Command::Changelog => cmd_changelog(&cli),
        Command::Guide => cmd_guide(&cli),
        Command::Pin { uid } => cmd_pin(&cli, &uid, true),
        Command::Unpin { uid } => cmd_pin(&cli, &uid, false),
        Command::Snapshot { action } => cmd_snapshot(&cli, action),
        Command::Diff { snapshot } => cmd_diff(&cli, snapshot.as_deref()),
        Command::Export { format, output } => {
            cmd_export(&cli, &format, output.as_deref())
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn build_filter(cli: &Cli) -> Result<Filter, String> {
    let sources = parse_source_selectors(&cli.source)?;
    let app_type = match &cli.r#type {
        Some(value) => Some(AppType::from_str(value)?),
        None => None,
    };
    let pinned_uids = if cli.pinned {
        load_config().pinned_uids
    } else {
        Vec::new()
    };
    Ok(Filter::new()
        .with_sources(sources)
        .with_type(app_type)
        .with_search(cli.search.clone())
        .with_include_other(cli.all)
        .with_only_updates(cli.updates)
        .with_only_broken(cli.broken)
        .with_only_pinned(cli.pinned)
        .with_pinned_uids(pinned_uids))
}

fn parse_sort(cli: &Cli) -> Result<Option<SortKey>, String> {
    match &cli.sort {
        Some(value) => Ok(Some(value.parse::<SortKey>()?)),
        None => Ok(None),
    }
}

/// Apply the shared global filters and optional sort order to an inventory.
fn filter_apps(cli: &Cli, apps: &[InstalledApp]) -> Result<Vec<InstalledApp>, String> {
    let filter = build_filter(cli)?;
    Ok(match parse_sort(cli)? {
        Some(key) => filter.apply_sorted(apps, key),
        None => filter.apply(apps),
    })
}

fn run_scan(cli: &Cli) -> ScanReport {
    match cli.cache {
        Some(seconds) if seconds > 0 => {
            scan_with_cache(Arc::new(SystemRunner), Duration::from_secs(seconds))
        }
        _ => scan_all(),
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|err| err.to_string())?;
    println!("{text}");
    Ok(())
}

fn sources_label(app: &InstalledApp) -> String {
    app.sources
        .iter()
        .map(|source| source.label())
        .collect::<Vec<_>>()
        .join(" + ")
}

fn dash(value: Option<&str>) -> &str {
    match value {
        Some(text) if !text.trim().is_empty() => text,
        _ => "—",
    }
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

fn cmd_list(cli: &Cli) -> Result<u8, String> {
    let mut report = run_scan(cli);
    if cli.updates {
        check_all_updates(&mut report.apps, Arc::new(SystemRunner));
    }
    let filter = build_filter(cli)?;
    let sort = parse_sort(cli)?;
    let apps = match sort {
        Some(key) => filter.apply_sorted(&report.apps, key),
        None => filter.apply(&report.apps),
    };

    if cli.json {
        print_json(&apps)?;
        return Ok(0);
    }

    let hidden_other = if filter.include_other {
        0
    } else {
        report.apps.iter().filter(|app| app.is_other).count()
    };
    let cache_note = if report.from_cache { ", cached" } else { "" };
    println!(
        "Almari · {} of {} applications{} · scanned in {} ms{}",
        apps.len(),
        report.apps.len(),
        cache_note,
        report.duration_ms,
        if hidden_other > 0 {
            format!(
                " · {} system/meta package(s) hidden (use --all)",
                hidden_other
            )
        } else {
            String::new()
        }
    );

    if apps.is_empty() {
        println!("No applications match the current filters.");
        return Ok(0);
    }

    let mut table = Table::new();
    table
        .load_style(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            Cell::new("Name"),
            Cell::new("Type"),
            Cell::new("Source"),
            Cell::new("Version"),
            Cell::new("ID"),
        ]);
    for app in &apps {
        table.add_row(vec![
            Cell::new(&app.name),
            Cell::new(app.app_type.label()),
            Cell::new(sources_label(app)),
            Cell::new(dash(app.version.as_deref())),
            Cell::new(&app.uid),
        ]);
    }
    println!("{table}");
    Ok(0)
}

// ---------------------------------------------------------------------------
// sources
// ---------------------------------------------------------------------------

fn cmd_sources(cli: &Cli) -> Result<u8, String> {
    // Provider diagnostics always come from a live scan so the reported
    // availability and errors are current.
    let report = scan_all();
    if cli.json {
        print_json(&report.providers)?;
        return Ok(0);
    }
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            Cell::new("Provider"),
            Cell::new("Source"),
            Cell::new("Available"),
            Cell::new("Apps"),
            Cell::new("Time"),
            Cell::new("Error"),
        ]);
    for provider in &report.providers {
        table.add_row(vec![
            Cell::new(&provider.name),
            Cell::new(provider.source.as_str()),
            Cell::new(if provider.available { "yes" } else { "no" }),
            Cell::new(if provider.available {
                provider.app_count.to_string()
            } else {
                "—".to_string()
            }),
            Cell::new(format!("{} ms", provider.duration_ms)),
            Cell::new(provider.error.as_deref().unwrap_or("")),
        ]);
    }
    println!("{table}");
    println!(
        "{} provider(s) available · {} raw apps merged into {} unique applications · {} ms total",
        report.providers.iter().filter(|p| p.available).count(),
        report
            .providers
            .iter()
            .filter(|p| p.available)
            .map(|p| p.app_count)
            .sum::<usize>(),
        report.apps.len(),
        report.duration_ms
    );
    Ok(0)
}

// ---------------------------------------------------------------------------
// show
// ---------------------------------------------------------------------------

fn find_app<'a>(report: &'a ScanReport, target: &str) -> Result<&'a InstalledApp, String> {
    if let Some(app) = report.apps.iter().find(|app| app.uid == target) {
        return Ok(app);
    }
    // Allow `--source`-style IDs directly (`org.mozilla.firefox` or `dnf:bat`
    // are both tried). If ambiguous (same ID in two ecosystems), report the
    // candidate UIDs instead of guessing.
    let by_id: Vec<&InstalledApp> = report
        .apps
        .iter()
        .filter(|app| app.id == target || app.id.eq_ignore_ascii_case(target))
        .collect();
    match by_id.len() {
        0 => Err(format!(
            "no application matches `{target}` (run `almari` or `almari --all` to see UIDs)"
        )),
        1 => Ok(by_id[0]),
        _ => Err(format!(
            "`{target}` is ambiguous; use one of these UIDs: {}",
            by_id
                .iter()
                .map(|app| app.uid.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn cmd_show(cli: &Cli, target: &str) -> Result<u8, String> {
    let report = run_scan(cli);
    let app = find_app(&report, target)?;
    if cli.json {
        print_json(app)?;
        return Ok(0);
    }

    let mut rows: Vec<(&str, String)> = vec![
        ("Name", app.name.clone()),
        ("UID", app.uid.clone()),
        ("ID", app.id.clone()),
        ("Type", format!("{} ({})", app.app_type.label(), app.app_type.as_str())),
        ("Sources", sources_label(app)),
        ("Version", dash(app.version.as_deref()).to_string()),
        ("Size", dash(app.size.as_deref()).to_string()),
        ("Description", dash(app.description.as_deref()).to_string()),
        ("Origin", dash(app.origin_detail.as_deref()).to_string()),
        ("Executable", dash(app.exec_path.as_deref()).to_string()),
        (
            "Desktop file",
            app.desktop_file
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| "—".to_string()),
        ),
        ("Icon", dash(app.icon_name.as_deref()).to_string()),
        (
            "Uninstall command",
            app.uninstall_display()
                .unwrap_or_else(|| "— (not uninstallable by Almari)".to_string()),
        ),
        (
            "Dry-run command",
            app.dry_run_display()
                .unwrap_or_else(|| "— (no provider dry-run)".to_string()),
        ),
    ];
    rows.push((
        "Install date",
        dash(app.install_date.as_deref()).to_string(),
    ));
    let config = load_config();
    rows.push((
        "Pinned",
        if config.is_pinned(&app.uid) { "yes" } else { "no" }.to_string(),
    ));
    if let Some(info) = &app.update_info {
        rows.push((
            "Update available",
            format!(
                "{} → {}",
                dash(Some(info.current_version.as_str())),
                dash(Some(info.available_version.as_str()))
            ),
        ));
        rows.push((
            "Update command",
            almari::shell_join(&info.update_cmd),
        ));
    }
    if app.is_broken {
        rows.push((
            "Broken",
            app.broken_reason
                .as_deref()
                .unwrap_or("broken entry")
                .to_string(),
        ));
    }
    if let Some(container) = &app.distrobox_container {
        rows.push(("Distrobox container", container.clone()));
    }
    let leftover = almari::data_paths::detect_leftover_paths(app);
    if !leftover.is_empty() {
        rows.push((
            "Leftover data",
            leftover
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    if app.is_other {
        rows.push((
            "Visibility",
            "system/meta package (hidden unless --all)".to_string(),
        ));
    }
    let width = rows
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0)
        + 1;
    for (label, value) in rows {
        println!("{label:width$} {value}");
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// uninstall
// ---------------------------------------------------------------------------

fn render_plan(plan: &UninstallPlan, app: &InstalledApp) -> String {
    let mut out = String::new();
    out.push_str(&format!("Uninstall preview for {} ({})\n", app.name, app.id));
    out.push_str(&format!("  Source        : {}\n", plan.source.label()));
    out.push_str(&format!(
        "  Command       : {}\n",
        almari::shell_join(&plan.argv)
    ));
    match &plan.dry_run_argv {
        Some(argv) => out.push_str(&format!("  Dry-run       : {}\n", almari::shell_join(argv))),
        None => out.push_str("  Dry-run       : (not available for this ecosystem)\n"),
    }
    out.push_str(&format!(
        "  Preview       : {}\n",
        if plan.preview_available {
            "available"
        } else if plan.dry_run_argv.is_some() {
            "could not be generated"
        } else {
            "not available"
        }
    ));
    if !plan.would_remove.is_empty() {
        out.push_str(&format!(
            "  Would remove  : {} package(s), {} additional\n    {}\n",
            plan.would_remove.len(),
            plan.additional_package_count,
            plan.would_remove.join(", ")
        ));
    } else if plan.preview_available {
        out.push_str("  Would remove  : (the preview reported no packages)\n");
    }
    if !plan.dry_run_output.trim().is_empty() {
        let lines: Vec<&str> = plan.dry_run_output.lines().collect();
        out.push_str("  Preview output:\n");
        for line in lines.iter().take(25) {
            out.push_str(&format!("    {line}\n"));
        }
        if lines.len() > 25 {
            out.push_str(&format!("    … ({} more lines)\n", lines.len() - 25));
        }
    }
    if !plan.impact.additional_packages_removed.is_empty() {
        out.push_str(&format!(
            "  Additional packages removed: {}\n",
            plan.impact.additional_packages_removed.join(", ")
        ));
    }
    if plan.impact.leftover_data_paths.is_empty() {
        out.push_str("  Leftover data paths: (none detected)\n");
    } else {
        out.push_str("  Leftover data paths (only removed with --purge-data):\n");
        for path in &plan.impact.leftover_data_paths {
            out.push_str(&format!("    {}\n", path.display()));
        }
    }
    if plan.protected {
        out.push_str(&format!(
            "  PROTECTED     : {}\n",
            plan.protected_reason
                .as_deref()
                .unwrap_or("protected system component")
        ));
        if let Some(expected) = &plan.typed_confirmation {
            out.push_str(&format!(
                "  Confirmation  : type the package id exactly: {expected}\n"
            ));
        }
    }
    if !plan.can_uninstall {
        out.push_str(&format!(
            "  BLOCKED       : {}\n",
            plan.blocked_reason.as_deref().unwrap_or("no uninstall command")
        ));
    }
    for warning in &plan.warnings {
        out.push_str(&format!("  Warning: {warning}\n"));
    }
    if plan.can_uninstall {
        out.push_str(&format!(
            "  Verification  : after removal, only the {} provider is re-queried\n",
            plan.source.label()
        ));
    }
    out
}

fn prompt_line(prompt: &str) -> Option<String> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches(['\n', '\r']).trim().to_string()),
    }
}

fn confirm_yes(prompt: &str) -> bool {
    match prompt_line(prompt) {
        Some(answer) => matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"),
        None => false,
    }
}

fn cmd_uninstall(
    cli: &Cli,
    target: &str,
    dry_run: bool,
    yes: bool,
    confirm_name: Option<&str>,
    purge_data: bool,
) -> Result<u8, String> {
    let report = run_scan(cli);
    let app = find_app(&report, target)?;
    let plan = build_uninstall_plan(app, &SystemRunner);

    if dry_run {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_plan(&plan, app));
        }
        return Ok(if plan.can_uninstall { 0 } else { 1 });
    }

    if !plan.can_uninstall {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_plan(&plan, app));
        }
        return Ok(1);
    }

    // Decide how confirmation is supplied.
    let typed_confirmation: Option<String>;
    if plan.protected {
        let expected = plan
            .typed_confirmation
            .clone()
            .unwrap_or_else(|| app.id.clone());
        if let Some(name) = confirm_name {
            if name != expected {
                return Err(format!(
                    "typed confirmation `{name}` does not match the protected package id `{expected}`; nothing was executed"
                ));
            }
            typed_confirmation = Some(name.to_string());
        } else if yes {
            return Err(format!(
                "`{}` is protected: --yes is not enough, pass --confirm-name {expected} or confirm interactively",
                app.id
            ));
        } else {
            if !cli.json {
                print!("{}", render_plan(&plan, app));
            }
            if !io::stdin().is_terminal() {
                return Err(format!(
                    "`{}` is protected and stdin is not interactive; pass --confirm-name {expected}",
                    app.id
                ));
            }
            match prompt_line(&format!(
                "Type the package id `{expected}` to confirm uninstall (anything else cancels): "
            )) {
                Some(answer) if answer == expected => typed_confirmation = Some(answer),
                Some(_) => {
                    eprintln!("Confirmation did not match; nothing was executed.");
                    return Ok(1);
                }
                None => {
                    eprintln!("No confirmation received; cancelled.");
                    return Ok(1);
                }
            }
        }
    } else {
        if let Some(name) = confirm_name {
            // Harmless for non-protected apps, but let execute check it only
            // when needed; nothing to verify here.
            let _ = name;
        }
        if yes {
            typed_confirmation = None;
        } else {
            if cli.json {
                return Err(
                    "--json execution requires --yes (preview with --dry-run --json instead)"
                        .to_string(),
                );
            }
            print!("{}", render_plan(&plan, app));
            if !io::stdin().is_terminal() {
                return Err(
                    "stdin is not interactive; pass --yes to execute without prompting".to_string(),
                );
            }
            if !confirm_yes("Proceed with uninstall? [y/N]: ") {
                eprintln!("Cancelled; nothing was executed.");
                return Ok(1);
            }
            typed_confirmation = None;
        }
    }

    let result = execute_uninstall_with_options(
        app,
        &plan,
        typed_confirmation.as_deref(),
        Arc::new(SystemRunner),
        purge_data,
    );
    if cli.json {
        print_json(&result)?;
    } else {
        if !result.stdout.trim().is_empty() {
            print!("{}", result.stdout);
            if !result.stdout.ends_with('\n') {
                println!();
            }
        }
        if !result.stderr.trim().is_empty() {
            eprint!("{}", result.stderr);
            if !result.stderr.ends_with('\n') {
                eprintln!();
            }
        }
        println!("{}", result.summary());
        if let Some(note) = &result.verification_note {
            println!("Verification: {note}");
        }
        if let Some(note) = &result.purge_note {
            println!("Data cleanup: {note}");
        }
    }
    let ok = result.success && !result.cancelled && result.verified_removed != Some(false);
    Ok(if ok { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// updates / update
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct UpdateRow {
    uid: String,
    name: String,
    source: String,
    current_version: String,
    available_version: String,
    pinned: bool,
    update_cmd: Vec<String>,
}

fn render_update_plan(plan: &UpdatePlan) -> String {
    let mut out = String::new();
    out.push_str(&format!("Update plan for {} ({})\n", plan.name, plan.uid));
    out.push_str(&format!("  Source        : {}\n", plan.source.label()));
    out.push_str(&format!(
        "  Version       : {} → {}\n",
        dash(plan.current_version.as_deref()),
        dash(plan.available_version.as_deref())
    ));
    out.push_str(&format!(
        "  Command       : {}\n",
        if plan.argv.is_empty() {
            "—".to_string()
        } else {
            plan.shell_command()
        }
    ));
    if let Some(dry) = plan.dry_run_shell_command() {
        out.push_str(&format!("  Dry-run       : {dry}\n"));
    }
    out.push_str(&format!(
        "  Elevation     : {}\n",
        if plan.requires_elevation {
            "pkexec (single command)"
        } else {
            "not required"
        }
    ));
    out.push_str(&format!(
        "  Pinned        : {}\n",
        if plan.pinned { "yes (Update All skips it)" } else { "no" }
    ));
    for warning in &plan.warnings {
        out.push_str(&format!("  Warning: {warning}\n"));
    }
    if !plan.can_update {
        out.push_str(&format!(
            "  BLOCKED       : {}\n",
            plan.blocked_reason
                .as_deref()
                .unwrap_or("no update command available")
        ));
    }
    out
}

fn render_update_all_plan(plan: &UpdateAllPlan) -> String {
    let mut out = String::new();
    if plan.groups.is_empty() {
        out.push_str("No updates are available to apply.\n");
    } else {
        out.push_str(&format!(
            "Update All plan: {} update(s) across {} provider group(s)\n",
            plan.update_count,
            plan.groups.len()
        ));
        for group in &plan.groups {
            let scope = group
                .container
                .as_deref()
                .map(|container| format!("Distrobox container {container}"))
                .unwrap_or_else(|| group.source.label().to_string());
            out.push_str(&format!(
                "\n  {scope}: {} app(s) ({})\n",
                group.app_uids.len(),
                group.app_names.join(", ")
            ));
            out.push_str(&format!("    Command: {}\n", group.shell_command()));
            if let Some(dry) = group.dry_run_shell_command() {
                out.push_str(&format!("    Dry-run: {dry}\n"));
            }
            for warning in &group.warnings {
                out.push_str(&format!("    Warning: {warning}\n"));
            }
        }
    }
    if !plan.skipped_pinned.is_empty() {
        out.push_str(&format!(
            "\nSkipped pinned app(s): {}\n",
            plan.skipped_pinned.join(", ")
        ));
    }
    for warning in &plan.warnings {
        out.push_str(&format!("Warning: {warning}\n"));
    }
    out
}

fn cmd_updates(cli: &Cli) -> Result<u8, String> {
    let mut report = run_scan(cli);
    let check = check_all_updates(&mut report.apps, Arc::new(SystemRunner));
    let config = load_config();
    let apps = filter_apps(cli, &report.apps)?;
    let mut rows: Vec<UpdateRow> = apps
        .iter()
        .filter_map(|app| {
            let info = app.update_info.as_ref()?;
            Some(UpdateRow {
                uid: app.uid.clone(),
                name: app.name.clone(),
                source: app.primary_source().label().to_string(),
                current_version: if info.current_version.trim().is_empty() {
                    app.version.clone().unwrap_or_default()
                } else {
                    info.current_version.clone()
                },
                available_version: info.available_version.clone(),
                pinned: config.is_pinned(&app.uid),
                update_cmd: info.update_cmd.clone(),
            })
        })
        .collect();
    rows.sort_by(|a, b| (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid)));

    if cli.json {
        print_json(&rows)?;
        return Ok(0);
    }

    println!(
        "Almari · {} update(s) available · {} provider(s) checked · {} ms",
        rows.len(),
        check.providers_checked,
        check.duration_ms
    );
    for error in &check.errors {
        eprintln!("Warning: update check failed: {error}");
    }
    if rows.is_empty() {
        println!("All applications are up to date.");
        return Ok(0);
    }
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            Cell::new("App"),
            Cell::new("Source"),
            Cell::new("Current"),
            Cell::new("Available"),
            Cell::new("Pinned"),
            Cell::new("UID"),
        ]);
    for row in &rows {
        table.add_row(vec![
            Cell::new(&row.name),
            Cell::new(&row.source),
            Cell::new(dash(Some(&row.current_version))),
            Cell::new(dash(Some(&row.available_version))),
            Cell::new(if row.pinned { "yes" } else { "no" }),
            Cell::new(&row.uid),
        ]);
    }
    println!("{table}");
    Ok(0)
}

fn cmd_update(
    cli: &Cli,
    target: Option<&str>,
    all: bool,
    dry_run: bool,
    yes: bool,
) -> Result<u8, String> {
    if all {
        if target.is_some() {
            return Err("`--all` cannot be combined with a single application UID".to_string());
        }
        return cmd_update_all(cli, dry_run, yes);
    }
    let Some(target) = target else {
        return Err("pass an application UID (or `--all` to update every available update)".to_string());
    };
    let mut report = run_scan(cli);
    let check = check_all_updates(&mut report.apps, Arc::new(SystemRunner));
    if !cli.json {
        for error in &check.errors {
            eprintln!("Warning: update check failed: {error}");
        }
    }
    let app = find_app(&report, target)?;
    let config = load_config();
    let plan = build_update_plan(app, &config);

    if dry_run {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_update_plan(&plan));
        }
        return Ok(if plan.can_update { 0 } else { 1 });
    }
    if !plan.can_update {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_update_plan(&plan));
        }
        return Ok(1);
    }
    if cli.json && !yes {
        return Err(
            "--json execution requires --yes (preview with --dry-run --json instead)".to_string(),
        );
    }
    if !yes {
        if !io::stdin().is_terminal() {
            return Err("stdin is not interactive; pass --yes to execute without prompting".to_string());
        }
        print!("{}", render_update_plan(&plan));
        if !confirm_yes("Proceed with update? [y/N]: ") {
            eprintln!("Cancelled; nothing was executed.");
            return Ok(1);
        }
    }
    let result = execute_update(&plan, Arc::new(SystemRunner));
    if cli.json {
        print_json(&result)?;
    } else {
        if !result.stdout.trim().is_empty() {
            print!("{}", result.stdout);
            if !result.stdout.ends_with('\n') {
                println!();
            }
        }
        if !result.stderr.trim().is_empty() {
            eprint!("{}", result.stderr);
            if !result.stderr.ends_with('\n') {
                eprintln!();
            }
        }
        println!("{}", result.summary());
        if let Some(note) = &result.note {
            println!("{note}");
        }
    }
    Ok(if result.success && !result.cancelled { 0 } else { 1 })
}

fn cmd_update_all(cli: &Cli, dry_run: bool, yes: bool) -> Result<u8, String> {
    let mut report = run_scan(cli);
    let check = check_all_updates(&mut report.apps, Arc::new(SystemRunner));
    let config = load_config();
    let apps = filter_apps(cli, &report.apps)?;
    let plan = build_update_all_plan(&apps, &config.pinned_uids);

    if dry_run {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_update_all_plan(&plan));
        }
        return Ok(0);
    }
    if plan.groups.is_empty() {
        if cli.json {
            print_json(&plan)?;
        } else {
            print!("{}", render_update_all_plan(&plan));
        }
        return Ok(0);
    }
    if cli.json && !yes {
        return Err(
            "--json execution requires --yes (preview with --dry-run --json instead)".to_string(),
        );
    }
    if !yes {
        if !io::stdin().is_terminal() {
            return Err("stdin is not interactive; pass --yes to execute without prompting".to_string());
        }
        print!("{}", render_update_all_plan(&plan));
        if !confirm_yes("Proceed with all updates? [y/N]: ") {
            eprintln!("Cancelled; nothing was executed.");
            return Ok(1);
        }
    }
    let results = execute_update_all(&plan, Arc::new(SystemRunner));
    if cli.json {
        print_json(&results)?;
    } else {
        println!(
            "Checked {} provider(s), found {} update(s).",
            check.providers_checked, check.updates_found
        );
        for (index, result) in results.iter().enumerate() {
            let group = &plan.groups[index];
            println!("\n$ {}", group.shell_command());
            if !result.stdout.trim().is_empty() {
                print!("{}", result.stdout);
                if !result.stdout.ends_with('\n') {
                    println!();
                }
            }
            if !result.stderr.trim().is_empty() {
                eprint!("{}", result.stderr);
                if !result.stderr.ends_with('\n') {
                    eprintln!();
                }
            }
            print!("{}", result.summary());
            if let Some(note) = &result.note {
                print!(" — {note}");
            }
            println!();
        }
        if !plan.skipped_pinned.is_empty() {
            println!("Skipped pinned: {}", plan.skipped_pinned.join(", "));
        }
    }
    let ok = results.iter().all(|result| result.success && !result.cancelled);
    Ok(if ok { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// self-update, changelog, guide, pin, snapshots, diff, export
// ---------------------------------------------------------------------------

fn cmd_self_update(cli: &Cli, check_only: bool) -> Result<u8, String> {
    let status = check_self_update(true).map_err(|err| err.to_string())?;
    if check_only {
        if cli.json {
            print_json(&status)?;
            return Ok(0);
        }
        println!("Current version : {}", status.current_version);
        println!("Latest version  : {}", status.latest_version);
        println!("Install method  : {}", status.install_method.label());
        if status.update_available {
            println!("Update available: yes (v{})", status.latest_version);
        } else {
            println!("Update available: no");
        }
        if let Some(command) = status.manual_upgrade_command() {
            println!("Upgrade command : {command}");
        } else if status.update_available {
            println!("Install method  : user-space; run `almari self-update` to apply safely (SHA-256 verified)");
        }
        if status.update_available && !status.release_notes.trim().is_empty() {
            println!("\nRelease notes:\n{}", status.release_notes.trim());
        }
        if let Some(url) = &status.release_url {
            println!("Release page    : {url}");
        }
        return Ok(0);
    }

    let outcome = apply_self_update(&status, Arc::new(SystemRunner)).map_err(|err| err.to_string())?;
    if cli.json {
        print_json(&outcome)?;
    } else {
        println!("{}", outcome.message());
        if let SelfUpdateOutcome::ManualCommand { command, .. } = &outcome {
            println!("Copy command: {command}");
        }
    }
    Ok(0)
}

fn cmd_changelog(cli: &Cli) -> Result<u8, String> {
    if cli.json {
        print_json(&RELEASES)?;
    } else {
        print!("{}", format_all());
    }
    Ok(0)
}

fn cmd_guide(cli: &Cli) -> Result<u8, String> {
    if cli.json {
        let steps: Vec<serde_json::Value> = GUIDE_STEPS
            .iter()
            .enumerate()
            .map(|(index, step)| {
                serde_json::json!({
                    "step": index + 1,
                    "title": step.title,
                    "summary": step.summary,
                    "details": step.details,
                })
            })
            .collect();
        print_json(&steps)?;
    } else {
        print!("{}", guide_text());
    }
    Ok(0)
}

fn cmd_pin(cli: &Cli, uid: &str, pin: bool) -> Result<u8, String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("UID cannot be empty".to_string());
    }
    let before = load_config();
    let config = if pin {
        pin_uid(uid).map_err(|err| format!("could not save config: {err}"))?
    } else {
        unpin_uid(uid).map_err(|err| format!("could not save config: {err}"))?
    };
    let changed = if pin {
        !before.is_pinned(uid)
    } else {
        before.is_pinned(uid)
    };
    if cli.json {
        print_json(&serde_json::json!({
            "uid": uid,
            "pinned": pin,
            "changed": changed,
            "pinned_uids": config.pinned_uids,
        }))?;
    } else if pin {
        if changed {
            println!("Pinned {uid}");
        } else {
            println!("Already pinned: {uid}");
        }
    } else if changed {
        println!("Unpinned {uid}");
    } else {
        println!("Not pinned: {uid}");
    }
    Ok(0)
}

fn cmd_snapshot(cli: &Cli, action: SnapshotCommand) -> Result<u8, String> {
    match action {
        SnapshotCommand::Save { label } => {
            let report = run_scan(cli);
            let apps = filter_apps(cli, &report.apps)?;
            let path = save_snapshot(&apps, label.as_deref())
                .map_err(|err| format!("could not save snapshot: {err}"))?;
            if cli.json {
                print_json(&serde_json::json!({
                    "path": path,
                    "apps": apps.len(),
                    "label": label,
                }))?;
            } else {
                println!(
                    "Saved snapshot {} ({} applications)",
                    path.display(),
                    apps.len()
                );
            }
            Ok(0)
        }
        SnapshotCommand::List => {
            let snapshots = list_snapshots();
            if cli.json {
                let rows: Vec<serde_json::Value> = snapshots
                    .iter()
                    .map(|saved| {
                        serde_json::json!({
                            "file_name": saved.file_name,
                            "path": saved.path,
                            "timestamp": saved.snapshot.timestamp,
                            "label": saved.snapshot.label,
                            "apps": saved.snapshot.apps.len(),
                        })
                    })
                    .collect();
                print_json(&rows)?;
                return Ok(0);
            }
            if snapshots.is_empty() {
                println!("No snapshots saved yet. Run `almari snapshot save` to create one.");
                return Ok(0);
            }
            let mut table = Table::new();
            table
                .load_style(UTF8_FULL)
                .set_content_arrangement(ContentArrangement::Dynamic)
                .set_header(vec![
                    Cell::new("File"),
                    Cell::new("Timestamp"),
                    Cell::new("Label"),
                    Cell::new("Apps"),
                ]);
            for saved in &snapshots {
                table.add_row(vec![
                    Cell::new(&saved.file_name),
                    Cell::new(saved.snapshot.timestamp.to_string()),
                    Cell::new(saved.snapshot.label.as_deref().unwrap_or("—")),
                    Cell::new(saved.snapshot.apps.len().to_string()),
                ]);
            }
            println!("{table}");
            Ok(0)
        }
    }
}

fn cmd_diff(cli: &Cli, snapshot: Option<&str>) -> Result<u8, String> {
    let saved = resolve_snapshot(snapshot)?;
    let report = run_scan(cli);
    let apps = filter_apps(cli, &report.apps)?;
    let diff = diff_snapshot_against_current(&saved.snapshot, &apps);
    if cli.json {
        print_json(&diff)?;
    } else {
        print!("{}", format_diff(&diff, &saved.file_name, "current inventory"));
    }
    Ok(0)
}

fn cmd_export(cli: &Cli, format: &str, output: Option<&std::path::Path>) -> Result<u8, String> {
    let format = ExportFormat::from_str(format)?;
    let report = run_scan(cli);
    let apps = filter_apps(cli, &report.apps)?;
    let content = export_inventory(&apps, format);
    if let Some(path) = output {
        write_export(path, &content, format)
            .map_err(|err| format!("could not write {}: {err}", path.display()))?;
        if cli.json {
            print_json(&serde_json::json!({
                "output": path,
                "format": format.as_str(),
                "apps": apps.len(),
            }))?;
        } else {
            println!(
                "Exported {} application(s) as {} to {}",
                apps.len(),
                format.as_str(),
                path.display()
            );
        }
    } else {
        print!("{content}");
        if !content.ends_with('\n') {
            println!();
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use almari::model::SourceKind;

    #[test]
    fn cli_parses_global_flags_before_and_after_subcommand() {
        let cli = Cli::try_parse_from([
            "almari",
            "--json",
            "--source",
            "flatpak,native",
            "--type",
            "gui",
            "--search",
            "web browser",
            "--all",
            "list",
        ])
        .unwrap();
        assert!(cli.json);
        assert_eq!(cli.source, vec!["flatpak,native"]);
        assert_eq!(cli.r#type.as_deref(), Some("gui"));
        assert_eq!(cli.search.as_deref(), Some("web browser"));
        assert!(cli.all);
        assert!(matches!(cli.command, Some(Command::List)));

        let filter = build_filter(&cli).unwrap();
        assert_eq!(
            filter.sources,
            vec![
                SourceKind::Flatpak,
                SourceKind::Dnf,
                SourceKind::Apt,
                SourceKind::Pacman,
                SourceKind::Zypper,
                SourceKind::Apk,
                SourceKind::Nix
            ]
        );
        assert_eq!(filter.app_type, Some(AppType::Gui));
        assert!(filter.include_other);
    }

    #[test]
    fn uninstall_subcommand_flags_parse() {
        let cli = Cli::try_parse_from([
            "almari",
            "uninstall",
            "dnf:foo",
            "--dry-run",
            "--confirm-name",
            "foo",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Uninstall {
                uid,
                dry_run,
                yes,
                confirm_name,
                purge_data,
            }) => {
                assert_eq!(uid, "dnf:foo");
                assert!(dry_run);
                assert!(!yes);
                assert_eq!(confirm_name.as_deref(), Some("foo"));
                assert!(!purge_data);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn invalid_type_is_rejected() {
        let cli = Cli::try_parse_from(["almari", "--type", "bogus"]).unwrap();
        assert!(build_filter(&cli).is_err());
    }
    #[test]
    fn v020_subcommands_and_flags_parse() {
        let list = Cli::try_parse_from([
            "almari",
            "list",
            "--updates",
            "--broken",
            "--pinned",
            "--sort",
            "size",
        ])
        .unwrap();
        assert!(list.updates);
        assert!(list.broken);
        assert!(list.pinned);
        assert_eq!(list.sort.as_deref(), Some("size"));
        assert!(matches!(list.command, Some(Command::List)));

        let updates = Cli::try_parse_from(["almari", "updates"]).unwrap();
        assert!(matches!(updates.command, Some(Command::Updates)));

        let update = Cli::try_parse_from([
            "almari", "update", "dnf:bat", "--dry-run", "--yes",
        ])
        .unwrap();
        match update.command {
            Some(Command::Update { uid, all, dry_run, yes }) => {
                assert_eq!(uid.as_deref(), Some("dnf:bat"));
                assert!(!all);
                assert!(dry_run);
                assert!(yes);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let update_all = Cli::try_parse_from(["almari", "update", "--all", "--dry-run"]).unwrap();
        match update_all.command {
            Some(Command::Update { uid, all, dry_run, .. }) => {
                assert!(uid.is_none());
                assert!(all);
                assert!(dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let self_update = Cli::try_parse_from(["almari", "self-update", "--check"]).unwrap();
        assert!(matches!(self_update.command, Some(Command::SelfUpdate { check: true })));
        assert!(matches!(
            Cli::try_parse_from(["almari", "changelog"]).unwrap().command,
            Some(Command::Changelog)
        ));
        assert!(matches!(
            Cli::try_parse_from(["almari", "guide"]).unwrap().command,
            Some(Command::Guide)
        ));
        match Cli::try_parse_from(["almari", "pin", "dnf:bat"]).unwrap().command {
            Some(Command::Pin { uid }) => assert_eq!(uid, "dnf:bat"),
            other => panic!("unexpected command: {other:?}"),
        }
        match Cli::try_parse_from(["almari", "unpin", "dnf:bat"]).unwrap().command {
            Some(Command::Unpin { uid }) => assert_eq!(uid, "dnf:bat"),
            other => panic!("unexpected command: {other:?}"),
        }
        match Cli::try_parse_from(["almari", "snapshot", "save", "--label", "baseline"])
            .unwrap()
            .command
        {
            Some(Command::Snapshot { action: SnapshotCommand::Save { label } }) => {
                assert_eq!(label.as_deref(), Some("baseline"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        assert!(matches!(
            Cli::try_parse_from(["almari", "snapshot", "list"]).unwrap().command,
            Some(Command::Snapshot { action: SnapshotCommand::List })
        ));
        match Cli::try_parse_from(["almari", "diff", "baseline"]).unwrap().command {
            Some(Command::Diff { snapshot }) => assert_eq!(snapshot.as_deref(), Some("baseline")),
            other => panic!("unexpected command: {other:?}"),
        }
        match Cli::try_parse_from([
            "almari", "export", "--format", "script", "--output", "reinstall.sh",
        ])
        .unwrap()
        .command
        {
            Some(Command::Export { format, output }) => {
                assert_eq!(format, "script");
                assert_eq!(output.as_deref(), Some(std::path::Path::new("reinstall.sh")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        match Cli::try_parse_from(["almari", "uninstall", "dnf:foo", "--purge-data"])
            .unwrap()
            .command
        {
            Some(Command::Uninstall { purge_data, .. }) => assert!(purge_data),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn sort_flag_validation_and_filter_flags() {
        let cli = Cli::try_parse_from(["almari", "list", "--sort", "date", "--broken"])
            .unwrap();
        assert_eq!(parse_sort(&cli).unwrap(), Some(SortKey::Date));
        let mut filter = build_filter(&cli).unwrap();
        assert!(filter.only_broken);
        filter = filter.with_only_updates(true);
        assert!(filter.only_updates);
        let bad = Cli::try_parse_from(["almari", "list", "--sort", "nonsense"]).unwrap();
        assert!(parse_sort(&bad).is_err());
    }

}
