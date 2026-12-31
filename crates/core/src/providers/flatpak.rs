//! Flatpak provider (`flatpak list --app`).

use super::{run_capture_stdout, run_update_check, AppSource, ProviderError};
use crate::exec::{argv, CommandRunner, SystemRunner};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::make_update_info;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Preferred columns: the five fields from the original blueprint plus the
/// optional `size` and `description` fields shown in the detail inspector.
/// They have been supported by `flatpak list --columns` since Flatpak 1.2.
const COLUMNS_EXTENDED: &str =
    "--columns=name,application,version,origin,installation,size,description";
/// Legacy column set used as a fallback for very old Flatpak builds.
const COLUMNS_LEGACY: &str = "--columns=name,application,version,origin,installation";

pub struct FlatpakProvider {
    runner: Arc<dyn CommandRunner>,
}

impl FlatpakProvider {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemRunner))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }
}

impl Default for FlatpakProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl AppSource for FlatpakProvider {
    fn name(&self) -> &'static str {
        "Flatpak"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("flatpak")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let extended = argv("flatpak", &["list", "--app", COLUMNS_EXTENDED]);
        match run_capture_stdout(self.runner.as_ref(), "flatpak", &extended) {
            Ok(output) => Ok(parse_flatpak_list(&output.stdout)),
            Err(first_error) => {
                // Older Flatpak releases may reject `size`/`description`;
                // retry with the original five columns.
                let legacy = argv("flatpak", &["list", "--app", COLUMNS_LEGACY]);
                match run_capture_stdout(self.runner.as_ref(), "flatpak", &legacy) {
                    Ok(output) => Ok(parse_flatpak_list(&output.stdout)),
                    Err(_) => Err(first_error),
                }
            }
        }
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        // Check --system, --user, and every custom installation discovered
        // from the installed app list (e.g. `fedora`). A scope that is not
        // present on this host is skipped gracefully.
        let mut installations = vec!["system".to_string(), "user".to_string()];
        let discover = argv("flatpak", &["list", "--app", "--columns=installation"]);
        if let Ok(output) = run_update_check(self.runner.as_ref(), "flatpak", &discover) {
            if output.success || !output.stdout.trim().is_empty() {
                for raw_line in output.stdout.lines() {
                    let name = raw_line.trim();
                    if name.is_empty()
                        || name.eq_ignore_ascii_case("installation")
                        || installations.iter().any(|known| known.eq_ignore_ascii_case(name))
                    {
                        continue;
                    }
                    installations.push(name.to_string());
                }
            }
        }

        let mut updates = HashMap::new();
        let mut first_error: Option<ProviderError> = None;
        let mut any_scope_checked = false;
        for installation in &installations {
            let scope_args = flatpak_scope_args_for_installation(installation);
            let mut cmd = vec![
                "flatpak".to_string(),
                "remote-ls".to_string(),
                "--updates".to_string(),
                "--columns=application,version".to_string(),
            ];
            cmd.extend(scope_args.iter().cloned());
            match run_update_check(self.runner.as_ref(), "flatpak", &cmd) {
                Ok(output) => {
                    if output.success || !output.stdout.trim().is_empty() {
                        any_scope_checked = true;
                        updates.extend(parse_flatpak_updates(&output.stdout, installation));
                    }
                }
                Err(err) if err.is_missing_program() => return Ok(HashMap::new()),
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if !any_scope_checked {
            if let Some(err) = first_error {
                return Err(err);
            }
        }
        Ok(updates)
    }
}

/// Scope flags for a Flatpak installation name, matching the scan provider.
fn flatpak_scope_args_for_installation(installation: &str) -> Vec<String> {
    match installation.to_ascii_lowercase().as_str() {
        "user" => vec!["--user".to_string()],
        "system" => vec!["--system".to_string()],
        _ => vec![format!("--installation={installation}")],
    }
}

/// Parse `flatpak remote-ls --updates --columns=application,version` output
/// for one installation scope into update records keyed by the same UID shape
/// the scan provider produces (`flatpak:<id>` for system,
/// `flatpak:<id>@<installation>` for user/custom scopes).
pub fn parse_flatpak_updates(output: &str, installation: &str) -> HashMap<String, UpdateInfo> {
    let scope_lower = installation.to_ascii_lowercase();
    let scope_args = flatpak_scope_args_for_installation(installation);
    let mut updates = HashMap::new();
    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = if line.contains('\t') {
            line.split('\t').collect()
        } else {
            line.split_whitespace().collect()
        };
        let app_id = fields.first().copied().unwrap_or("").trim();
        if app_id.is_empty()
            || app_id.eq_ignore_ascii_case("application")
            || app_id.eq_ignore_ascii_case("name")
        {
            continue;
        }
        let available = fields.get(1).copied().unwrap_or("").trim();
        if available == "-" {
            continue;
        }
        let Some(info) = make_update_info(SourceKind::Flatpak, app_id, "", available, &scope_args)
        else {
            continue;
        };
        let key = if scope_lower == "system" {
            format!("flatpak:{app_id}")
        } else {
            format!("flatpak:{app_id}@{scope_lower}")
        };
        updates.insert(key, info);
    }
    updates
}

/// Parse the tab-separated output of
/// `flatpak list --app --columns=name,application,version,origin,installation,size,description`
/// (or the legacy five-column variant without `size`/`description`).
///
/// The same `application` ID can legitimately be installed in more than one
/// installation scope (system and user, or a custom installation). Records
/// are never dropped: the default system scope keeps the canonical
/// `flatpak:{app_id}` UID and other scopes append `@{installation}` (for
/// example `flatpak:org.example.App@user`), so each record keeps a distinct,
/// deterministic identity and its own scope-appropriate uninstall command.
pub fn parse_flatpak_list(output: &str) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut seen_uids: HashSet<String> = HashSet::new();

    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || !line.contains('\t') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 2 {
            continue;
        }
        let name = fields.first().copied().unwrap_or("").trim();
        let app_id = fields.get(1).copied().unwrap_or("").trim();
        if app_id.is_empty() || app_id.eq_ignore_ascii_case("application") {
            continue;
        }
        if name.eq_ignore_ascii_case("name")
            && fields
                .get(1)
                .map(|f| f.trim().eq_ignore_ascii_case("application"))
                .unwrap_or(false)
        {
            continue;
        }
        let version = fields
            .get(2)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "-");
        let origin = fields.get(3).map(|s| s.trim()).unwrap_or("");
        let installation = fields
            .get(4)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "-")
            .unwrap_or("system");
        let size = fields
            .get(5)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "-");
        let description = fields
            .get(6)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "-");
        let display_name = if name.is_empty() { app_id } else { name };

        let scope_lower = installation.to_ascii_lowercase();
        let scope_flag = match scope_lower.as_str() {
            "user" => "--user".to_string(),
            "system" => "--system".to_string(),
            _ => format!("--installation={installation}"),
        };
        let origin_label = if origin.is_empty() {
            installation.to_string()
        } else {
            format!("{origin} ({installation})")
        };

        // Canonical UID for the default system scope; other scopes are
        // qualified so duplicates across installations remain distinct.
        let mut uid_id = app_id.to_string();
        if scope_lower != "system" {
            uid_id = format!("{app_id}@{scope_lower}");
        }
        let mut suffix = 2;
        while !seen_uids.insert(uid_id.clone()) {
            // Same app ID in the same scope twice (for example different
            // branches); keep both deterministically.
            uid_id = format!(
                "{app_id}@{scope_lower}#{}",
                suffix
            );
            suffix += 1;
        }

        let mut app = InstalledApp::new(SourceKind::Flatpak, app_id, display_name)
            .with_app_type(AppType::Gui)
            .with_optional_version(version.map(str::to_string))
            .with_optional_size(size.map(str::to_string))
            .with_optional_description(description.map(str::to_string))
            .with_icon(app_id)
            .with_origin(origin_label)
            .with_uninstall(vec![
                "flatpak".to_string(),
                "uninstall".to_string(),
                "-y".to_string(),
                scope_flag,
                app_id.to_string(),
            ]);
        if uid_id != app_id {
            app.uid = format!("{}:{uid_id}", SourceKind::Flatpak.as_str());
        }
        apps.push(app);
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CommandOutput, ExecError};
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn parses_rows_and_builds_scope_aware_commands() {
        let output = "Extension Manager\tcom.mattjakeman.ExtensionManager\t0.7.0\tflathub\tsystem\n\
Mixtapes\tcom.pocoguy.Muse\t2026-12-06.0\tmixtapes\tuser\n\
Blanket\tcom.rafaelmardojai.Blanket\t\tflathub\tsystem\n";
        let apps = parse_flatpak_list(output);
        assert_eq!(apps.len(), 3);
        let ext = &apps[0];
        assert_eq!(ext.uid, "flatpak:com.mattjakeman.ExtensionManager");
        assert_eq!(ext.name, "Extension Manager");
        assert_eq!(ext.version.as_deref(), Some("0.7.0"));
        assert_eq!(ext.origin_detail.as_deref(), Some("flathub (system)"));
        assert_eq!(ext.app_type, AppType::Gui);
        assert_eq!(ext.size, None);
        assert_eq!(ext.description, None);
        assert_eq!(
            ext.uninstall_cmd,
            vec!["flatpak", "uninstall", "-y", "--system", "com.mattjakeman.ExtensionManager"]
        );
        let mix = &apps[1];
        assert_eq!(mix.uid, "flatpak:com.pocoguy.Muse@user");
        assert_eq!(mix.id, "com.pocoguy.Muse");
        assert_eq!(mix.uninstall_cmd[3], "--user");
        assert_eq!(apps[2].version, None);
    }

    #[test]
    fn parses_size_description_and_custom_installation() {
        let output = include_str!("../../tests/fixtures/flatpak_list.tsv");
        let apps = parse_flatpak_list(output);
        assert_eq!(apps.len(), 3);

        let vlc = apps.iter().find(|a| a.id == "org.videolan.VLC").unwrap();
        assert_eq!(vlc.size.as_deref(), Some("149.8 MB"));
        assert_eq!(
            vlc.description.as_deref(),
            Some("VLC media player, the open-source multimedia player")
        );
        assert_eq!(vlc.version.as_deref(), Some("3.0.24"));
        assert_eq!(vlc.app_type, AppType::Gui);

        let music = apps.iter().find(|a| a.id == "com.pocoguy.Muse").unwrap();
        assert_eq!(music.uid, "flatpak:com.pocoguy.Muse@user");
        assert_eq!(music.size.as_deref(), Some("192.3 MB"));
        assert_eq!(music.uninstall_cmd[3], "--user");

        let custom = apps.iter().find(|a| a.id == "org.example.Custom").unwrap();
        assert_eq!(custom.uid, "flatpak:org.example.Custom@fedora");
        assert_eq!(custom.origin_detail.as_deref(), Some("flathub (fedora)"));
        assert_eq!(custom.uninstall_cmd[3], "--installation=fedora");
    }

    #[test]
    fn keeps_same_app_id_in_system_and_user_as_distinct_records() {
        let output = "Example\torg.example.App\t1.0\tflathub\tsystem\t10 MB\tSystem copy\n\
Example\torg.example.App\t1.1\tflathub\tuser\t11 MB\tUser copy\n";
        let apps = parse_flatpak_list(output);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].uid, "flatpak:org.example.App");
        assert_eq!(apps[0].uninstall_cmd[3], "--system");
        assert_eq!(apps[0].size.as_deref(), Some("10 MB"));
        assert_eq!(apps[1].uid, "flatpak:org.example.App@user");
        assert_eq!(apps[1].uninstall_cmd[3], "--user");
        assert_eq!(apps[1].description.as_deref(), Some("User copy"));

        // Same app ID and scope twice (different branches) still yields
        // unique, deterministic UIDs.
        let dup = "Example\torg.example.App\t1.0\tflathub\tsystem\n\
Example\torg.example.App\t1.1\tflathub\tsystem\n";
        let apps = parse_flatpak_list(dup);
        assert_eq!(apps[0].uid, "flatpak:org.example.App");
        assert_eq!(apps[1].uid, "flatpak:org.example.App@system#2");
    }

    #[test]
    fn parses_update_rows_per_installation_scope() {
        let fixture = include_str!("../../tests/fixtures/flatpak_updates.tsv");
        let system = parse_flatpak_updates(fixture, "system");
        let firefox = system.get("flatpak:org.mozilla.firefox").expect("firefox");
        assert_eq!(firefox.available_version, "134.0");
        assert_eq!(
            firefox.update_cmd,
            vec!["flatpak", "update", "-y", "--system", "org.mozilla.firefox"]
        );
        assert!(!firefox.is_userspace);

        let user = parse_flatpak_updates(fixture, "user");
        let user_app = user.get("flatpak:org.example.UserApp@user").expect("user app");
        assert_eq!(
            user_app.update_cmd,
            vec!["flatpak", "update", "-y", "--user", "org.example.UserApp"]
        );
        assert!(user_app.is_userspace);

        let custom = parse_flatpak_updates(fixture, "fedora");
        let custom_app = custom.get("flatpak:org.example.Custom@fedora").expect("custom");
        assert_eq!(
            custom_app.update_cmd,
            vec!["flatpak", "update", "-y", "--installation=fedora", "org.example.Custom"]
        );
    }

    #[test]
    fn check_updates_checks_user_system_and_custom_scopes() {
        let (runner, calls) = mock(|argv| {
            if argv.iter().any(|a| a == "list") {
                Ok(out(argv, true, "system\nuser\nfedora\n"))
            } else if argv.iter().any(|a| a == "--installation=fedora") {
                Ok(out(argv, true, "org.example.Custom\t2.0\n"))
            } else if argv.iter().any(|a| a == "--user") {
                Ok(out(argv, true, "org.example.UserApp\t1.2\n"))
            } else {
                Ok(out(argv, true, "org.mozilla.firefox\t134.0\n"))
            }
        });
        let provider = FlatpakProvider::with_runner(runner);
        let updates = provider.check_updates().unwrap();
        assert!(updates.contains_key("flatpak:org.mozilla.firefox"));
        assert!(updates.contains_key("flatpak:org.example.UserApp@user"));
        assert!(updates.contains_key("flatpak:org.example.Custom@fedora"));
        let recorded = calls.lock().unwrap().clone();
        assert!(recorded.iter().any(|a| a.iter().any(|x| x == "--user")));
        assert!(recorded.iter().any(|a| a.iter().any(|x| x == "--system")));
        assert!(recorded.iter().any(|a| a.iter().any(|x| x == "--installation=fedora")));
    }

    #[test]
    fn skips_header_and_blank_lines() {
        let output = "Name\tApplication\tVersion\tOrigin\tInstallation\tSize\tDescription\n\nFirefox\torg.mozilla.firefox\t128.0\tflathub\tsystem\t250 MB\tWeb browser\n";
        let apps = parse_flatpak_list(output);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "org.mozilla.firefox");
        assert_eq!(apps[0].size.as_deref(), Some("250 MB"));
    }

    struct MockRunner {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        handler: Box<dyn Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync>,
    }

    impl CommandRunner for MockRunner {
        fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, ExecError> {
            self.calls.lock().unwrap().push(argv.to_vec());
            (self.handler)(argv)
        }
    }

    fn mock(
        handler: impl Fn(&[String]) -> Result<CommandOutput, ExecError> + Send + Sync + 'static,
    ) -> (Arc<MockRunner>, Arc<Mutex<Vec<Vec<String>>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(MockRunner {
                calls: calls.clone(),
                handler: Box::new(handler),
            }),
            calls,
        )
    }

    fn out(argv: &[String], success: bool, stdout: &str) -> CommandOutput {
        CommandOutput {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            exit_code: Some(if success { 0 } else { 1 }),
            success,
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    #[test]
    fn scan_requests_extended_columns_and_falls_back_to_legacy() {
        let (runner, calls) = mock(|argv| {
            if argv.iter().any(|a| a.contains("size")) {
                Ok(out(argv, false, ""))
            } else {
                Ok(out(
                    argv,
                    true,
                    "Firefox\torg.mozilla.firefox\t128.0\tflathub\tsystem\n",
                ))
            }
        });
        let provider = FlatpakProvider::with_runner(runner);
        let apps = provider.scan().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "org.mozilla.firefox");
        assert_eq!(apps[0].size, None);
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert!(recorded[0]
            .iter()
            .any(|a| a == "--columns=name,application,version,origin,installation,size,description"));
        assert!(recorded[1]
            .iter()
            .any(|a| a == "--columns=name,application,version,origin,installation"));

        // When both variants fail, the error is reported.
        let (runner, _) = mock(|argv| Ok(out(argv, false, "")));
        let provider = FlatpakProvider::with_runner(runner);
        assert!(provider.scan().is_err());
    }
}
