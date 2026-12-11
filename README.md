# kiln

kiln caches Cargo build actions across git worktrees. It is a `RUSTC_WRAPPER`, a linker wrapper, and a CLI.

Status: early development. See `PLAN.md` in `rust-compile-research` for the milestones.

## Develop

```
scripts/install-hooks.sh   # once per clone
scripts/check.sh           # fmt, clippy pedantic, deslop-please, tests
```

See `docs/WRAPPER.md` to run kiln as `RUSTC_WRAPPER`, and `docs/ACTION_RECORD.md` for the record format.
