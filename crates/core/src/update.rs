//! Update planning, grouped "Update All" and safe execution.
//!
//! Update checks are read-only and use short strict timeouts. Every command is
//! stored as an argv vector and executed directly (never through a shell).
//! System package updates go through `pkexec` individually; user-space
//! ecosystems run unprivileged. Pinned UIDs are skipped by Update All, and
//! Arch Linux always prefers a full `pacman -Syu` for batch updates.

use crate::config::AlmariConfig;
use crate::exec::{CommandOutput, CommandRunner, ExecError, UNINSTALL_TIMEOUT};
use crate::model::{shell_join, InstalledApp, SourceKind, UpdateInfo};
use crate::providers::{self, ProviderError};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Strict timeout for read-only update checks.
pub const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Exact argv and flags for one update operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSpec {
    pub argv: Vec<String>,
    pub dry_run_argv: Option<Vec<String>>,
    pub requires_elevation: bool,
    pub is_userspace: bool,
}

/// Build the single-application update command for `source` and `id`.
/// `scope_args` carries Flatpak installation flags and is ignored elsewhere.
pub fn update_spec_for(source: SourceKind, id: &str, scope_args: &[String]) -> Option<UpdateSpec> {
    let id = id.to_string();
    let pkexec = |program: &str, args: &[&str]| -> Vec<String> {
        let mut argv = vec!["pkexec".to_string(), program.to_string()];
        argv.extend(args.iter().map(|s| s.to_string()));
        argv.push(id.clone());
        argv
    };
    let bare = |program: &str, args: &[&str]| -> Vec<String> {
        let mut argv = vec![program.to_string()];
        argv.extend(args.iter().map(|s| s.to_string()));
        if !args.last().map(|s| s.starts_with("--installation=")).unwrap_or(false) {
            // Caller appends scope args explicitly for Flatpak.
        }
        argv.push(id.clone());
        argv
    };
    match source {
        SourceKind::Dnf => Some(UpdateSpec {
            argv: pkexec("dnf", &["upgrade", "-y"]),
            dry_run_argv: Some(bare("dnf", &["upgrade", "--assumeno"])),
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Apt => Some(UpdateSpec {
            argv: pkexec("apt-get", &["install", "--only-upgrade", "-y"]),
            dry_run_argv: Some(bare(
                "apt-get",
                &["install", "--only-upgrade", "-s"],
            )),
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Pacman => Some(UpdateSpec {
            argv: pkexec("pacman", &["-S", "--needed", "--noconfirm"]),
            dry_run_argv: Some(bare(
                "pacman",
                &["-S", "--needed", "--print", "--print-format", "%n"],
            )),
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Zypper => Some(UpdateSpec {
            argv: pkexec("zypper", &["--non-interactive", "update"]),
            dry_run_argv: Some(bare(
                "zypper",
                &["--non-interactive", "update", "--dry-run"],
            )),
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Apk => Some(UpdateSpec {
            argv: pkexec("apk", &["upgrade"]),
            dry_run_argv: Some(bare("apk", &["upgrade", "--simulate"])),
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Flatpak => {
            let scope: Vec<String> = if scope_args.is_empty() {
                vec!["--system".to_string()]
            } else {
                scope_args.to_vec()
            };
            let is_userspace = scope.iter().any(|arg| arg == "--user");
            let mut argv = vec![
                "flatpak".to_string(),
                "update".to_string(),
                "-y".to_string(),
            ];
            argv.extend(scope.iter().cloned());
            argv.push(id);
            Some(UpdateSpec {
                argv,
                dry_run_argv: None,
                requires_elevation: false,
                is_userspace,
            })
        }
        SourceKind::Snap => Some(UpdateSpec {
            argv: pkexec("snap", &["refresh"]),
            dry_run_argv: None,
            requires_elevation: true,
            is_userspace: false,
        }),
        SourceKind::Homebrew => Some(UpdateSpec {
            argv: bare("brew", &["upgrade"]),
            dry_run_argv: None,
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Cargo => Some(UpdateSpec {
            argv: bare("cargo", &["install"]),
            dry_run_argv: None,
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Pipx => Some(UpdateSpec {
            argv: bare("pipx", &["upgrade"]),
            dry_run_argv: None,
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Npm => Some(UpdateSpec {
            argv: bare("npm", &["update", "-g"]),
            dry_run_argv: None,
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Mise => Some(UpdateSpec {
            argv: bare("mise", &["upgrade"]),
            dry_run_argv: Some(bare("mise", &["upgrade", "--dry-run"])),
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Distrobox => Some(UpdateSpec {
            argv: distrobox_update_argv(&id),
            dry_run_argv: None,
            requires_elevation: false,
            is_userspace: true,
        }),
        SourceKind::Nix
        | SourceKind::AppImage
        | SourceKind::LocalBin
        | SourceKind::DesktopOnly => None,
    }
}

/// Update command for a Distrobox container (`distrobox upgrade <container>`).
pub fn distrobox_update_argv(container: &str) -> Vec<String> {
    vec![
        "distrobox".to_string(),
        "upgrade".to_string(),
        container.to_string(),
    ]
}

/// Command to run an arbitrary command inside a Distrobox container (display
/// and quick-action helper; the argv is never shell-interpolated).
pub fn distrobox_enter_argv(container: &str, command: &[String]) -> Vec<String> {
    let mut argv = vec![
        "distrobox".to_string(),
        "enter".to_string(),
        container.to_string(),
        "--".to_string(),
    ];
    argv.extend(command.iter().cloned());
    argv
}

/// Build an [`UpdateInfo`] from the central update command table.
pub fn make_update_info(
    source: SourceKind,
    id: &str,
    current_version: impl Into<String>,
    available_version: impl Into<String>,
    scope_args: &[String],
) -> Option<UpdateInfo> {
    let spec = update_spec_for(source, id, scope_args)?;
    Some(UpdateInfo {
        current_version: current_version.into(),
        available_version: available_version.into(),
        update_cmd: spec.argv,
        dry_run_cmd: spec.dry_run_argv,
        requires_elevation: spec.requires_elevation,
        is_userspace: spec.is_userspace,
    })
}

/// Result of a full application update check.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCheckReport {
    pub providers_checked: usize,
    pub updates_found: usize,
    pub errors: Vec<String>,
    pub duration_ms: u64,
}

/// Match an app against an update map: try canonical UID first, then the raw
/// provider ID. This lets simple providers key by package name while scoped
/// providers (Flatpak) key by full UID.
pub fn lookup_update<'a>(
    map: &'a HashMap<String, UpdateInfo>,
    app: &InstalledApp,
) -> Option<&'a UpdateInfo> {
    map.get(&app.uid).or_else(|| map.get(&app.id))
}

/// Attach update information for one provider to matching apps. Returns how
/// many apps received an update.
pub fn apply_update_map(
    apps: &mut [InstalledApp],
    source: SourceKind,
    map: &HashMap<String, UpdateInfo>,
) -> usize {
    let mut count = 0;
    for app in apps.iter_mut() {
        if app.primary_source() != source {
            continue;
        }
        let found = lookup_update(map, app).or_else(|| {
            if source == SourceKind::Distrobox {
                let container = app.distrobox_container.as_deref()?;
                map.get(container)
                    .or_else(|| map.get(&format!("distrobox:{container}")))
            } else {
                None
            }
        });
        if let Some(found) = found {
            let mut info = found.clone();
            if info.current_version.trim().is_empty() {
                info.current_version = app.version.clone().unwrap_or_default();
            }
            if info.update_cmd.is_empty() {
                let effective_id = if source == SourceKind::Distrobox {
                    app.distrobox_container.as_deref().unwrap_or(&app.id)
                } else {
                    &app.id
                };
                if let Some(spec) =
                    update_spec_for(source, effective_id, &app.flatpak_scope_args())
                {
                    info.update_cmd = spec.argv;
                    if info.dry_run_cmd.is_none() {
                        info.dry_run_cmd = spec.dry_run_argv;
                    }
                }
            }
            if !info.update_cmd.is_empty() {
                app.update_info = Some(info);
                count += 1;
            }
        }
    }
    count
}

/// Check every available provider for updates and attach [`UpdateInfo`] to the
/// matching applications. Existing `update_info` values are replaced.
pub fn check_all_updates(
    apps: &mut [InstalledApp],
    runner: Arc<dyn CommandRunner>,
) -> UpdateCheckReport {
    let started = Instant::now();
    for app in apps.iter_mut() {
        app.update_info = None;
    }

    let entries: Vec<_> = providers::all_providers_with_runner(runner.clone())
        .into_iter()
        .filter(|entry| entry.provider.is_available())
        .collect();

    let results: Vec<(SourceKind, String, Result<HashMap<String, UpdateInfo>, ProviderError>)> =
        entries
            .into_par_iter()
            .map(|entry| {
                let source = entry.source;
                let name = entry.provider.name().to_string();
                (source, name, entry.provider.check_updates())
            })
            .collect();

    let mut report = UpdateCheckReport {
        providers_checked: 0,
        ..UpdateCheckReport::default()
    };
    let maps: Vec<(SourceKind, HashMap<String, UpdateInfo>)> = results
        .into_iter()
        .filter_map(|(source, _name, result)| match result {
            Ok(map) => {
                report.providers_checked += 1;
                Some((source, map))
            }
            Err(err) => {
                // Missing optional tooling is expected and not an error.
                if !err.is_missing_program() {
                    report.errors.push(err.to_string());
                }
                None
            }
        })
        .collect();

    for (source, map) in &maps {
        report.updates_found += apply_update_map(apps, *source, map);
    }
    report.duration_ms = started.elapsed().as_millis() as u64;
    report
}

/// Structured plan for updating one application.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub uid: String,
    pub name: String,
    pub id: String,
    pub source: SourceKind,
    pub argv: Vec<String>,
    pub dry_run_argv: Option<Vec<String>>,
    pub requires_elevation: bool,
    pub is_userspace: bool,
    pub pinned: bool,
    pub current_version: Option<String>,
    pub available_version: Option<String>,
    pub warnings: Vec<String>,
    pub can_update: bool,
    pub blocked_reason: Option<String>,
}

impl UpdatePlan {
    pub fn shell_command(&self) -> String {
        shell_join(&self.argv)
    }

    pub fn dry_run_shell_command(&self) -> Option<String> {
        self.dry_run_argv.as_ref().map(|argv| shell_join(argv))
    }
}

/// Build the update plan for a single application. Pinned apps may still be
/// updated explicitly (with a warning); Update All skips them.
pub fn build_update_plan(app: &InstalledApp, config: &AlmariConfig) -> UpdatePlan {
    let source = app.primary_source();
    let pinned = config.is_pinned(&app.uid);
    let mut warnings: Vec<String> = Vec::new();
    if pinned {
        warnings.push(format!(
            "`{}` is pinned; Update All will skip it, but this explicit single update will proceed.",
            app.uid
        ));
    }

    let (argv, dry_run_argv, requires_elevation, is_userspace, current_version, available_version) =
        if let Some(info) = &app.update_info {
            if !info.update_cmd.is_empty() {
                (
                    info.update_cmd.clone(),
                    info.dry_run_cmd.clone(),
                    info.requires_elevation,
                    info.is_userspace,
                    if info.current_version.is_empty() {
                        app.version.clone()
                    } else {
                        Some(info.current_version.clone())
                    },
                    Some(info.available_version.clone()),
                )
            } else {
                (Vec::new(), None, false, false, app.version.clone(), None)
            }
        } else if let Some(spec) = update_spec_for(
            source,
            if source == SourceKind::Distrobox {
                app.distrobox_container.as_deref().unwrap_or(&app.id)
            } else {
                &app.id
            },
            &app.flatpak_scope_args(),
        ) {
            warnings.push(format!(
                "No update was detected for `{}`; this command still installs the latest available version.",
                app.name
            ));
            (
                spec.argv,
                spec.dry_run_argv,
                spec.requires_elevation,
                spec.is_userspace,
                app.version.clone(),
                None,
            )
        } else {
            (Vec::new(), None, false, false, app.version.clone(), None)
        };

    if source == SourceKind::Pacman {
        warnings.push(
            "Arch Linux does not support partial upgrades; updating a single package with `pacman -S` may leave dependencies inconsistent. Prefer Update All (`pacman -Syu`)."
                .to_string(),
        );
    }
    if source == SourceKind::Distrobox && app.distrobox_container.is_some() {
        warnings.push(format!(
            "Updating inside Distrobox container `{}` updates the container's packages as a whole.",
            app.distrobox_container.as_deref().unwrap_or(&app.id)
        ));
    }

    let can_update = !argv.is_empty();
    let blocked_reason = if can_update {
        None
    } else {
        Some(format!(
            "Almari has no update command for {} ({}).",
            app.name,
            source.label()
        ))
    };

    UpdatePlan {
        uid: app.uid.clone(),
        name: app.name.clone(),
        id: app.id.clone(),
        source,
        argv,
        dry_run_argv,
        requires_elevation,
        is_userspace,
        pinned,
        current_version,
        available_version,
        warnings,
        can_update,
        blocked_reason,
    }
}

/// One grouped command in an "Update All" plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGroup {
    pub source: SourceKind,
    pub container: Option<String>,
    pub app_uids: Vec<String>,
    pub app_names: Vec<String>,
    pub argv: Vec<String>,
    pub dry_run_argv: Option<Vec<String>>,
    pub requires_elevation: bool,
    pub is_userspace: bool,
    pub warnings: Vec<String>,
}

impl UpdateGroup {
    pub fn shell_command(&self) -> String {
        shell_join(&self.argv)
    }

    pub fn dry_run_shell_command(&self) -> Option<String> {
        self.dry_run_argv.as_ref().map(|argv| shell_join(argv))
    }
}

/// Grouped plan for updating every non-pinned app with an available update.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateAllPlan {
    pub groups: Vec<UpdateGroup>,
    pub skipped_pinned: Vec<String>,
    pub warnings: Vec<String>,
    pub update_count: usize,
}

fn pkexec_argv(program: &str, args: &[&str], ids: &[String]) -> Vec<String> {
    let mut argv = vec!["pkexec".to_string(), program.to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    argv.extend(ids.iter().cloned());
    argv
}

fn bare_argv(program: &str, args: &[&str], ids: &[String]) -> Vec<String> {
    let mut argv = vec![program.to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    argv.extend(ids.iter().cloned());
    argv
}

fn flatpak_scope_key(scope_args: &[String]) -> String {
    if scope_args.is_empty() {
        "--system".to_string()
    } else {
        scope_args.join(" ")
    }
}

/// Build the grouped Update All plan. Pinned apps are skipped in every
/// provider (via explicit ID lists, `--ignore` for Pacman, or skipped groups
/// for container-wide Distrobox updates).
pub fn build_update_all_plan(apps: &[InstalledApp], pinned_uids: &[String]) -> UpdateAllPlan {
    let is_pinned = |uid: &str| pinned_uids.iter().any(|pinned| pinned == uid);
    let mut plan = UpdateAllPlan::default();

    // Collect update candidates grouped by primary source.
    let mut candidates_by_source: HashMap<SourceKind, Vec<&InstalledApp>> = HashMap::new();
    for app in apps {
        if app.update_info.is_none() {
            continue;
        }
        if is_pinned(&app.uid) {
            plan.skipped_pinned.push(app.uid.clone());
            continue;
        }
        candidates_by_source
            .entry(app.primary_source())
            .or_default()
            .push(app);
    }

    // Pinned IDs per source (including pinned apps without a currently known
    // update) are needed for providers whose batch command updates everything.
    let pinned_for = |source: SourceKind| -> Vec<&InstalledApp> {
        apps.iter()
            .filter(|app| app.primary_source() == source && is_pinned(&app.uid))
            .collect()
    };

    let mut source_order = SourceKind::ALL.to_vec();
    source_order.sort();
    for source in source_order {
        let Some(candidates) = candidates_by_source.get(&source) else {
            continue;
        };
        let ids: Vec<String> = candidates.iter().map(|app| app.id.clone()).collect();
        let uids: Vec<String> = candidates.iter().map(|app| app.uid.clone()).collect();
        let names: Vec<String> = candidates.iter().map(|app| app.name.clone()).collect();
        let pinned_apps = pinned_for(source);
        let has_pinned = !pinned_apps.is_empty();
        let pinned_ids: Vec<String> = pinned_apps.iter().map(|app| app.id.clone()).collect();

        match source {
            SourceKind::Dnf => {
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv: pkexec_argv("dnf", &["upgrade", "-y"], &ids),
                    dry_run_argv: Some(bare_argv("dnf", &["upgrade", "--assumeno"], &ids)),
                    requires_elevation: true,
                    is_userspace: false,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Apt => {
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv: pkexec_argv("apt-get", &["install", "--only-upgrade", "-y"], &ids),
                    dry_run_argv: Some(bare_argv(
                        "apt-get",
                        &["install", "--only-upgrade", "-s"],
                        &ids,
                    )),
                    requires_elevation: true,
                    is_userspace: false,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Pacman => {
                // Critical Arch safety rule: never do partial upgrades; use
                // the full system upgrade and exclude pinned packages with
                // pacman's `--ignore` option.
                let mut argv = vec![
                    "pkexec".to_string(),
                    "pacman".to_string(),
                    "-Syu".to_string(),
                    "--noconfirm".to_string(),
                ];
                let mut warnings = vec![
                    "Arch Linux does not support partial upgrades: Update All runs a full system upgrade with `pacman -Syu`."
                        .to_string(),
                ];
                if !pinned_ids.is_empty() {
                    argv.push("--ignore".to_string());
                    argv.push(pinned_ids.join(","));
                    warnings.push(format!(
                        "Pinned packages are excluded from the upgrade via `--ignore {}`.",
                        pinned_ids.join(",")
                    ));
                }
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: Some(vec![
                        "pacman".to_string(),
                        "-Syu".to_string(),
                        "--print".to_string(),
                        "--print-format".to_string(),
                        "%n".to_string(),
                    ]),
                    requires_elevation: true,
                    is_userspace: false,
                    warnings,
                });
            }
            SourceKind::Zypper => {
                let argv = if has_pinned {
                    pkexec_argv("zypper", &["--non-interactive", "update"], &ids)
                } else {
                    pkexec_argv("zypper", &["--non-interactive", "update"], &[])
                };
                let dry = if has_pinned {
                    bare_argv("zypper", &["--non-interactive", "update", "--dry-run"], &ids)
                } else {
                    bare_argv("zypper", &["--non-interactive", "update", "--dry-run"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: Some(dry),
                    requires_elevation: true,
                    is_userspace: false,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Apk => {
                let argv = if has_pinned {
                    pkexec_argv("apk", &["upgrade"], &ids)
                } else {
                    pkexec_argv("apk", &["upgrade"], &[])
                };
                let dry = if has_pinned {
                    bare_argv("apk", &["upgrade", "--simulate"], &ids)
                } else {
                    bare_argv("apk", &["upgrade", "--simulate"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: Some(dry),
                    requires_elevation: true,
                    is_userspace: false,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Flatpak => {
                // Pinned Flatpak apps must be excluded by explicit ID list per
                // installation scope when any Flatpak app is pinned.
                let pinned_keys: Vec<(String, String)> = pinned_apps
                    .iter()
                    .map(|app| {
                        (
                            app.id.clone(),
                            flatpak_scope_key(&app.flatpak_scope_args()),
                        )
                    })
                    .collect();
                let any_pin = !pinned_keys.is_empty();
                if !any_pin {
                    let all_user = candidates
                        .iter()
                        .all(|app| app.flatpak_scope_args().iter().any(|a| a == "--user"));
                    plan.groups.push(UpdateGroup {
                        source,
                        container: None,
                        app_uids: uids,
                        app_names: names,
                        argv: vec![
                            "flatpak".to_string(),
                            "update".to_string(),
                            "-y".to_string(),
                        ],
                        dry_run_argv: None,
                        requires_elevation: false,
                        is_userspace: all_user,
                        warnings: Vec::new(),
                    });
                } else {
                    let mut scopes: Vec<String> = Vec::new();
                    for app in candidates {
                        let key = flatpak_scope_key(&app.flatpak_scope_args());
                        if !scopes.contains(&key) {
                            scopes.push(key);
                        }
                    }
                    scopes.sort();
                    for scope in scopes {
                        let scoped: Vec<&InstalledApp> = candidates
                            .iter()
                            .copied()
                            .filter(|app| flatpak_scope_key(&app.flatpak_scope_args()) == scope)
                            .filter(|app| !pinned_keys.contains(&(app.id.clone(), scope.clone())))
                            .collect();
                        if scoped.is_empty() {
                            continue;
                        }
                        let scope_args: Vec<String> =
                            scope.split_whitespace().map(str::to_string).collect();
                        let mut argv = vec![
                            "flatpak".to_string(),
                            "update".to_string(),
                            "-y".to_string(),
                        ];
                        argv.extend(scope_args.iter().cloned());
                        let scoped_ids: Vec<String> =
                            scoped.iter().map(|app| app.id.clone()).collect();
                        argv.extend(scoped_ids);
                        let is_userspace = scope_args.iter().any(|a| a == "--user");
                        plan.groups.push(UpdateGroup {
                            source,
                            container: None,
                            app_uids: scoped.iter().map(|app| app.uid.clone()).collect(),
                            app_names: scoped.iter().map(|app| app.name.clone()).collect(),
                            argv,
                            dry_run_argv: None,
                            requires_elevation: false,
                            is_userspace,
                            warnings: Vec::new(),
                        });
                    }
                }
            }
            SourceKind::Snap => {
                let argv = if has_pinned {
                    pkexec_argv("snap", &["refresh"], &ids)
                } else {
                    pkexec_argv("snap", &["refresh"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: true,
                    is_userspace: false,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Homebrew => {
                let argv = if has_pinned {
                    bare_argv("brew", &["upgrade"], &ids)
                } else {
                    bare_argv("brew", &["upgrade"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: false,
                    is_userspace: true,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Cargo => {
                let argv = if has_pinned {
                    bare_argv("cargo", &["install-update"], &ids)
                } else {
                    bare_argv("cargo", &["install-update", "-a"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: false,
                    is_userspace: true,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Pipx => {
                let argv = if has_pinned {
                    bare_argv("pipx", &["upgrade"], &ids)
                } else {
                    bare_argv("pipx", &["upgrade-all"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: false,
                    is_userspace: true,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Npm => {
                let argv = if has_pinned {
                    bare_argv("npm", &["update", "-g"], &ids)
                } else {
                    bare_argv("npm", &["update", "-g"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: false,
                    is_userspace: true,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Mise => {
                let argv = if has_pinned {
                    bare_argv("mise", &["upgrade"], &ids)
                } else {
                    bare_argv("mise", &["upgrade"], &[])
                };
                plan.groups.push(UpdateGroup {
                    source,
                    container: None,
                    app_uids: uids,
                    app_names: names,
                    argv,
                    dry_run_argv: None,
                    requires_elevation: false,
                    is_userspace: true,
                    warnings: Vec::new(),
                });
            }
            SourceKind::Distrobox => {
                let mut containers: Vec<String> = Vec::new();
                for app in candidates {
                    let container = app
                        .distrobox_container
                        .clone()
                        .unwrap_or_else(|| app.id.clone());
                    if !containers.contains(&container) {
                        containers.push(container);
                    }
                }
                containers.sort();
                for container in containers {
                    let container_apps: Vec<&InstalledApp> = candidates
                        .iter()
                        .copied()
                        .filter(|app| {
                            app.distrobox_container.as_deref().unwrap_or(&app.id) == container
                        })
                        .collect();
                    // Container-wide upgrade cannot exclude individual
                    // packages, so skip containers that hold a pinned app.
                    let container_pinned: Vec<&InstalledApp> = pinned_apps
                        .iter()
                        .copied()
                        .filter(|app| {
                            app.distrobox_container.as_deref().unwrap_or(&app.id) == container
                        })
                        .collect();
                    if !container_pinned.is_empty() {
                        plan.warnings.push(format!(
                            "Skipping Distrobox container `{container}` because it contains pinned app(s): {}.",
                            container_pinned
                                .iter()
                                .map(|app| app.uid.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                        continue;
                    }
                    plan.groups.push(UpdateGroup {
                        source,
                        container: Some(container.clone()),
                        app_uids: container_apps.iter().map(|app| app.uid.clone()).collect(),
                        app_names: container_apps.iter().map(|app| app.name.clone()).collect(),
                        argv: distrobox_update_argv(&container),
                        dry_run_argv: None,
                        requires_elevation: false,
                        is_userspace: true,
                        warnings: Vec::new(),
                    });
                }
            }
            SourceKind::Nix
            | SourceKind::AppImage
            | SourceKind::LocalBin
            | SourceKind::DesktopOnly => {
                plan.warnings.push(format!(
                    "{} applications have no automatic update command.",
                    source.label()
                ));
            }
        }
    }
    plan.update_count = plan.groups.iter().map(|group| group.app_uids.len()).sum();
    plan
}

/// Restrict an Update All plan to the auto-update categories enabled in
/// `config` (user-space and/or system). Used by background auto-updates.
pub fn auto_update_plan(apps: &[InstalledApp], config: &AlmariConfig) -> UpdateAllPlan {
    let mut plan = build_update_all_plan(apps, &config.pinned_uids);
    plan.groups.retain(|group| {
        (group.is_userspace && config.auto_update_userspace)
            || (!group.is_userspace && config.auto_update_system)
    });
    plan.update_count = plan.groups.iter().map(|group| group.app_uids.len()).sum();
    plan
}

/// Outcome of executing one update command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateResult {
    pub uid: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub cancelled: bool,
    pub note: Option<String>,
}

impl UpdateResult {
    pub fn summary(&self) -> String {
        if self.cancelled {
            return "Update cancelled".to_string();
        }
        if self.success {
            "Update command finished".to_string()
        } else {
            match self.exit_code {
                Some(code) => format!("Update command failed (exit {code})"),
                None => "Update command failed".to_string(),
            }
        }
    }
}

/// Outcome of executing one grouped Update All command.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGroupResult {
    pub source: SourceKind,
    pub container: Option<String>,
    pub app_uids: Vec<String>,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub cancelled: bool,
    pub note: Option<String>,
}

impl UpdateGroupResult {
    pub fn summary(&self) -> String {
        if self.cancelled {
            return "Update cancelled".to_string();
        }
        if self.success {
            format!(
                "Update command finished for {} app(s)",
                self.app_uids.len()
            )
        } else {
            match self.exit_code {
                Some(code) => format!("Update command failed (exit {code})"),
                None => "Update command failed".to_string(),
            }
        }
    }
}

fn looks_cancelled(exit_code: Option<i32>, stderr: &str) -> bool {
    if matches!(exit_code, Some(126) | Some(127)) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("request dismissed")
        || lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("dismissed")
        || lower.contains("not authorized")
        || lower.contains("not authorised")
}

fn run_update_argv(
    argv: &[String],
    runner: &dyn CommandRunner,
) -> Result<CommandOutput, ExecError> {
    runner.run(argv, UNINSTALL_TIMEOUT)
}

/// Execute a single-app update plan.
pub fn execute_update(plan: &UpdatePlan, runner: Arc<dyn CommandRunner>) -> UpdateResult {
    let mut result = UpdateResult {
        uid: plan.uid.clone(),
        success: false,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        cancelled: false,
        note: None,
    };
    if !plan.can_update || plan.argv.is_empty() {
        result.cancelled = true;
        result.stderr = plan
            .blocked_reason
            .clone()
            .unwrap_or_else(|| "Almari has no update command for this application".to_string());
        result.note = Some("blocked; nothing was executed".to_string());
        return result;
    }
    match run_update_argv(&plan.argv, runner.as_ref()) {
        Ok(output) => {
            let summary = output.error_summary();
            result.exit_code = output.exit_code;
            result.stdout = output.stdout;
            result.stderr = output.stderr;
            let cancelled = !output.success
                && looks_cancelled(output.exit_code, &result.stderr);
            if output.success {
                result.success = true;
            } else if cancelled {
                result.cancelled = true;
                result.note =
                    Some("authorization was cancelled or refused; nothing was changed".to_string());
            } else {
                result.note = Some(format!("update command failed: {summary}"));
            }
        }
        Err(err) => {
            if matches!(err, ExecError::NotFound { .. }) {
                result.cancelled = true;
                result.note = Some("the update program was not found; nothing was changed".to_string());
            } else {
                result.note = Some(format!("update command could not run: {err}"));
            }
            result.stderr = err.to_string();
        }
    }
    result
}

/// Execute one grouped Update All command.
pub fn execute_update_group(
    group: &UpdateGroup,
    runner: Arc<dyn CommandRunner>,
) -> UpdateGroupResult {
    let run = run_update_argv(&group.argv, runner.as_ref());
    match run {
        Ok(output) => {
            let cancelled =
                !output.success && looks_cancelled(output.exit_code, &output.stderr);
            let summary = output.error_summary();
            UpdateGroupResult {
                source: group.source,
                container: group.container.clone(),
                app_uids: group.app_uids.clone(),
                success: output.success,
                exit_code: output.exit_code,
                stdout: output.stdout,
                stderr: output.stderr,
                cancelled,
                note: if output.success {
                    None
                } else if cancelled {
                    Some("authorization was cancelled or refused; nothing was changed".to_string())
                } else {
                    Some(format!("update command failed: {summary}"))
                },
            }
        }
        Err(err) => UpdateGroupResult {
            source: group.source,
            container: group.container.clone(),
            app_uids: group.app_uids.clone(),
            success: false,
            exit_code: None,
            stdout: String::new(),
            stderr: err.to_string(),
            cancelled: matches!(err, ExecError::NotFound { .. }),
            note: Some(format!("update command could not run: {err}")),
        },
    }
}

/// Execute every group in an Update All plan sequentially.
pub fn execute_update_all(
    plan: &UpdateAllPlan,
    runner: Arc<dyn CommandRunner>,
) -> Vec<UpdateGroupResult> {
    plan.groups
        .iter()
        .map(|group| execute_update_group(group, runner.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CommandOutput;
    use std::sync::Mutex;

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

    fn out(argv: &[String], success: bool, code: i32, stdout: &str) -> CommandOutput {
        CommandOutput {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            exit_code: Some(code),
            success,
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    fn with_update(app: InstalledApp, available: &str) -> InstalledApp {
        let source = app.primary_source();
        let info = make_update_info(
            source,
            &app.id,
            app.version.clone().unwrap_or_default(),
            available,
            &app.flatpak_scope_args(),
        )
        .unwrap();
        app.with_update_info(info)
    }

    #[test]
    fn single_update_specs_follow_provider_table_and_arch_safety() {
        let dnf = update_spec_for(SourceKind::Dnf, "bat", &[]).unwrap();
        assert_eq!(dnf.argv, vec!["pkexec", "dnf", "upgrade", "-y", "bat"]);
        assert!(dnf.requires_elevation);
        assert!(!dnf.is_userspace);
        assert_eq!(dnf.dry_run_argv.unwrap(), vec!["dnf", "upgrade", "--assumeno", "bat"]);

        let apt = update_spec_for(SourceKind::Apt, "firefox", &[]).unwrap();
        assert_eq!(
            apt.argv,
            vec!["pkexec", "apt-get", "install", "--only-upgrade", "-y", "firefox"]
        );
        assert_eq!(
            apt.dry_run_argv.unwrap(),
            vec!["apt-get", "install", "--only-upgrade", "-s", "firefox"]
        );

        let pacman = update_spec_for(SourceKind::Pacman, "firefox", &[]).unwrap();
        assert_eq!(
            pacman.argv,
            vec!["pkexec", "pacman", "-S", "--needed", "--noconfirm", "firefox"]
        );
        assert!(!pacman.argv.iter().any(|arg| arg == "-Sy"));
        assert!(pacman.argv.iter().all(|arg| arg != "-Sy"));

        let zypper = update_spec_for(SourceKind::Zypper, "vim", &[]).unwrap();
        assert_eq!(zypper.argv, vec!["pkexec", "zypper", "--non-interactive", "update", "vim"]);

        let apk = update_spec_for(SourceKind::Apk, "busybox", &[]).unwrap();
        assert_eq!(apk.argv, vec!["pkexec", "apk", "upgrade", "busybox"]);

        let user_flatpak =
            update_spec_for(SourceKind::Flatpak, "org.mozilla.firefox", &["--user".into()]).unwrap();
        assert_eq!(
            user_flatpak.argv,
            vec!["flatpak", "update", "-y", "--user", "org.mozilla.firefox"]
        );
        assert!(!user_flatpak.requires_elevation);
        assert!(user_flatpak.is_userspace);

        let system_flatpak = update_spec_for(
            SourceKind::Flatpak,
            "org.gnome.Files",
            &["--system".into()],
        )
        .unwrap();
        assert_eq!(
            system_flatpak.argv,
            vec!["flatpak", "update", "-y", "--system", "org.gnome.Files"]
        );
        assert!(!system_flatpak.is_userspace);

        assert_eq!(
            update_spec_for(SourceKind::Snap, "firefox", &[]).unwrap().argv,
            vec!["pkexec", "snap", "refresh", "firefox"]
        );
        assert_eq!(
            update_spec_for(SourceKind::Homebrew, "bat", &[]).unwrap().argv,
            vec!["brew", "upgrade", "bat"]
        );
        assert_eq!(
            update_spec_for(SourceKind::Cargo, "bat", &[]).unwrap().argv,
            vec!["cargo", "install", "bat"]
        );
        assert_eq!(
            update_spec_for(SourceKind::Pipx, "black", &[]).unwrap().argv,
            vec!["pipx", "upgrade", "black"]
        );
        assert_eq!(
            update_spec_for(SourceKind::Npm, "typescript", &[]).unwrap().argv,
            vec!["npm", "update", "-g", "typescript"]
        );
        let mise = update_spec_for(SourceKind::Mise, "node", &[]).unwrap();
        assert_eq!(mise.argv, vec!["mise", "upgrade", "node"]);
        assert_eq!(
            mise.dry_run_argv.unwrap(),
            vec!["mise", "upgrade", "--dry-run", "node"]
        );
        assert!(!mise.requires_elevation);
        assert!(mise.is_userspace);
        assert_eq!(
            update_spec_for(SourceKind::Distrobox, "dev-box", &[]).unwrap().argv,
            vec!["distrobox", "upgrade", "dev-box"]
        );
        assert!(update_spec_for(SourceKind::AppImage, "Demo.AppImage", &[]).is_none());
        assert!(update_spec_for(SourceKind::DesktopOnly, "foo", &[]).is_none());
    }

    #[test]
    fn single_plan_warns_for_pinned_and_pacman() {
        let mut config = AlmariConfig::default();
        config.pin("dnf:bat");
        let app = with_update(
            InstalledApp::new(SourceKind::Dnf, "bat", "bat").with_version("0.26.1"),
            "0.27.0",
        );
        let plan = build_update_plan(&app, &config);
        assert!(plan.can_update);
        assert!(plan.pinned);
        assert_eq!(plan.shell_command(), "pkexec dnf upgrade -y bat");
        assert!(plan.warnings.iter().any(|w| w.contains("pinned")));
        assert_eq!(plan.available_version.as_deref(), Some("0.27.0"));
        assert_eq!(plan.current_version.as_deref(), Some("0.26.1"));

        let pacman_app = with_update(
            InstalledApp::new(SourceKind::Pacman, "firefox", "Firefox").with_version("128"),
            "129",
        );
        let plan = build_update_plan(&pacman_app, &AlmariConfig::default());
        assert!(plan.warnings.iter().any(|w| w.contains("partial upgrades") && w.contains("-Syu")));

        // An app without update_info can still be updated explicitly.
        let bare = InstalledApp::new(SourceKind::Homebrew, "bat", "bat").with_version("1.0");
        let plan = build_update_plan(&bare, &AlmariConfig::default());
        assert!(plan.can_update);
        assert_eq!(plan.shell_command(), "brew upgrade bat");
        assert!(plan.warnings.iter().any(|w| w.contains("No update was detected")));

        let unsupported = InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo");
        let plan = build_update_plan(&unsupported, &AlmariConfig::default());
        assert!(!plan.can_update);
        assert!(plan.blocked_reason.is_some());
    }

    fn flatpak_app_with_scope(id: &str, name: &str, origin: &str) -> InstalledApp {
        // Realistic provider shape: `id` is the application ID, while the UID
        // carries the installation scope suffix.
        let mut app = InstalledApp::new(SourceKind::Flatpak, id, name).with_origin(origin);
        app.uid = format!("flatpak:{id}@user");
        app
    }

    #[test]
    fn update_all_groups_by_provider_and_skips_pinned() {
        let apps = vec![
            with_update(InstalledApp::new(SourceKind::Dnf, "bat", "bat"), "0.27.0"),
            with_update(InstalledApp::new(SourceKind::Dnf, "ripgrep", "ripgrep"), "15.0"),
            with_update(InstalledApp::new(SourceKind::Dnf, "pinned-pkg", "Pinned"), "2.0"),
            with_update(InstalledApp::new(SourceKind::Apt, "curl", "curl"), "8.1"),
            with_update(InstalledApp::new(SourceKind::Apt, "git", "git"), "2.45"),
            with_update(InstalledApp::new(SourceKind::Pacman, "firefox", "Firefox"), "130"),
            with_update(InstalledApp::new(SourceKind::Pacman, "vim", "Vim"), "9.1"),
            with_update(
                flatpak_app_with_scope("org.mozilla.firefox", "Firefox", "flathub (user)"),
                "134",
            ),
            with_update(
                InstalledApp::new(SourceKind::Flatpak, "org.gnome.Files", "Files"),
                "48",
            ),
            // No update available: ignored by Update All.
            InstalledApp::new(SourceKind::Dnf, "uptodate", "Up to date"),
        ];
        let pinned = vec!["dnf:pinned-pkg".to_string(), "pacman:vim".to_string()];
        let plan = build_update_all_plan(&apps, &pinned);
        assert_eq!(
            plan.skipped_pinned,
            vec!["dnf:pinned-pkg".to_string(), "pacman:vim".to_string()]
        );

        let dnf = plan.groups.iter().find(|g| g.source == SourceKind::Dnf).unwrap();
        assert_eq!(dnf.argv, vec!["pkexec", "dnf", "upgrade", "-y", "bat", "ripgrep"]);
        assert_eq!(dnf.app_uids.len(), 2);
        let apt = plan.groups.iter().find(|g| g.source == SourceKind::Apt).unwrap();
        assert_eq!(
            apt.argv,
            vec!["pkexec", "apt-get", "install", "--only-upgrade", "-y", "curl", "git"]
        );
        // Pacman uses -Syu and excludes pinned packages via --ignore.
        let pacman = plan.groups.iter().find(|g| g.source == SourceKind::Pacman).unwrap();
        assert!(pacman.argv.iter().any(|arg| arg == "-Syu"));
        assert!(pacman.argv.windows(2).any(|w| w == ["--ignore", "vim"]));
        assert!(pacman.warnings.iter().any(|w| w.contains("partial upgrades")));
        // Flatpak without pinned apps uses the batch command.
        let flatpak_groups: Vec<_> = plan
            .groups
            .iter()
            .filter(|g| g.source == SourceKind::Flatpak)
            .collect();
        assert_eq!(flatpak_groups.len(), 1);
        assert_eq!(flatpak_groups[0].argv, vec!["flatpak", "update", "-y"]);
        assert!(!flatpak_groups[0].is_userspace);
        assert_eq!(plan.update_count, 7);
    }

    #[test]
    fn update_all_honors_pins_for_flatpak_and_other_batch_providers() {
        let apps = vec![
            with_update(
                flatpak_app_with_scope("org.mozilla.firefox", "Firefox", "flathub (user)"),
                "134",
            ),
            with_update(
                flatpak_app_with_scope("org.gnome.Files", "Files", "flathub (user)"),
                "48",
            ),
            with_update(InstalledApp::new(SourceKind::Homebrew, "bat", "bat"), "0.25"),
            with_update(InstalledApp::new(SourceKind::Homebrew, "ripgrep", "ripgrep"), "15"),
            with_update(InstalledApp::new(SourceKind::Cargo, "fd-find", "fd"), "10"),
            with_update(InstalledApp::new(SourceKind::Npm, "typescript", "tsc"), "6"),
            with_update(InstalledApp::new(SourceKind::Mise, "node", "node"), "24.22.0"),
            with_update(InstalledApp::new(SourceKind::Mise, "python", "python"), "3.12.8"),
            with_update(InstalledApp::new(SourceKind::Snap, "firefox", "Firefox"), "128"),
        ];
        let pinned = vec![
            "flatpak:org.mozilla.firefox@user".to_string(),
            "homebrew:bat".to_string(),
            "cargo:fd-find".to_string(),
            "mise:node".to_string(),
            "snap:firefox".to_string(),
        ];
        let plan = build_update_all_plan(&apps, &pinned);
        // Flatpak pinned → explicit IDs per scope, excluding the pinned app.
        let flatpak: Vec<_> = plan
            .groups
            .iter()
            .filter(|g| g.source == SourceKind::Flatpak)
            .collect();
        assert_eq!(flatpak.len(), 1);
        assert_eq!(
            flatpak[0].argv,
            vec!["flatpak", "update", "-y", "--user", "org.gnome.Files"]
        );
        assert!(flatpak[0].is_userspace);
        // Homebrew pinned → explicit unpinned list.
        let brew = plan.groups.iter().find(|g| g.source == SourceKind::Homebrew).unwrap();
        assert_eq!(brew.argv, vec!["brew", "upgrade", "ripgrep"]);
        // Cargo: only pinned candidate → no group created.
        assert!(!plan.groups.iter().any(|g| g.source == SourceKind::Cargo));
        // Snap: pinned candidate → no group created (explicit list would be empty).
        assert!(!plan.groups.iter().any(|g| g.source == SourceKind::Snap));
        // Npm: no pins → batch form.
        let npm = plan.groups.iter().find(|g| g.source == SourceKind::Npm).unwrap();
        assert_eq!(npm.argv, vec!["npm", "update", "-g"]);
        // Mise pinned → explicit list of the remaining update candidates.
        let mise = plan.groups.iter().find(|g| g.source == SourceKind::Mise).unwrap();
        assert_eq!(mise.argv, vec!["mise", "upgrade", "python"]);
        assert!(mise.is_userspace);
        // All pinned update candidates are reported as skipped.
        assert_eq!(plan.skipped_pinned.len(), 5);
    }

    #[test]
    fn auto_update_plan_filters_by_enabled_categories() {
        let apps = vec![
            with_update(
                flatpak_app_with_scope("org.mozilla.firefox", "Firefox", "flathub (user)"),
                "134",
            ),
            with_update(InstalledApp::new(SourceKind::Dnf, "bat", "bat"), "0.27"),
            with_update(InstalledApp::new(SourceKind::Homebrew, "ripgrep", "ripgrep"), "15"),
        ];
        let mut config = AlmariConfig::default();
        // Defaults: no auto updates at all.
        assert!(auto_update_plan(&apps, &config).groups.is_empty());
        config.auto_update_userspace = true;
        let plan = auto_update_plan(&apps, &config);
        assert!(plan.groups.iter().all(|g| g.is_userspace));
        assert!(plan.groups.iter().any(|g| g.source == SourceKind::Flatpak));
        assert!(plan.groups.iter().any(|g| g.source == SourceKind::Homebrew));
        assert!(!plan.groups.iter().any(|g| g.source == SourceKind::Dnf));
        // System auto-update requires the explicit opt-in.
        config.auto_update_system = true;
        let plan = auto_update_plan(&apps, &config);
        assert!(plan.groups.iter().any(|g| g.source == SourceKind::Dnf));
    }

    #[test]
    fn execute_update_runs_argv_and_handles_cancellation() {
        let (runner, calls) = mock(|argv| Ok(out(argv, true, 0, "updated\n")));
        let app = InstalledApp::new(SourceKind::Dnf, "bat", "bat").with_version("1.0");
        let plan = build_update_plan(&app, &AlmariConfig::default());
        let result = execute_update(&plan, runner.clone());
        assert!(result.success);
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(calls.lock().unwrap()[0], vec!["pkexec", "dnf", "upgrade", "-y", "bat"]);

        // Blocked plan never executes anything.
        let blocked = build_update_plan(
            &InstalledApp::new(SourceKind::AppImage, "Demo.AppImage", "Demo"),
            &AlmariConfig::default(),
        );
        let result = execute_update(&blocked, runner.clone());
        assert!(result.cancelled);
        assert_eq!(calls.lock().unwrap().len(), 1);

        // pkexec dismissal → cancelled without success.
        let (runner, _) = mock(|argv| {
            let mut output = out(argv, false, 126, "");
            output.stderr = "Error executing command as another user: Request dismissed".into();
            Ok(output)
        });
        let result = execute_update(&plan, runner);
        assert!(!result.success);
        assert!(result.cancelled);
    }

    #[test]
    fn execute_update_all_runs_groups_and_collects_results() {
        let (runner, calls) = mock(|argv| {
            if argv.iter().any(|a| a == "ripgrep") {
                Ok(out(argv, false, 1, ""))
            } else {
                Ok(out(argv, true, 0, "ok\n"))
            }
        });
        let apps = vec![
            with_update(InstalledApp::new(SourceKind::Dnf, "bat", "bat"), "2"),
            with_update(InstalledApp::new(SourceKind::Dnf, "ripgrep", "ripgrep"), "2"),
            with_update(InstalledApp::new(SourceKind::Homebrew, "fd", "fd"), "2"),
        ];
        let plan = build_update_all_plan(&apps, &[]);
        let results = execute_update_all(&plan, runner);
        assert_eq!(results.len(), 2);
        assert!(!results[0].success);
        assert!(results[1].success);
        assert_eq!(calls.lock().unwrap().len(), 2);
    }
}
