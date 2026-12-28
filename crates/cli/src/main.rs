//! `almari` — command-line interface for the Almari application inventory.
//!
//! Default action (no subcommand) lists discovered applications in a table,
//! or as a JSON array with `--json`. Subcommands add provider diagnostics
//! (`sources`), single-record inspection (`show`), and dry-run-first safe
//! removal (`uninstall`).

use almari::exec::SystemRunner;
use almari::filter::{parse_source_selectors, Filter};
use almari::model::{AppType, InstalledApp, UninstallPlan};
use almari::uninstall::{build_uninstall_plan, execute_uninstall};
use almari::{scan_all, scan_with_cache, ScanReport};
use clap::{Parser, Subcommand};
use comfy_table::{presets::UTF8_FULL, Cell, ContentArrangement, Table};
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "almari",
    version,
    about = "Almari — inventory of installed Linux applications across package managers, Flatpak, Snap, Distrobox, AppImages and developer toolchains",
    long_about = "Almari discovers user-facing applications from native package managers (DNF, APT, Pacman, Zypper, APK, Nix), universal formats (Flatpak, Snap, AppImage), Distrobox containers, developer toolchains (Cargo, pipx, npm, Homebrew) and ~/.local/bin. Desktop entries are merged into their owning package so each application appears once.\n\nRun without a subcommand to list applications."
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
    },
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
        } => cmd_uninstall(&cli, &uid, dry_run, yes, confirm_name.as_deref()),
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
    Ok(Filter::new()
        .with_sources(sources)
        .with_type(app_type)
        .with_search(cli.search.clone())
        .with_include_other(cli.all))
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
    let filter = build_filter(cli)?;
    let report = run_scan(cli);
    let apps = filter.apply(&report.apps);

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

    let result = execute_uninstall(app, &plan, typed_confirmation.as_deref(), Arc::new(SystemRunner));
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
    }
    let ok = result.success && !result.cancelled && result.verified_removed != Some(false);
    Ok(if ok { 0 } else { 1 })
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
            }) => {
                assert_eq!(uid, "dnf:foo");
                assert!(dry_run);
                assert!(!yes);
                assert_eq!(confirm_name.as_deref(), Some("foo"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn invalid_type_is_rejected() {
        let cli = Cli::try_parse_from(["almari", "--type", "bogus"]).unwrap();
        assert!(build_filter(&cli).is_err());
    }
}
