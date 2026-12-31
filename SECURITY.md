# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| Latest `0.2.x` release | :white_check_mark: |
| Older releases and unreleased snapshots | :x: |

Security fixes are provided for the latest published release on `main`. Please make
sure you are running the latest version from
[Releases](https://github.com/Snehishere/Almari/releases/latest) before reporting an
issue.

## Reporting a vulnerability

**Do not open a public issue, discussion, or pull request for security problems.**

Use GitHub's private vulnerability reporting:

1. Open the [private vulnerability report form](https://github.com/Snehishere/Almari/security/advisories/new).
2. Describe the issue, including:
   - affected version, tag, or commit;
   - distribution, desktop environment, and frontend (CLI, TUI, GUI, or core library);
   - steps to reproduce and, if possible, a proof of concept;
   - potential impact and any suggested fix.
3. Submit the report. If the form is unavailable, contact the maintainer
   [@Snehishere](https://github.com/Snehishere) directly on GitHub before disclosing
   anything publicly.

## What to expect

- We aim to acknowledge reports within a few days.
- We will investigate, keep you updated on progress, and coordinate a fix and disclosure timeline with you.
- Credit will be given in the published advisory unless you prefer to remain anonymous.
- Please allow a reasonable window for a fix to be released before public disclosure.

## Scope

**In scope**

- The core engine (`crates/core`), including provider discovery, `.desktop` parsing,
  deduplication, cache handling, uninstall planning, post-removal verification, update
  planning/execution, the self-updater, snapshots and export.
- The CLI (`almari`), TUI (`almari-tui`), and GUI (`almari-gui`).
- `install.sh`, `uninstall.sh`, packaging recipes, and release artifacts.

**Out of scope**

- Vulnerabilities in third-party package managers or tools that Almari invokes
  (`dnf`, `apt`, `pacman`, `flatpak`, `snap`, `distrobox`, etc.) — please report those
  upstream.
- Attacks that require an attacker to already have root access or write access to the
  user's account or system directories.
- Issues in dependencies that do not affect Almari's behavior; report those to the
  upstream project.

## Security model

Almari performs destructive operations, so safety is part of the design:

- Uninstall commands are executed directly as `argv` vectors — no shell is involved.
- Privilege escalation through `pkexec` is limited to the single system uninstall or
  update command (native package managers and Snap); discovery, update checks and
  verification never run elevated.
- Every removal requires an explicit confirmation after a dry-run preview (or an
  explicit warning when a provider offers no dry-run simulation). Protected system
  components additionally require typing the exact package ID.
- Update checks are read-only queries of each provider's "what is upgradable" view
  with a strict timeout; nothing is installed by a check.
- Update commands follow the same argv/pkexec rules as uninstalls. On Arch Linux,
  batch updates always run a full `pacman -Syu` — Almari never performs partial
  upgrades (`pacman -Sy <pkg>`) — and single-package updates warn about partial
  upgrade risk.
- The self-updater queries the GitHub latest-release API with a short timeout and a
  `almari/<version>` user agent, verifies the archive against the SHA-256 checksum
  published in the release `SHA256SUMS` asset before extracting anything, and only
  swaps binaries for user-space installs; for package-manager installs it prints the
  exact native upgrade command instead.
- Leftover user data/config directories are detected but never deleted by default.
  Cleanup is opt-in per action, prefers moving files to the XDG Trash, and warns
  before any permanent deletion fallback.
- Discovery is read-only, and every subprocess is timeout-bounded.
- Release artifacts are built from tagged commits by the release workflow in
  `.github/workflows/release.yml`.
