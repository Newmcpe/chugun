# Store collection

`kiln gc` deletes records and blobs that nothing holds. The model of the protocol is `verification/tla/StoreGc.tla`. See `docs/VERIFICATION.md`.

## Command

- `kiln gc` prints a report and deletes nothing.
- `kiln gc --delete --yes` deletes. The command never runs by itself.
- `--evict-expired` also deletes old records that nothing holds. Without it, only superseded records go.
- `--json` prints the report as JSON.
- `KILN_STORE_CAP_GB` sets the cap of the store in GiB. The default is 100.
- `KILN_STORE_FLOOR_GB` sets the floor of free space on the volume of the store in GiB. The default is 20.

The report shows apparent and physical bytes of the store before and after, and the bytes of each deleted blob kind (`exe`, `rlib`, `rmeta`, `obj`, `diagnostics`, `orphan`). Physical bytes are `st_blocks` times 512. A worktree file that clones a deleted blob keeps the extents alive, so the physical gain can be lower than the report.

## Roots and leases

- A manifest is one file per worktree in `<store>/worktrees/`. The wrapper appends the key of each call to it.
- A manifest expires when its last write is 14 days old. An expired manifest holds nothing, and a collection removes it.
- Within one manifest, a key of an executable group is held only if no later line of the same group exists.
- A lease is a live session lease of the coordinator (`docs/COORDINATOR.md`). A leased key is always held.
- A session can also lease a path with `Lease::hold_path`. A collection and `kiln sweep --delete` leave a leased path, and everything under it, alone.

## Cap and eviction

A hit sets the modification time of its record file to the time of the hit. The call has no `fsync`. A failed call leaves the old time.

After the plan of superseded and expired records, the collector computes two numbers.

- The usage is the physical bytes of the store, minus the blobs that no remaining record names.
- The free space is the free bytes of the volume, plus those blobs.

If the usage is above the cap, or the free space is below the floor, the collector evicts records until both limits hold. The order is this:

1. Records that no hit used, oldest creation first. A record counts as hit when its file time is at least 60 s later than its creation.
2. Records that a hit used, oldest hit first.

Eviction ignores the worktree manifests. A live lease always holds its key. A file in the record directory whose key is not known is never evicted.

An evicted record is a later miss. The wrapper then compiles again and publishes a new record. A hit never delivers an evicted record, because a lookup needs the record file and all its blobs.

Physical bytes of a blob count in full, also when a worktree file clones it. So the bytes that eviction frees on disk can be lower than the plan.

## Files that are not records

A file in the record directory can fail to read as a record of this format. Examples are a record of an older shape and a record of a newer version. No lookup of this build delivers such a file.

- The collector holds every blob whose content key, `sha256:<64 hex digits>`, occurs in the text of the file.
- With `--evict-expired`, the collector deletes the file when it is older than 14 days and no lease and no unexpired manifest holds its key.
- Eviction treats the file as a record that no hit used, with its modification time as its creation.

If the bytes of a record file cannot be read, the blob sweep and the eviction do not run.

## Exec directory

`<store>/exec/<blob digest>/` holds the private clone of a binary for a test run. The directory name is the lower-case hex digest of the blob. A clone shares extents with its blob, so the bytes stay on disk until the clone goes.

A collection removes an exec directory unless one of these holds.

1. A live session leases a path under the directory.
2. A held record names the blob of the directory.

The report counts the removed directories as kind `exec`.

## Rules

1. A record is deleted only if it is superseded, or expired with `--evict-expired`, and no lease and no unexpired manifest holds its key.
2. A record is expired when it is older than 14 days.
3. A record is evicted only if the store is above its cap or the volume is below its floor, and no lease holds its key.
4. A blob is deleted only if no remaining record and no remaining file that is not a record names it.
5. If the bytes of one record file cannot be read, the blob sweep and the eviction are skipped.
6. Staging directories and temporary files older than one hour are removed.

## Store lock

`<store>/coord/gc.lock` is a `flock`. A wrapper holds it shared while it creates its lease and manifest line, and during a whole publish. The collector holds it exclusive for the whole run. So the collector never sees a half publish or a new lease, and a publish that shares a blob with a deleted record cannot lose the blob. The kernel releases the lock when a process dies.

## Trace log

With `KILN_TRACE=<file>`, a collection writes these lines.

| Event | Meaning |
|---|---|
| `lock` | The exclusive lock is held. |
| `rec <K1> <blob>...` | A record key and the blobs that its records name. |
| `exec <digest>` | An exec directory exists. |
| `scan1 <leased>... \| <rooted>... \| <digest>...` | The leased keys, the held keys, and the exec directories that a lease holds. |
| `delrec <K1>` | The last record of the key is deleted. |
| `evict <K1>` | The last record of the key is deleted, and the run evicted at least one record of the key. |
| `sweep` | The blob phase starts. |
| `delblob <blob>` | A blob is deleted. |
| `delexec <digest>` | An exec directory is deleted. |
| `unlock` | The collection ends. |

`verification/tla/trace-gc.sh` checks a log against the model.

## Known windows

- The model starts a trace in the state that the log describes. It does not check that the scan found every live lease.
- A key is the unit of the model. Two records of one key are one record there.
- The model does not contain files that are not records. Rule 4 for them has an example test.
