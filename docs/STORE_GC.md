# Store collection

`kiln gc` deletes records and blobs that nothing holds. The model of the protocol is `verification/tla/StoreGc.tla`. See `docs/VERIFICATION.md`.

## Command

- `kiln gc` prints a report and deletes nothing.
- `kiln gc --delete --yes` deletes. The command never runs by itself.
- `--evict-expired` also deletes old records that nothing holds. Without it, only superseded records go.
- `--json` prints the report as JSON.

The report shows apparent and physical bytes of the store before and after, and the bytes of each deleted blob kind (`exe`, `rlib`, `rmeta`, `obj`, `diagnostics`, `orphan`). Physical bytes are `st_blocks` times 512. A worktree file that clones a deleted blob keeps the extents alive, so the physical gain can be lower than the report.

## Roots and leases

- A manifest is one file per worktree in `<store>/worktrees/`. The wrapper appends the key of each call to it.
- A manifest expires when its last write is 14 days old. An expired manifest holds nothing, and a collection removes it.
- Within one manifest, a key of an executable group is held only if no later line of the same group exists.
- A lease is a live session lease of the coordinator (`docs/COORDINATOR.md`). A leased key is always held.
- A session can also lease a path with `Lease::hold_path`. A collection and `kiln sweep --delete` leave a leased path, and everything under it, alone.

## Exec directory

`<store>/exec/<blob digest>/` holds the private clone of a binary for a test run. The directory name is the lower-case hex digest of the blob. A clone shares extents with its blob, so the bytes stay on disk until the clone goes.

A collection removes an exec directory unless one of these holds.

1. A live session leases a path under the directory.
2. A held record names the blob of the directory.

The report counts the removed directories as kind `exec`.

## Rules

1. A record is deleted only if it is superseded, or expired with `--evict-expired`, and no lease and no unexpired manifest holds its key.
2. A record is expired when it is older than 14 days.
3. A blob is deleted only if no remaining record names it.
4. If one record file cannot be read, the blob sweep is skipped.
5. Staging directories and temporary files older than one hour are removed.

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
| `sweep` | The blob phase starts. |
| `delblob <blob>` | A blob is deleted. |
| `delexec <digest>` | An exec directory is deleted. |
| `unlock` | The collection ends. |

`verification/tla/trace-gc.sh` checks a log against the model.

## Known windows

- The model starts a trace in the state that the log describes. It does not check that the scan found every live lease.
- A key is the unit of the model. Two records of one key are one record there.
