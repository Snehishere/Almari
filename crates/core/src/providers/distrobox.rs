//! Distrobox provider: containers, exported GUI `.desktop` entries and
//! exported CLI wrappers in `~/.local/bin`.
//!
//! Distrobox exports live entirely in user directories, outside every host
//! package database:
//!
//! * Containers are listed by `distrobox list --no-color` and removed with
//!   `distrobox rm -f <name>`.
//! * Exported GUI apps are `~/.local/share/applications/*.desktop` files whose
//!   `Exec=` calls `distrobox-enter ... -- <command>`.
//! * Exported CLI tools are small `#!/bin/sh` wrappers in `~/.local/bin` that
//!   contain `distrobox-enter`.
//!
//! `distrobox-export --delete` only works from *inside* the container (it
//! requires `/run/.containerenv`), so removing an exported app moves its
//! `.desktop` file / wrapper to the user's trash instead.

use super::{run_update_check, strip_ansi, AppSource, ProviderError};
use crate::desktop::{self, DesktopEntry};
use crate::exec::{argv, is_executable_file, CommandRunner, SystemRunner, DEFAULT_TIMEOUT};
use crate::model::{AppType, InstalledApp, SourceKind, UpdateInfo};
use crate::update::{distrobox_enter_argv, make_update_info};
use crate::paths::{desktop_application_dirs, local_bin_dir, trash_argv};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Maximum number of leading bytes inspected when identifying a wrapper.
const WRAPPER_PROBE_BYTES: usize = 512;

pub struct DistroboxProvider {
    runner: Arc<dyn CommandRunner>,
    desktop_dirs: Vec<PathBuf>,
    local_bin: PathBuf,
}

impl DistroboxProvider {
    pub fn new() -> Self {
        Self {
            runner: Arc::new(SystemRunner),
            desktop_dirs: desktop_application_dirs(),
            local_bin: local_bin_dir(),
        }
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            ..Self::new()
        }
    }

    /// Test constructor with explicit user directories.
    pub fn with_paths(
        runner: Arc<dyn CommandRunner>,
        desktop_dirs: Vec<PathBuf>,
        local_bin: PathBuf,
    ) -> Self {
        Self {
            runner,
            desktop_dirs,
            local_bin,
        }
    }
}

impl Default for DistroboxProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// One row from `distrobox list --no-color`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistroboxContainer {
    pub id: String,
    pub name: String,
    pub status: String,
    pub image: String,
}

/// Classification of a `.desktop` entry that invokes Distrobox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DistroboxDesktop {
    /// Exported application running inside `container`.
    Exported { container: String },
    /// The container's own launcher entry (`distrobox enter <box>`).
    Launcher { container: Option<String> },
}

impl AppSource for DistroboxProvider {
    fn name(&self) -> &'static str {
        "Distrobox"
    }

    fn is_available(&self) -> bool {
        crate::exec::command_exists("distrobox")
            || crate::exec::command_exists("distrobox-enter")
            || crate::exec::command_exists("distrobox-list")
    }

    fn scan(&self) -> Result<Vec<InstalledApp>, ProviderError> {
        let containers = self.scan_containers();
        let entries = desktop::scan_desktop_entries_in(&self.desktop_dirs);
        let mut apps = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // Classify desktop entries first so launcher metadata can be merged
        // into the container records.
        let mut launchers: HashMap<String, DesktopEntry> = HashMap::new();
        let mut exported_desktops: Vec<(String, DesktopEntry)> = Vec::new();
        for entry in entries {
            match classify_desktop_entry(&entry) {
                Some(DistroboxDesktop::Exported { container }) => {
                    exported_desktops.push((container, entry));
                }
                Some(DistroboxDesktop::Launcher { container }) => {
                    let Some(container) = container else { continue };
                    // Prefer the canonical `<container>.desktop` launcher when
                    // several entries point at the same container.
                    let replace = launchers
                        .get(&container)
                        .map(|existing| {
                            existing.id != container && entry.id == container
                        })
                        .unwrap_or(true);
                    if replace {
                        launchers.insert(container, entry);
                    }
                }
                None => {}
            }
        }

        for container in &containers {
            let launcher = launchers.get(&container.name);
            let origin = if container.image.is_empty() {
                "distrobox container".to_string()
            } else {
                format!("distrobox container · {}", container.image)
            };
            let description = if container.status.is_empty() {
                "Container environment".to_string()
            } else {
                format!("Container environment · {}", container.status)
            };
            let mut app = InstalledApp::new(SourceKind::Distrobox, &container.name, &container.name)
                .with_app_type(AppType::Container)
                .with_description(description)
                .with_origin(origin)
                .with_uninstall(vec![
                    "distrobox".to_string(),
                    "rm".to_string(),
                    "-f".to_string(),
                    container.name.clone(),
                ]);
            if let Some(entry) = launcher {
                let name = if entry.name.trim().is_empty() {
                    container.name.clone()
                } else {
                    entry.name.clone()
                };
                app.name = name;
                if let Some(desc) = entry
                    .comment
                    .clone()
                    .or_else(|| entry.generic_name.clone())
                    .filter(|d| !d.trim().is_empty())
                {
                    app.description = Some(desc);
                }
                app.icon_name = entry.icon.clone();
                app.desktop_file = Some(entry.path.clone());
            }
            if seen.insert(app.uid.clone()) {
                apps.push(app);
            }
        }

        for (container, entry) in exported_desktops {
            let id = format!("{container}:{}", entry.id);
            let description = entry
                .comment
                .clone()
                .or_else(|| entry.generic_name.clone())
                .unwrap_or_else(|| {
                    format!(
                        "Desktop launcher exported from Distrobox container {container}; removing it moves only this launcher to the trash, not the app inside the container"
                    )
                });
            let mut app = InstalledApp::new(SourceKind::Distrobox, id, entry.name.clone())
                .with_app_type(AppType::Gui)
                .with_optional_description(Some(description))
                .with_desktop_file(entry.path.clone())
                .with_optional_icon(entry.icon.clone())
                .with_origin(format!("distrobox: {container}"))
                .with_distrobox_container(container.clone())
                .with_uninstall(trash_argv(&[entry.path.to_string_lossy().into_owned()]));
            ensure_unique_uid(&mut app.uid, &mut seen);
            apps.push(app);
        }

        for mut wrapper in self.scan_exported_wrappers() {
            ensure_unique_uid(&mut wrapper.uid, &mut seen);
            apps.push(wrapper);
        }

        // Keep launchers for containers that were not reported by
        // `distrobox list` out of the list: without the container record they
        // are left to the XDG Desktop provider.
        apps.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.uid).cmp(&(b.name.to_lowercase(), &b.uid))
        });
        Ok(apps)
    }

    fn check_updates(&self) -> Result<HashMap<String, UpdateInfo>, ProviderError> {
        // Distrobox has no host-level update database: inspect each container
        // through `distrobox enter <box> -- <pkg-manager> <read-only check>`.
        let list_command = argv("distrobox", &["list", "--no-color"]);
        let output = match run_update_check(self.runner.as_ref(), "distrobox", &list_command) {
            Ok(output) => output,
            Err(err) if err.is_missing_program() => return Ok(HashMap::new()),
            Err(err) => return Err(err),
        };
        if output.stdout.trim().is_empty() {
            return Ok(HashMap::new());
        }
        let mut updates = HashMap::new();
        for container in parse_distrobox_list(&output.stdout) {
            let Some(manager) = container_package_manager(&container.image) else {
                continue;
            };
            let Some(package_updates) =
                check_container_updates(self.runner.as_ref(), &container.name, manager)
            else {
                continue;
            };
            if package_updates.is_empty() {
                continue;
            }
            let available = format!("{} package update(s)", package_updates.len());
            if let Some(info) =
                make_update_info(SourceKind::Distrobox, &container.name, "", available, &[])
            {
                // Keyed by container name; `apply_update_map` matches exported
                // desktop/wrapper records through `distrobox_container`.
                updates.insert(container.name.clone(), info);
            }
        }
        Ok(updates)
    }
}

/// Package manager detected inside a Distrobox container image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerPackageManager {
    Apt,
    Dnf,
    Pacman,
    Apk,
    Zypper,
}

/// Best-effort mapping from a container image reference to its package
/// manager.
pub fn container_package_manager(image: &str) -> Option<ContainerPackageManager> {
    let lower = image.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("ubuntu")
        || lower.contains("debian")
        || lower.contains("kali")
        || lower.contains("linuxmint")
        || lower.contains("mint")
        || lower.contains("pop!_os")
        || lower.contains("elementary")
    {
        Some(ContainerPackageManager::Apt)
    } else if lower.contains("fedora")
        || lower.contains("rhel")
        || lower.contains("centos")
        || lower.contains("rocky")
        || lower.contains("alma")
        || lower.contains("oraclelinux")
    {
        Some(ContainerPackageManager::Dnf)
    } else if lower.contains("archlinux")
        || lower.contains("manjaro")
        || lower.contains("endeavouros")
        || lower.contains("cachyos")
        || lower.contains("garuda")
        || lower.contains("/arch:")
        || lower.ends_with("/arch")
    {
        Some(ContainerPackageManager::Pacman)
    } else if lower.contains("alpine") {
        Some(ContainerPackageManager::Apk)
    } else if lower.contains("opensuse")
        || lower.contains("suse")
        || lower.contains("sles")
        || lower.contains("tumbleweed")
    {
        Some(ContainerPackageManager::Zypper)
    } else {
        None
    }
}

fn check_container_updates(
    runner: &dyn CommandRunner,
    container: &str,
    manager: ContainerPackageManager,
) -> Option<HashMap<String, UpdateInfo>> {
    let inner: Vec<String> = match manager {
        ContainerPackageManager::Apt => {
            vec!["apt".into(), "list".into(), "--upgradable".into()]
        }
        ContainerPackageManager::Dnf => {
            vec!["dnf".into(), "check-update".into(), "--quiet".into()]
        }
        ContainerPackageManager::Pacman => vec!["pacman".into(), "-Qu".into()],
        ContainerPackageManager::Apk => {
            vec!["apk".into(), "version".into(), "-l".into(), "<".into()]
        }
        ContainerPackageManager::Zypper => {
            vec!["zypper".into(), "--non-interactive".into(), "list-updates".into()]
        }
    };
    let command = distrobox_enter_argv(container, &inner);
    let output = run_update_check(runner, "distrobox", &command).ok()?;
    if !output.success && output.stdout.trim().is_empty() {
        return Some(HashMap::new());
    }
    Some(match manager {
        ContainerPackageManager::Apt => super::apt::parse_apt_upgradable(&output.stdout),
        ContainerPackageManager::Dnf => super::dnf::parse_dnf_check_update(&output.stdout),
        ContainerPackageManager::Pacman => super::pacman::parse_pacman_updates(&output.stdout),
        ContainerPackageManager::Apk => super::apk::parse_apk_updates(&output.stdout),
        ContainerPackageManager::Zypper => {
            super::zypper::parse_zypper_list_updates(&output.stdout)
        }
    })
}

impl DistroboxProvider {
    fn scan_containers(&self) -> Vec<DistroboxContainer> {
        let command = argv("distrobox", &["list", "--no-color"]);
        match self.runner.run(&command, DEFAULT_TIMEOUT) {
            Ok(output) if !output.stdout.trim().is_empty() => {
                parse_distrobox_list(&output.stdout)
            }
            _ => Vec::new(),
        }
    }

    fn scan_exported_wrappers(&self) -> Vec<InstalledApp> {
        scan_wrappers_in(&self.local_bin)
    }
}

/// Classify a desktop entry as a Distrobox launcher or exported app.
/// Returns `None` for entries that do not invoke Distrobox.
pub fn classify_desktop_entry(entry: &DesktopEntry) -> Option<DistroboxDesktop> {
    if !entry.is_distrobox_launcher() {
        return None;
    }
    let container = desktop::distrobox_container_from_argv(&entry.exec_argv);
    if desktop::distrobox_argv_has_command(&entry.exec_argv) {
        let container = container?;
        Some(DistroboxDesktop::Exported { container })
    } else {
        Some(DistroboxDesktop::Launcher { container })
    }
}

/// Parse `distrobox list --no-color`:
///
/// ```text
/// ID           | NAME        | STATUS                   | IMAGE
/// f06b88b6b615 | ubuntu-dev  | Exited (143) 2 hours ago | docker.io/library/ubuntu:24.04
/// ```
pub fn parse_distrobox_list(output: &str) -> Vec<DistroboxContainer> {
    let cleaned = strip_ansi(output);
    let mut containers = Vec::new();
    let mut seen = HashSet::new();
    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() || !line.contains('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() < 2 {
            continue;
        }
        let id = cells[0];
        let name = cells[1];
        if id.eq_ignore_ascii_case("ID") || name.eq_ignore_ascii_case("NAME") {
            continue;
        }
        if name.is_empty() || name.eq_ignore_ascii_case("null") {
            continue;
        }
        if !seen.insert(name.to_string()) {
            continue;
        }
        containers.push(DistroboxContainer {
            id: id.to_string(),
            name: name.to_string(),
            status: cells.get(2).map(|s| s.to_string()).unwrap_or_default(),
            image: cells.get(3).map(|s| s.to_string()).unwrap_or_default(),
        });
    }
    containers
}

/// Extract the container name from the body of an exported CLI wrapper.
/// Recognizes `distrobox-enter -n <box> ...` and `distrobox-enter --name <box>`
/// (with optional `exec` prefix and trailing arguments).
pub fn container_from_wrapper_text(text: &str) -> Option<String> {
    let start = text.find("distrobox-enter")?;
    let tail = &text[start..];
    let line = tail.lines().next().unwrap_or(tail).trim();
    let tokens: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    desktop::distrobox_container_from_argv(&tokens)
}

/// True when `bytes` (the first few hundred bytes of a file) identify a
/// Distrobox-exported CLI wrapper: a `#!/bin/sh` shebang and a call to
/// `distrobox-enter` in the script body.
pub fn is_distrobox_wrapper(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let Some(shebang) = lines.next() else {
        return false;
    };
    let shebang = shebang.trim_end_matches('\r').trim_end();
    let shebang_ok = shebang == "#!/bin/sh"
        || shebang.starts_with("#!/bin/sh ")
        || shebang.starts_with("#!/bin/sh\t")
        || shebang.starts_with("#!/bin/sh -");
    if !shebang_ok {
        return false;
    }
    text.contains("distrobox-enter")
}

/// Parse the container name from a wrapper file's leading bytes, if the bytes
/// are a valid wrapper.
pub fn wrapper_container(bytes: &[u8]) -> Option<String> {
    if !is_distrobox_wrapper(bytes) {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    container_from_wrapper_text(&text)
}

fn read_probe(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; WRAPPER_PROBE_BYTES];
    let read = file.read(&mut buf).ok()?;
    buf.truncate(read);
    Some(buf)
}

/// Scan `dir` for exported Distrobox CLI wrappers (shared with the LocalBin
/// provider so wrappers are never listed twice).
pub fn scan_wrappers_in(dir: &Path) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return apps;
    };
    let mut paths: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if file_name.starts_with('.') || !is_executable_file(&path) {
            continue;
        }
        let Some(bytes) = read_probe(&path) else {
            continue;
        };
        let Some(container) = wrapper_container(&bytes) else {
            continue;
        };
        let exec_path = path
            .canonicalize()
            .unwrap_or_else(|_| path.clone())
            .to_string_lossy()
            .into_owned();
        let mut app = InstalledApp::new(SourceKind::Distrobox, &file_name, &file_name)
            .with_app_type(AppType::Cli)
            .with_description(format!(
                "CLI command exported from Distrobox container {container}; removing it moves only this wrapper to the trash, not the app inside the container"
            ))
            .with_exec_path(exec_path)
            .with_origin(format!("distrobox: {container}"))
            .with_distrobox_container(container.clone())
            .with_uninstall(trash_argv(&[path.to_string_lossy().into_owned()]));
        // Wrapper UIDs live in their own `cli:` namespace so an exported
        // command whose filename equals a container name (for example a
        // wrapper named `ubuntu-dev` alongside container `ubuntu-dev`) never
        // collides with the container record.
        app.uid = format!("{}:cli:{file_name}", SourceKind::Distrobox.as_str());
        apps.push(app);
    }
    apps
}

/// Insert `uid` into `seen`, appending `#N` suffixes if it is already taken so
/// two distinct records are never silently collapsed into one.
fn ensure_unique_uid(uid: &mut String, seen: &mut HashSet<String>) {
    if seen.insert(uid.clone()) {
        return;
    }
    let base = uid.clone();
    let mut suffix = 2;
    loop {
        let candidate = format!("{base}#{suffix}");
        if seen.insert(candidate.clone()) {
            *uid = candidate;
            return;
        }
        suffix += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-distrobox-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_exec(path: &Path, content: &[u8]) {
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn parses_container_table_skipping_header() {
        let output = include_str!("../../tests/fixtures/distrobox_list.txt");
        let rows = parse_distrobox_list(output);
        assert_eq!(rows.len(), 2);
        let first = &rows[0];
        assert_eq!(first.name, "ubuntu-dev");
        assert_eq!(first.status, "Exited (143) 2 hours ago");
        assert_eq!(first.image, "docker.io/library/ubuntu:24.04");
        assert_eq!(rows[1].name, "dev-arch");
        assert_eq!(rows[1].status, "Up 3 hours");
    }

    #[test]
    fn classifies_exported_desktop_and_container_launcher() {
        let export = include_str!("../../tests/fixtures/distrobox_export.desktop");
        let entry = desktop::parse_desktop_file(Path::new("/tmp/demo-viewer.desktop"), export)
            .expect("visible desktop entry");
        assert_eq!(
            classify_desktop_entry(&entry),
            Some(DistroboxDesktop::Exported {
                container: "ubuntu-dev".to_string()
            })
        );

        let launcher = include_str!("../../tests/fixtures/distrobox_launcher.desktop");
        let entry = desktop::parse_desktop_file(Path::new("/tmp/ubuntu-dev.desktop"), launcher)
            .expect("launcher entry");
        assert_eq!(
            classify_desktop_entry(&entry),
            Some(DistroboxDesktop::Launcher {
                container: Some("ubuntu-dev".to_string())
            })
        );

        let ordinary = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox %u\n";
        let entry = desktop::parse_desktop_file(Path::new("/tmp/firefox.desktop"), ordinary).unwrap();
        assert_eq!(classify_desktop_entry(&entry), None);
    }

    #[test]
    fn recognizes_exported_wrapper_script() {
        let script = include_str!("../../tests/fixtures/distrobox_wrapper.sh");
        assert!(is_distrobox_wrapper(script.as_bytes()));
        assert_eq!(
            wrapper_container(script.as_bytes()).as_deref(),
            Some("ubuntu-dev")
        );
        // Shebang must be /bin/sh, and the body must call distrobox-enter.
        assert!(!is_distrobox_wrapper(b"#!/bin/bash\ndistrobox-enter -n box -- x\n"));
        assert!(!is_distrobox_wrapper(b"#!/bin/sh\necho hello\n"));
        assert_eq!(
            wrapper_container(b"#!/bin/sh\nexec distrobox-enter --name mybox -- /usr/bin/tool \"$@\"\n")
                .as_deref(),
            Some("mybox")
        );
    }

    #[test]
    fn provider_scan_with_mock_runner_reads_exports_from_temp_dirs() {
        let root = unique_temp_dir("provider");
        let desktop_dir = root.join("applications");
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&desktop_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(
            desktop_dir.join("demo-viewer.desktop"),
            include_str!("../../tests/fixtures/distrobox_export.desktop"),
        )
        .unwrap();
        std::fs::write(
            desktop_dir.join("ubuntu-dev.desktop"),
            include_str!("../../tests/fixtures/distrobox_launcher.desktop"),
        )
        .unwrap();
        write_exec(
            &bin_dir.join("demo-cli"),
            include_str!("../../tests/fixtures/distrobox_wrapper.sh").as_bytes(),
        );

        let runner = Arc::new(FixtureRunner {
            stdout: include_str!("../../tests/fixtures/distrobox_list.txt").to_string(),
        });
        let provider = DistroboxProvider::with_paths(runner, vec![desktop_dir], bin_dir);
        let apps = provider.scan().unwrap();

        let container = apps
            .iter()
            .find(|a| a.id == "ubuntu-dev" && a.app_type == AppType::Container)
            .expect("container record");
        assert_eq!(container.name, "Ubuntu Dev");
        assert!(container
            .desktop_file
            .as_ref()
            .unwrap()
            .ends_with("ubuntu-dev.desktop"));
        assert_eq!(container.uninstall_cmd, vec!["distrobox", "rm", "-f", "ubuntu-dev"]);

        let exported = apps
            .iter()
            .find(|a| a.id == "ubuntu-dev:demo-viewer")
            .expect("exported desktop app");
        assert_eq!(exported.name, "Demo Viewer");
        assert_eq!(exported.app_type, AppType::Gui);
        assert_eq!(exported.origin_detail.as_deref(), Some("distrobox: ubuntu-dev"));
        assert_eq!(exported.distrobox_container.as_deref(), Some("ubuntu-dev"));
        assert_eq!(exported.uninstall_cmd[0], "gio");
        assert_eq!(exported.uninstall_cmd[1], "trash");

        let wrapper = apps
            .iter()
            .find(|a| a.id == "demo-cli")
            .expect("exported CLI wrapper");
        assert_eq!(wrapper.app_type, AppType::Cli);
        assert!(wrapper.origin_detail.as_deref().unwrap().contains("ubuntu-dev"));
        assert_eq!(wrapper.distrobox_container.as_deref(), Some("ubuntu-dev"));

        // The second container from the fixture is present too.
        assert!(apps.iter().any(|a| a.id == "dev-arch" && a.app_type == AppType::Container));
        assert_eq!(wrapper.uid, "distrobox:cli:demo-cli");
        assert!(wrapper.description.as_deref().unwrap().contains("only this wrapper"));
        // The fixture export carries its own Comment, which is preserved.
        assert_eq!(
            exported.description.as_deref(),
            Some("Example exported GUI application")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exported_wrapper_named_like_its_container_does_not_collide() {
        let root = unique_temp_dir("collision");
        let desktop_dir = root.join("applications");
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&desktop_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        // Wrapper file name equals the container name `ubuntu-dev`.
        write_exec(
            &bin_dir.join("ubuntu-dev"),
            include_str!("../../tests/fixtures/distrobox_wrapper.sh").as_bytes(),
        );
        let runner = Arc::new(FixtureRunner {
            stdout: include_str!("../../tests/fixtures/distrobox_list.txt").to_string(),
        });
        let provider = DistroboxProvider::with_paths(runner, vec![desktop_dir], bin_dir);
        let apps = provider.scan().unwrap();

        let container = apps
            .iter()
            .find(|a| a.uid == "distrobox:ubuntu-dev")
            .expect("container record survives");
        assert_eq!(container.app_type, AppType::Container);
        assert_eq!(container.id, "ubuntu-dev");

        let wrapper = apps
            .iter()
            .find(|a| a.uid == "distrobox:cli:ubuntu-dev")
            .expect("wrapper record is not dropped");
        assert_eq!(wrapper.id, "ubuntu-dev");
        assert_eq!(wrapper.app_type, AppType::Cli);
        assert_eq!(wrapper.origin_detail.as_deref(), Some("distrobox: ubuntu-dev"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unique_uid_helper_suffixes_collisions() {
        let mut seen = HashSet::new();
        let mut a = "distrobox:x".to_string();
        ensure_unique_uid(&mut a, &mut seen);
        assert_eq!(a, "distrobox:x");
        let mut b = "distrobox:x".to_string();
        ensure_unique_uid(&mut b, &mut seen);
        assert_eq!(b, "distrobox:x#2");
        let mut c = "distrobox:x".to_string();
        ensure_unique_uid(&mut c, &mut seen);
        assert_eq!(c, "distrobox:x#3");
    }

    struct FixtureRunner {
        stdout: String,
    }

    impl CommandRunner for FixtureRunner {
        fn run(
            &self,
            argv: &[String],
            _timeout: std::time::Duration,
        ) -> Result<crate::exec::CommandOutput, crate::exec::ExecError> {
            if argv.first().map(String::as_str) == Some("distrobox")
                && argv.get(1).map(String::as_str) == Some("list")
            {
                Ok(crate::exec::CommandOutput {
                    program: "distrobox".to_string(),
                    args: argv[1..].to_vec(),
                    exit_code: Some(0),
                    success: true,
                    stdout: self.stdout.clone(),
                    stderr: String::new(),
                })
            } else {
                Err(crate::exec::ExecError::NotFound {
                    program: argv.first().cloned().unwrap_or_default(),
                })
            }
        }
    }
    #[test]
    fn maps_images_to_package_managers() {
        assert_eq!(
            container_package_manager("docker.io/library/ubuntu:24.04"),
            Some(ContainerPackageManager::Apt)
        );
        assert_eq!(
            container_package_manager("registry.fedoraproject.org/fedora-toolbox:40"),
            Some(ContainerPackageManager::Dnf)
        );
        assert_eq!(
            container_package_manager("docker.io/library/archlinux:latest"),
            Some(ContainerPackageManager::Pacman)
        );
        assert_eq!(
            container_package_manager("docker.io/library/alpine:3.20"),
            Some(ContainerPackageManager::Apk)
        );
        assert_eq!(
            container_package_manager("registry.opensuse.org/opensuse/tumbleweed"),
            Some(ContainerPackageManager::Zypper)
        );
        assert_eq!(container_package_manager("localhost/custom-image"), None);
    }

    #[test]
    fn check_updates_runs_read_only_queries_inside_containers() {
        use crate::exec::{CommandOutput, ExecError};
        use std::sync::Mutex;
        use std::time::Duration;

        struct Mock {
            calls: Arc<Mutex<Vec<Vec<String>>>>,
        }
        impl CommandRunner for Mock {
            fn run(&self, argv: &[String], _timeout: Duration) -> Result<CommandOutput, ExecError> {
                self.calls.lock().unwrap().push(argv.to_vec());
                let stdout = if argv.get(1).map(String::as_str) == Some("list") {
                    include_str!("../../tests/fixtures/distrobox_list.txt").to_string()
                } else if argv.get(2).map(String::as_str) == Some("ubuntu-dev") {
                    include_str!("../../tests/fixtures/apt_upgradable.txt").to_string()
                } else if argv.get(2).map(String::as_str) == Some("dev-arch") {
                    include_str!("../../tests/fixtures/pacman_updates.txt").to_string()
                } else {
                    String::new()
                };
                Ok(CommandOutput {
                    program: argv.first().cloned().unwrap_or_default(),
                    args: argv.iter().skip(1).cloned().collect(),
                    exit_code: Some(0),
                    success: true,
                    stdout,
                    stderr: String::new(),
                })
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let provider = DistroboxProvider::with_runner(Arc::new(Mock { calls: calls.clone() }));
        let updates = provider.check_updates().unwrap();
        let ubuntu = updates.get("ubuntu-dev").expect("ubuntu container update");
        assert_eq!(ubuntu.available_version, "2 package update(s)");
        assert_eq!(ubuntu.update_cmd, vec!["distrobox", "upgrade", "ubuntu-dev"]);
        let arch = updates.get("dev-arch").expect("arch container update");
        assert_eq!(arch.update_cmd, vec!["distrobox", "upgrade", "dev-arch"]);
        let recorded = calls.lock().unwrap().clone();
        assert!(recorded
            .iter()
            .any(|argv| argv == &vec!["distrobox", "enter", "ubuntu-dev", "--", "apt", "list", "--upgradable"]));
        assert!(recorded
            .iter()
            .any(|argv| argv == &vec!["distrobox", "enter", "dev-arch", "--", "pacman", "-Qu"]));
    }

}
