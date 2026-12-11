# Build coordinator

The coordinator makes one process compile a key while the other processes wait. It also limits the number of rustc processes on the machine. The protocol follows `verification/tla/BuildCoordinator.tla` in the research repository. All state is in `<store>/coord/` and `<store>/stats/`. The kernel releases every lock when its holder dies, so no lock needs stale-lock recovery.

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
| `sixteen_processes_on_one_key_compile_once` | `OneOwner`, `NoDoubleExec`, step 3a (`m_noadmitchk`) |
| `killed_holder_does_not_block_the_waiter` | `EventualTerminal`, `WaiterWake`, `m_nokernelrel`, dead lease reaped |
| `failure_of_the_owner_is_not_replayed_to_the_waiter` | `FailOnlyOwn`, `m_trusthint` |
| `compile_waits_for_the_orphan_of_a_killed_owner` | `OneOwner` for orphans, which the model keeps in staging |
| `slots_cap_concurrent_compiles` | Not modelled. The model treats `admit` as one step. |
| `status_prints_counters` | Not modelled. |

## Differences from the model

- The wrapper is the runner (`Detached=FALSE`). Nobody probes the interest lock exclusively, so it has no effect now.
- No staging directory is used for the flight. The publish path of M2 stays as it is.
- A SIGKILL of the wrapper leaves its rustc child running. The model puts the writes of such an orphan into a private staging directory. kiln does not stage. Staging changes the output path that rustc sees, and path-neutral bytes are not proven for every output kind. kiln keeps the output directory and excludes the orphan instead. See "Orphans".
- Slots wait by polling, not by a blocking lock. A blocking lock on one slot file cannot wait for any of N files.
- The wrapper takes a lease. Garbage collection (M4) is the only reader of leases.
