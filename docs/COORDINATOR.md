# Build coordinator

The coordinator makes one process compile a key while the other processes wait. It also limits the number of rustc processes on the machine. The model of the protocol is `verification/tla/Coordinator.tla`. See `docs/VERIFICATION.md`. All state is in `<store>/coord/` and `<store>/stats/`. The kernel releases every lock when its holder dies, so no lock needs stale-lock recovery.

## Wrapper flow

1. Derive `K1`. Create a session lease and append `K1` to it.
2. Take the shared interest lock of the key.
3. Look up the key. On a hit, deliver and stop. A hit takes no slot.
4. Try the exclusive flight lock of the key.
5. If the lock is busy, wait on it with a blocking shared lock. Release it at once. Go to step 3.
6. If the lock is won, look up the key again (step 3a). On a hit, stop.
7. Wait for memory admission. Take a slot.
8. Run rustc and publish. Release the slot, then the flight lock.

A passthrough call and a probe such as `-vV` never reach step 1. They take no lock and no slot.

## Files

| Path | Holder | Meaning |
|---|---|---|
| `coord/flight/<xx>/<rest>.lock` | Owner, exclusive | Single flight of one key. |
| `coord/flight/<xx>/<rest>.interest` | Each interested process, shared | Interest in one key. |
| `coord/leases/<pid>-<ns>` | Session, exclusive | Body lists the keys that the session read. |
| `coord/flight/<xx>/<rest>.live` | Owner and its rustc, exclusive | Live compile of one key. |
| `coord/slots/<n>.lock` | Compile, exclusive | One running compile. |
| `stats/events` | Nobody | Append-only counter lines. |
| `stats/fallbacks` | Nobody | Append-only fallback reasons. |

Every lock file is opened with close-on-exec. Rustc does not inherit a lock.

## Failure hints

The owner writes no failure record. A waiter that wakes after a failed compile looks up the key, wins the flight lock, and compiles itself. The owner returns its own failure only. This satisfies `FailOnlyOwn`.

## Slots

- The slot count is `KILN_SLOTS`. The default is the number of performance cores (`sysctl hw.perflevel0.physicalcpu`), or the available parallelism when sysctl gives no value.
- A process tries each slot with a non-blocking lock, starting at its pid modulo the count. If all slots are busy, it sleeps 20 ms and tries again.
- Cargo's jobserver still limits one Cargo process. Slots limit the sum over all processes.
- Processes with different `KILN_SLOTS` values use the first N slot files each. The limit of the machine is then the largest value in use.

## Memory admission

Before a slot, the wrapper runs `vm_stat` and adds free, inactive, speculative and purgeable pages. If the sum is below `KILN_MIN_FREE_MB` (default 2048) and another compile holds a slot, the wrapper sleeps 500 ms and checks again. If no other compile runs, or `vm_stat` fails, the wrapper continues. The wait never lasts forever.

The check uses system-wide free memory. Per-process footprint accounting (`ri_phys_footprint`) needs unsafe code and is not built.

## Orphans

The owner holds an exclusive lock on `coord/flight/<xx>/<rest>.live`. The wrapper gives the descriptor to rustc as standard input, so rustc and its children keep the lock after the wrapper dies. A new owner takes the same lock before it starts rustc. If an orphan holds the lock, the new owner waits until the orphan exits. Two rustc processes never write one key at the same time, and the new compile overwrites any partial output. The wait is counted as `orphan-wait`.

Residual risk: a process that is not kiln, for example another Cargo run on the same output directory, is not excluded. Cargo holds its own build lock against that case.

## Counters

`stats/events` has one line per event: `hit`, `miss`, or `<kind>-wait <ms>` where kind is `flight`, `slot`, `memory` or `orphan`. A writer appends one line with one write call and takes no lock. A total is the count or the sum of the lines. Two logs merge by concatenation, so the merge is a join. `kiln status` prints the totals, the fallback reasons, the busy slots now, and the number of live sessions. It removes lease files of dead sessions.

## Test map

| Test | TLA+ property or mutant |
|---|---|
| `sixteen_processes_on_one_key_compile_once` | `OneOwner`, `NoDoubleExec`, step 3a (`m-no-recheck`) |
| `killed_holder_does_not_block_the_waiter` | `EventualTerminal`, kernel release in `Kill`, dead lease reaped |
| `failure_of_the_owner_is_not_replayed_to_the_waiter` | `FailOnlyOwn`, `m-failure-record` |
| `compile_waits_for_the_orphan_of_a_killed_owner` | `OrphanExclusion`, `m-no-orphan-wait`, `m-no-live-stdin` |
| `slots_cap_concurrent_compiles` | `SlotCap`, `m-no-slot-lock` |
| `status_prints_counters` | Not modelled. |

The trace of each test above is checked against the model. See `docs/VERIFICATION.md`.

## Differences from the model

- Free memory is not modelled. The memory gate passes at any time (`MemOk`), or when no other compile holds a slot (`MemFree`). Only `MemFree` is fair.
- The model takes any free slot. The code tries the slots in a fixed order from its pid.
- A record is one variable per key. The model does not hold record contents, read sets or delivery.
- Faults are SIGKILLs of a wrapper. A power loss is not modelled.

## Design notes

- The wrapper is the runner. Nobody probes the interest lock exclusively, so it has no effect now.
- No staging directory is used for the flight. Staging changes the output path that rustc sees, and path-neutral bytes are not proven for every output kind. kiln keeps the output directory and excludes an orphan with the live lock instead. See "Orphans".
- Slots wait by polling, not by a blocking lock. A blocking lock on one slot file cannot wait for any of N files.
- The wrapper takes a lease. Garbage collection is the only reader of leases, and it is not built yet.

## Trace log

`KILN_TRACE=<file>` makes the wrapper append one line per coordinator step to the file: `<pid> <event>`. Without the variable no event is formatted or written. Each line is one write call on a file opened for append. A step writes its line after it took effect.

| Event | Step |
|---|---|
| `lease <K1>` | The lease holds `K1`. |
| `interest` | The shared interest lock is held. |
| `lookup hit`, `lookup miss` | Step 3. |
| `claim won`, `claim busy` | Step 4. |
| `woke` | Step 5: the shared wait lock was taken and released. |
| `recheck hit`, `recheck miss` | Step 3a. |
| `live` | The live lock is held. |
| `mem <N>` | Memory admission passed. N is the slot count. |
| `slot` | A slot is held. |
| `spawn` | rustc started. |
| `exit ok`, `exit fail` | rustc ended. |
| `publish` | The record is under its final name. |
| `release` | The slot and the flight lock are released. |

With `KILN_TRACE_DIR=<dir>`, `crates/kiln/tests/coordinator.rs` gives each test its own log, `<dir>/<test name>.log`. `verification/tla/trace.sh` checks the logs against the model.

## Known windows

The model checker finds two properties that the code does not have. `verification/tla/check.sh` expects both violations, so a change that closes or widens a window shows up.

- Slots do not limit orphans. A slot lock is close-on-exec, so the rustc of a killed wrapper holds no slot. With orphans, more than N rustc processes can run (`RustcCap`). Each key still has at most one rustc (`OrphanExclusion`).
- Two waiters can stop each other. A waiter holds the shared lock between its wake and its unlock. The claim of another waiter fails in that gap. A scheduler that alternates the two waiters for ever gives a livelock (`EventualTerminal` with `SplitWake = TRUE`). Real timing ends the alternation after a few rounds. With the wake as one step, every call ends.
