## Summary

<!-- What does this pull request change, and why? -->

## Related issues

<!-- e.g. Closes #123 -->

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] New or updated provider
- [ ] Documentation
- [ ] Packaging / CI
- [ ] Refactor / maintenance

## How has this been tested?

<!-- Commands run, distributions tested, fixtures added. -->

## Checklist

- [ ] `cargo test --workspace` passes.
- [ ] `cargo build --workspace` succeeds (or `cargo build -p almari-cli -p almari-tui` when GTK is unavailable).
- [ ] Tests and fixtures use synthetic data only — no real host data or usernames.
- [ ] Documentation was updated if behavior, CLI flags, providers, or packaging changed.
- [ ] Safety invariants are preserved: argv-only commands (no shell), dry-run previews, explicit confirmation, and `pkexec` limited to the single system uninstall command.
- [ ] I have read [CONTRIBUTING.md](https://github.com/Snehishere/Almari/blob/main/CONTRIBUTING.md) and agree to follow the [Code of Conduct](https://github.com/Snehishere/Almari/blob/main/CODE_OF_CONDUCT.md).
