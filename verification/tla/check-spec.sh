#!/usr/bin/env bash
# Model-checks Speculation.tla and its mutants. Usage: check-spec.sh fast|full
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=${TLA_OUT:-$here/../../target/tla}/spec
tier=${1:-fast}
rm -rf "$out"
mkdir -p "$out"
command -v tlc >/dev/null || { echo "tlc is not on PATH" >&2; exit 1; }

PASS="Model checking completed. No error has been found."
pids=()

# usage: row <name> <expected line> [Constant=VALUE...]
row() {
  local name=$1 expect=$2
  shift 2
  local cfg=$out/$name.cfg
  cp "$here/cfg/spec.cfg" "$cfg"
  for switch in "$@"; do
    local key=${switch%%=*} value=${switch#*=}
    grep -qE "^  $key = " "$cfg" || { echo "$name: no constant $key" >&2; exit 1; }
    sed -i.bak -E "s/^  $key = .*/  $key = $value/" "$cfg"
  done
  rm -f "$cfg.bak"
  (
    mkdir -p "$out/tmp-$name"
    TLA_JAVA_OPTS="-XX:+UseParallelGC -Djava.io.tmpdir=$out/tmp-$name" nice -n 10 tlc -noGenerateSpecTE -metadir "$out/meta-$name" \
      -workers "${TLC_WORKERS:-2}" -nowarning -config "$cfg" "$here/Speculation.tla" > "$out/$name.out" 2>&1 || true
    if grep -qxF "$expect" "$out/$name.out"; then
      echo "ok   $name: $expect"
    else
      echo "FAIL $name: expected \"$expect\", see $out/$name.out"
      exit 1
    fi
  ) &
  pids+=($!)
}

violated() { echo "Error: Invariant $1 is violated."; }

if [ "$tier" = full ]; then
  row safety-full "$PASS" 'Specs={s1, s2, s3}' N=3 MaxVer=3
else
  row safety "$PASS"
fi
row m-no-reserve        "$(violated AgentSlotLeft)"           Reserve=FALSE
row m-no-reread         "$(violated PublishedMatchesInputs)"  Reread=FALSE
row m-flight-before-slot "$(violated NoPriorityInversion)" SlotFirst=FALSE
row m-orphan-publishes  "$(violated NoPublishFromCancelled)"  CancelStops=FALSE

failed=0
for pid in "${pids[@]}"; do
  wait "$pid" || failed=1
done
exit $failed
