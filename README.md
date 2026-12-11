# kiln

kiln caches Cargo build actions across git worktrees. It is a `RUSTC_WRAPPER`, a linker wrapper, and a CLI.

Status: early development. See `PLAN.md` in `rust-compile-research` for the milestones.

## Crates

- `kiln-store`: content-addressed blob store.
- `kiln-action`: compiler-agnostic action cache: two-phase key parts, records, stat gates, hit delivery, fallback reasons.
- `kiln-rustc`: the rustc and Cargo adapter, including the `RUSTC_WRAPPER` entry point.
- `kiln`: the binary.

Dependencies point one way: `kiln-rustc` to `kiln-action` to `kiln-store`.

## Develop

```
scripts/install-hooks.sh   # once per clone
scripts/check.sh           # fmt, clippy pedantic, deslop-please, tests
```

See `docs/WRAPPER.md` to run kiln as `RUSTC_WRAPPER`, and `docs/ACTION_RECORD.md` for the record format.
