//! Fixture-driven integration tests for every provider's update-check parser.

use almari::providers::{apk, apt, dev_cli, dnf, flatpak, pacman, snap, zypper};

#[test]
fn dnf_check_update_fixture() {
    let updates = dnf::parse_dnf_check_update(include_str!("fixtures/dnf_check_update.txt"));
    assert_eq!(updates.len(), 2);
    let bat = updates.get("bat").expect("bat update");
    assert_eq!(bat.available_version, "0.27.0-1.fc45");
    assert_eq!(bat.update_cmd, vec!["pkexec", "dnf", "upgrade", "-y", "bat"]);
    assert!(updates.contains_key("firefox"));
}

#[test]
fn apt_upgradable_fixture() {
    let updates = apt::parse_apt_upgradable(include_str!("fixtures/apt_upgradable.txt"));
    assert_eq!(updates.len(), 2);
    let firefox = updates.get("firefox").unwrap();
    assert_eq!(firefox.current_version, "128.0+build1-0ubuntu1");
    assert_eq!(firefox.available_version, "129.0+build1-0ubuntu1");
    assert_eq!(
        firefox.update_cmd,
        vec!["pkexec", "apt-get", "install", "--only-upgrade", "-y", "firefox"]
    );
}

#[test]
fn pacman_updates_fixture() {
    let updates = pacman::parse_pacman_updates(include_str!("fixtures/pacman_updates.txt"));
    assert_eq!(updates.len(), 2);
    let firefox = updates.get("firefox").unwrap();
    assert_eq!(firefox.current_version, "133.0-1");
    assert_eq!(firefox.available_version, "134.0-1");
    assert_eq!(firefox.update_cmd[0], "pkexec");
    assert_eq!(firefox.update_cmd[1], "pacman");
    assert!(firefox.update_cmd.contains(&"-S".to_string()));
}

#[test]
fn zypper_list_updates_fixture() {
    let updates = zypper::parse_zypper_list_updates(include_str!("fixtures/zypper_list_updates.txt"));
    assert_eq!(updates.len(), 2);
    let firefox = updates.get("firefox").unwrap();
    assert_eq!(firefox.current_version, "128.0-1");
    assert_eq!(firefox.available_version, "129.0-1");
    assert_eq!(
        firefox.update_cmd,
        vec!["pkexec", "zypper", "--non-interactive", "update", "firefox"]
    );
}

#[test]
fn apk_updates_fixture() {
    let updates = apk::parse_apk_updates(include_str!("fixtures/apk_updates.txt"));
    assert_eq!(updates.len(), 2);
    let busybox = updates.get("busybox").unwrap();
    assert_eq!(busybox.current_version, "1.36.1-r29");
    assert_eq!(busybox.available_version, "1.36.1-r32");
    assert_eq!(busybox.update_cmd, vec!["pkexec", "apk", "upgrade", "busybox"]);
}

#[test]
fn flatpak_updates_fixture_per_scope() {
    let fixture = include_str!("fixtures/flatpak_updates.tsv");
    let system = flatpak::parse_flatpak_updates(fixture, "system");
    assert_eq!(system["flatpak:org.mozilla.firefox"].available_version, "134.0");
    assert_eq!(
        system["flatpak:org.mozilla.firefox"].update_cmd,
        vec!["flatpak", "update", "-y", "--system", "org.mozilla.firefox"]
    );
    let user = flatpak::parse_flatpak_updates(fixture, "user");
    assert!(user.contains_key("flatpak:org.example.UserApp@user"));
    let custom = flatpak::parse_flatpak_updates(fixture, "fedora");
    assert!(custom.contains_key("flatpak:org.example.Custom@fedora"));
    assert_eq!(
        custom["flatpak:org.example.Custom@fedora"].update_cmd,
        vec!["flatpak", "update", "-y", "--installation=fedora", "org.example.Custom"]
    );
}

#[test]
fn snap_refresh_list_fixture() {
    let updates = snap::parse_snap_refresh_list(include_str!("fixtures/snap_refresh_list.txt"));
    assert_eq!(updates.len(), 2);
    let firefox = updates.get("firefox").unwrap();
    assert_eq!(firefox.available_version, "129.0");
    assert_eq!(firefox.update_cmd, vec!["pkexec", "snap", "refresh", "firefox"]);
}

#[test]
fn brew_outdated_fixture() {
    let updates =
        dev_cli::parse_brew_outdated_json(include_str!("fixtures/brew_outdated.json")).unwrap();
    assert_eq!(updates.len(), 2);
    let bat = updates.get("bat").unwrap();
    assert_eq!(bat.current_version, "0.26.1");
    assert_eq!(bat.available_version, "0.27.0");
    assert_eq!(bat.update_cmd, vec!["brew", "upgrade", "bat"]);
}

#[test]
fn npm_outdated_fixture() {
    let updates =
        dev_cli::parse_npm_outdated_json(include_str!("fixtures/npm_outdated.json")).unwrap();
    assert_eq!(updates.len(), 2);
    let typescript = updates.get("typescript").unwrap();
    assert_eq!(typescript.current_version, "5.4.0");
    assert_eq!(typescript.available_version, "5.6.2");
    assert_eq!(
        typescript.update_cmd,
        vec!["npm", "update", "-g", "typescript"]
    );
    assert!(updates.contains_key("@angular/cli"));
}

#[test]
fn mise_outdated_fixture() {
    let updates =
        dev_cli::parse_mise_outdated_json(include_str!("fixtures/mise_outdated.json")).unwrap();
    assert_eq!(updates.len(), 2);
    let node = updates.get("node").unwrap();
    assert_eq!(node.current_version, "24.21.0");
    assert_eq!(node.available_version, "24.22.0");
    assert_eq!(node.update_cmd, vec!["mise", "upgrade", "node"]);
    assert!(updates.contains_key("ruff"));
    assert!(!updates.contains_key("python"));
}

#[test]
fn mise_ls_fixture_prefers_active_version() {
    let tools =
        dev_cli::parse_mise_ls_json(include_str!("fixtures/mise_ls.json")).unwrap();
    assert_eq!(tools.len(), 3);
    let node = tools.iter().find(|tool| tool.name == "node").unwrap();
    assert_eq!(node.version.as_deref(), Some("24.21.0"));
    assert_eq!(node.versions, vec!["22.11.0", "24.21.0"]);
}

#[test]
fn cargo_install_update_fixture() {
    let updates = dev_cli::parse_cargo_install_update_list(include_str!(
        "fixtures/cargo_install_update_list.txt"
    ));
    assert_eq!(updates.len(), 1);
    let bat = updates.get("bat").unwrap();
    assert_eq!(bat.current_version, "0.26.1");
    assert_eq!(bat.available_version, "0.27.0");
    assert_eq!(bat.update_cmd, vec!["cargo", "install", "bat"]);
}
