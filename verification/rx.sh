#!/usr/bin/env bash
# Builds kiln-rx on both pinned toolchains and runs the O-index oracle. docs/KILN_RX.md describes it.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD
tier=${1:-fast}

export RUSTC_WRAPPER=
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_INCREMENTAL=0

stable=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)
nightly=nightly-2026-09-02

for tc in "$stable" "$nightly"; do
  rustup run "$tc" rustc --print sysroot >/dev/null 2>&1 || { echo "toolchain $tc is not installed" >&2; exit 1; }
  [ -d "$(rustup run "$tc" rustc --print sysroot)/lib/rustlib/rustc-src" ] ||
    ls "$(rustup run "$tc" rustc --print sysroot)"/lib/librustc_driver* >/dev/null 2>&1 ||
    { echo "toolchain $tc lacks rustc-dev: rustup component add rustc-dev --toolchain $tc" >&2; exit 1; }
done

build() {
  local tc=$1 dir=$2
  (cd crates/kiln-rx &&
    cargo "+$tc" fmt --check &&
    cargo "+$tc" clippy --all-targets --locked --target-dir "$dir" -- -D warnings &&
    cargo "+$tc" test --locked --target-dir "$dir")
}

build "$stable" target
build "$nightly" target-nightly

cd "$root"
KILN_RX=$root/crates/kiln-rx/target/debug/kiln-rx cargo test --locked -p kiln --test oindex -- --ignored
if [ "$tier" = full ]; then
  KILN_RX=$root/crates/kiln-rx/target-nightly/debug/kiln-rx KILN_RX_TOOLCHAIN=$nightly \
    cargo test --locked -p kiln --test oindex -- --ignored
else
  KILN_RX=$root/crates/kiln-rx/target-nightly/debug/kiln-rx KILN_RX_TOOLCHAIN=$nightly \
    cargo test --locked -p kiln --test oindex -- --ignored answers_equal_rustc_facts_on_the_tgrs_sample known_answers
fi
