# Show the recipes
default:
    @just --list

# The full gate, the same as the pre-commit hook
check:
    scripts/check.sh

# The on-demand verification tier: full models, traces and proofs
verify-full:
    scripts/verify-full.sh

# Make git run the gate before each commit
hooks:
    scripts/install-hooks.sh

# Formatting matches rustfmt
fmt:
    cargo fmt --all --check

# Clippy pedantic with warnings denied
clippy:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Whole-workspace lints with zero findings
korsai:
    korsai check .

# Unit and integration tests
test:
    cargo test --workspace --locked
