Name:           almari
Version:        0.3.0
Release:        1%{?dist}
Summary:        Universal Linux installed applications inventory

License:        MIT
URL:            https://github.com/Snehishere/Almari
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  pkgconfig(gtk4) >= 4.12
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  desktop-file-utils
Requires:       gtk4%{?_isa} >= 4.12
Requires:       libadwaita%{?_isa} >= 1.5
Recommends:     flatpak
Recommends:     distrobox
Suggests:       snapd
Suggests:       mise

%description
Almari builds a complete, deduplicated inventory of installed applications
across native package managers (DNF, APT, Pacman, Zypper, APK), Flatpak, Snap,
Distrobox, AppImages, developer toolchains (Cargo, pipx, npm, Homebrew,
mise), local binaries and .desktop-only entries. It ships a GNOME (GTK 4 +
libadwaita) app, a terminal UI and a CLI, all sharing one safety-first
uninstall flow with dry-run previews, typed confirmation for protected
system components, and post-removal verification.

%prep
%autosetup -n Almari-%{version}

%build
cargo build --workspace --release --locked

%install
install -Dm755 target/release/almari %{buildroot}%{_bindir}/almari
install -Dm755 target/release/almari-tui %{buildroot}%{_bindir}/almari-tui
install -Dm755 target/release/almari-gui %{buildroot}%{_bindir}/almari-gui
install -Dm644 packaging/almari.desktop %{buildroot}%{_datadir}/applications/almari.desktop
install -Dm644 packaging/almari.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/almari.svg
install -Dm644 packaging/io.github.almari.Almari.metainfo.xml \
  %{buildroot}%{_datadir}/metainfo/io.github.almari.Almari.metainfo.xml
desktop-file-validate %{buildroot}%{_datadir}/applications/almari.desktop

%check
cargo test --workspace --locked

%files
%license LICENSE
%{_bindir}/almari
%{_bindir}/almari-tui
%{_bindir}/almari-gui
%{_datadir}/applications/almari.desktop
%{_datadir}/metainfo/io.github.almari.Almari.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/almari.svg

%changelog
* Fri Jan 01 2027 Snehishere <snehishere@users.noreply.github.com> - 0.3.0-1
- New mise provider with scan, uninstall, updates and reinstall export
- AppImage detection for Gear Lever/AppImageLauncher/custom dirs and .desktop Exec entries
- Redesigned TUI with shared GUI colors, narrow Details modal and scrollable modals
- Compact GUI refinements and separate Copy Uninstall/Update Command actions

* Thu Dec 31 2026 Snehishere <snehishere@users.noreply.github.com> - 0.2.0-1
- Per-provider update checking, single updates, grouped Update All and pinning
- Almari self-updater with SHA-256 verification and background check preferences
- Offline What's New notes, first-run Quick Guide and Preferences
- Enhanced uninstall previews with reverse dependencies and opt-in Trash cleanup
- Snapshots, diff, JSON/CSV/Markdown/reinstall-script export, smarter sorting
- Orphaned .desktop and broken ~/.local/bin symlink detection and cleanup

* Mon Dec 28 2026 Snehishere <snehishere@users.noreply.github.com> - 0.1.0-1
- Initial package: GUI, TUI and CLI with desktop integration
