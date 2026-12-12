#!/usr/bin/env bash
# The on-demand verification tier. docs/VERIFICATION.md lists what it adds to the gate.
set -euo pipefail

cd "$(dirname "$0")/.."

export RUSTC_WRAPPER=
export CARGO_BUILD_RUSTC_WRAPPER=
export CARGO_INCREMENTAL=0
export PROPTEST_CASES=${PROPTEST_CASES:-4096}

verification/tla/check.sh full
verification/tla/check-spec.sh full
export KILN_TRACE_DIR=$PWD/target/kiln-traces-full
rm -rf "$KILN_TRACE_DIR"
cargo test --locked -p kiln --test coordinator
export KILN_GC_TRACE_DIR=$PWD/target/kiln-gc-traces-full
rm -rf "$KILN_GC_TRACE_DIR"
cargo test --locked -p kiln --test gc
verification/tla/trace-gc.sh "$KILN_GC_TRACE_DIR"/*.log verification/tla/traces/gc/negative/*.log
verification/tla/trace.sh "$KILN_TRACE_DIR"/*.log verification/tla/traces/negative/*.log
cargo test --workspace --locked --lib proofs
cargo kani -p kiln-action
cargo kani -p kiln-test
cargo kani -p kiln-facts --harness kani_sequences::
verification/rx.sh full
