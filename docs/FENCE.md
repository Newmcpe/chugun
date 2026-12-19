# Fence

The fence is a Seatbelt profile that `sandbox-exec` applies to a test process. The profile denies by default. Each deny kills the process that makes the call. No denial returns an error to the test.

The fence exists on macOS only. On another platform the runner finds no setup and runs each test plain, so the test cache keeps no record there.

## Profile

- `kiln-fence::Grants::render` builds the text. A grant that is a path is absolute and has no quote, backslash or control character.
- The profile denies `file-test-existence` and `process-fork`. A test that looks up a path outside its grants dies. A test that starts a child dies.
- A granted root is a `subpath` rule. A root inside another root gets no rule of its own.
- A denied tree or file is cut out of a root after the root rule. The runner uses this for compile inputs, `target/` and `.git/`.
- Each ancestor of a grant gets existence and metadata. Metadata of an ancestor lets a test canonicalize a granted path. It also shows the mtime and the link count of the ancestor. The key holds each such literal as a kind or a content digest.
- The system spells `/private/tmp/x` also as `/tmp/x`. The first exec of a new file makes the system policy check look up the short spelling. The profile grants the short spelling and the link for existence and metadata.
- The policy check also looks up the interpreter scripts in the command lines of the ancestors of the runner. `kiln-fence::ancestry` finds them and the profile grants them as lookups. A path with spaces is found by joining tokens, because `ps` does not quote. The relative path of a script is resolved against the working directory of its process, which `lsof` gives. A script that `ps` shows by a rewritten process name is not found. Such an ancestor kills each fenced exec, so the runner keeps no record. A real agent session has such ancestors, and the cache does not hit there until the path is found.
- `Options::listing` is off by default. It adds `system-info` and metadata of each ancestor. A test needs both to list a directory, to canonicalize a path or to remove a tree. They also show volume statistics and link counts, and these change between runs. A test that lists is killed by default and runs plain without a record.
- `sysctl-read` is allowed by exact name only. There is no prefix rule and no deny-back list. A read of any other name kills the process. The names are the ones that a libtest binary reads in a run, found by delta debugging against a kill profile. Each name has a positive and a negative control: the set runs, and the set without that name is killed. The probe removed each name and checked that `--list`, `--exact` with `--nocapture`, a thread spawn, `available_parallelism` and a panic still ran. The system log does not record `sysctl` denials, so the log did not help.
- The allowed names are below. The key holds the value of each one, read with `kiln_fence::host::values`. The key also holds `kern.osversion`, the OS build, which is not allowed in the profile.

| Name | Reason |
| --- | --- |
| `hw.ncpu` | `std::thread::available_parallelism`, which libtest calls to size the test threads. A `--list` run does not need it. |
| `hw.pagesize_compat` | Process start, before `main`. A run without it is killed, `--list` included. |
| `kern.bootargs` | Process start, before `main`. A run without it is killed, `--list` included. |
| `kern.iossupportversion` | Process start, before `main`. A run without it is killed, `--list` included. |
| `kern.osproductversion` | Process start, before `main`. A run without it is killed, `--list` included. |
| `kern.osvariant_status` | Process start, before `main`. A run without it is killed, `--list` included. |
| `security.mac.lockdown_mode_state` | Process start, before `main`. A run without it is killed, `--list` included. |

- A name outside this table is a new input. Add it only with its value in the key.

## Givens

The test cache rests on three givens. The audit that runs a plain test sometimes is the only check that finds a break of one.

- The outcome of a test does not depend on the mtime of a granted file. The key leaves the mtime out of the root digest.
- The outcome of a test does not depend on how the process is launched: the binary path, `argv[0]` and the signal state.
- The outcome of a test does not depend on the inode, the device, the link count, the owner, the access, change and birth times, the flags or the block count of an allowed path.

## Process state

The runner starts the test through `/bin/sh`. The shell sets umask 022, 256 open files and no core file, and closes each descriptor above 2. The key holds these values.

## Exec directory

`kiln_fence::exec::clone_binary` copies the binary to `<store>/exec/<digest>/<file name>` and hashes the copy. The directory holds the file only. The caller leases the directory path with `Lease::hold_path`, and the collector removes unleased directories.

`current_exe` of a fenced test is the exec path. A test that checks its own path fails fenced. The runner confirms each fenced failure with a plain run before it keeps a record.
