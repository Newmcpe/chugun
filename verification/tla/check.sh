#!/usr/bin/env bash
# Model-checks Coordinator.tla. Usage: check.sh fast|full
# fast: the gate tier. full: larger configs, on demand.
# A row passes only when TLC ends as expected: "No error has been found" for a
# property that must hold, or the exact violation line for a mutant or a window.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=${TLA_OUT:-$here/../../target/tla}
tier=${1:-fast}
mkdir -p "$out/cfg"
command -v tlc >/dev/null || { echo "tlc is not on PATH" >&2; exit 1; }

# Writes a cfg from a base cfg: replaces switches and sets the checked properties.
# usage: derive <name> <base> <INVARIANT|PROPERTY> <property> [Switch=VALUE...]
derive() {
  local name=$1 base=$2 kind=$3 prop=$4
  shift 4
  local cfg=$out/cfg/$name.cfg
  grep -vE '^(INVARIANT|PROPERTY) ' "$here/cfg/$base.cfg" > "$cfg"
  for switch in "$@"; do
    local key=${switch%%=*} value=${switch#*=}
    grep -qE "^  $key = " "$cfg" || { echo "$name: no switch $key" >&2; exit 1; }
    sed -i.bak -E "s/^  $key = .*/  $key = $value/" "$cfg"
  done
  rm -f "$cfg.bak"
  echo "$kind $prop" >> "$cfg"
  echo "$cfg"
}

pids=()
names=()
# usage: row <name> <cfg path> <expected line>
row() {
  local name=$1 cfg=$2 expect=$3
  (
    rm -rf "$out/meta-$name" "$out/tmp-$name"
    mkdir -p "$out/tmp-$name"
    # TLC unpacks its standard modules into java.io.tmpdir. Parallel runs that share
    # one directory can read a half-written module and fail to parse.
    TLA_JAVA_OPTS="-XX:+UseParallelGC -Djava.io.tmpdir=$out/tmp-$name" nice -n 10 tlc -metadir "$out/meta-$name" -workers "${TLC_WORKERS:-2}" -nowarning \
      -config "$cfg" "$here/Coordinator.tla" > "$out/$name.out" 2>&1 || true
    if grep -qxF "$expect" "$out/$name.out"; then
      echo "ok   $name: $expect"
    else
      echo "FAIL $name: expected \"$expect\", see $out/$name.out"
      exit 1
    fi
  ) &
  pids+=($!)
  names+=("$name")
}

PASS="Model checking completed. No error has been found."
violated() { echo "Error: Invariant $1 is violated."; }
TEMPORAL="Error: Temporal properties were violated."

mutant() {
  local name=$1 prop=$2 switch=$3
  if [ "$prop" = EventualTerminal ]; then
    row "$name" "$(derive "$name" live-fast PROPERTY "$prop" "$switch")" "$TEMPORAL"
  else
    row "$name" "$(derive "$name" fast INVARIANT "$prop" "$switch")" "$(violated "$prop")"
  fi
}

if [ "$tier" = full ]; then
  row safety-full "$here/cfg/full.cfg" "$PASS"
  row liveness "$here/cfg/live.cfg" "$PASS"
else
  row safety "$here/cfg/fast.cfg" "$PASS"
  row liveness-fast "$here/cfg/live-fast.cfg" "$PASS"
fi

# Known windows: these properties do not hold for the code as built.
row window-orphan-slots "$(derive window-orphan-slots fast INVARIANT RustcCap)" "$(violated RustcCap)"
row window-wake-livelock "$(derive window-wake-livelock live-fast PROPERTY EventualTerminal SplitWake=TRUE 'Procs={"p1", "p2", "p3"}' 'Keys={"k1"}')" "$TEMPORAL"

# Mutants: each removes one guard of the code.
mutant m-no-flight-lock   OneOwner          FlightExcl=FALSE
mutant m-no-recheck       NoDoubleExec      Recheck=FALSE
mutant m-no-orphan-wait   OrphanExclusion   AwaitOrphans=FALSE
mutant m-no-live-stdin    OrphanExclusion   LiveInherit=FALSE
mutant m-no-slot-lock     SlotCap           SlotLock=FALSE
mutant m-no-mem-escape    EventualTerminal  MemEscape=FALSE
mutant m-record-first     RecordHasBlobs    BlobsFirst=FALSE
mutant m-write-in-place   NoPartialRecord   LinkPublish=FALSE
mutant m-failure-record   FailOnlyOwn       OwnFailOnly=FALSE

failed=0
for i in "${!pids[@]}"; do
  wait "${pids[$i]}" || failed=1
done
exit $failed
