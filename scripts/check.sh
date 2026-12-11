#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

export RUSTC_WRAPPER=
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_INCREMENTAL=0

mkdir -p target
verification/tla/check.sh fast > target/tla-check.log 2>&1 &
model_check=$!

cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
deslop-please
export KILN_TRACE_DIR=$PWD/target/kiln-traces
rm -rf "$KILN_TRACE_DIR"
cargo test --workspace --locked

wait "$model_check" || { cat target/tla-check.log; exit 1; }
cat target/tla-check.log

# The trace of the 16-process test takes about a minute of TLC. verify-full.sh checks it.
traces=()
for log in "$KILN_TRACE_DIR"/*.log; do
  case "$log" in */sixteen_processes_*) ;; *) traces+=("$log") ;; esac
done
[ "${#traces[@]}" -ge 5 ] || { echo "expected 5 coordinator traces, found ${#traces[@]}" >&2; exit 1; }
verification/tla/trace.sh "${traces[@]}" verification/tla/traces/negative/*.log
