# kiln

kiln is a `RUSTC_WRAPPER`, a linker wrapper, and a CLI that cache Cargo build actions across many git worktrees. It removes repeated compiles and bounds disk use.
Research: `~/PfauLabs/rust-compile-research/research/`. Approved plan: `~/PfauLabs/rust-compile-research/PLAN.md`.

## Rules

- Run `scripts/check.sh` before every commit. Run `scripts/install-hooks.sh` once per clone to make git run it.
- The gate is mandatory: `cargo fmt --check`, clippy pedantic with `-D warnings`, `deslop-please` with zero findings, and tests.
- Do not use `--allow` files for `deslop-please`. Fix the structure instead.
- Do not add `#[allow]`. Add one only with a written reason that the user approved.
- Never touch the production mcrs repo or its worktrees. Use the lab clone `~/PfauLabs/rust-compile-research/lab/mcrs`.
- TLA+ tools are global: `tlc`, `sany`.
- Any wrapper error must fall back to plain rustc (fail-open).
- Write no code comments unless the WHY is non-obvious.
- Write docs in English per ASD-STE100.
- Add no stub code and no placeholder modules. Add code when a milestone needs it.
