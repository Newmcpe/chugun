# Fence

The fence is a Seatbelt profile that `sandbox-exec` applies to a test process. The profile denies by default. Each deny kills the process that makes the call. No denial returns an error to the test.

## Profile

- `kiln-fence::Grants::render` builds the text. A grant that is a path is absolute and has no quote, backslash or control character.
- The profile denies `file-test-existence` and `process-fork`. A test that looks up a path outside its grants dies. A test that starts a child dies.
- A granted root is a `subpath` rule. A root inside another root gets no rule of its own.
- A denied tree or file is cut out of a root after the root rule. The runner uses this for compile inputs, `target/` and `.git/`.
- Each ancestor of a grant gets existence and metadata. Metadata of an ancestor lets a test canonicalize a granted path. It also shows the mtime and the link count of the ancestor. The key holds each such literal as a kind or a content digest.
- The system spells `/private/tmp/x` also as `/tmp/x`. The first exec of a new file makes the system policy check look up the short spelling. The profile grants the short spelling and the link for existence and metadata.
- The policy check also looks up the interpreter scripts in the command lines of the ancestors of the runner. `kiln-fence::ancestry` finds them and the profile grants them as lookups.
- `system-info` is allowed. A test needs it to list a directory. It also shows volume statistics, and these change between runs. A test that reads them can pass in a kept run and fail in a later run.
- `sysctl-read` is allowed for the prefixes `kern.`, `hw.` and `security.mac.`. The profile denies back the names that carry host identity, boot and wake times and live counters. Other names under the prefixes are inputs that the key does not hold.

## Process state

The runner starts the test through `/bin/sh`. The shell sets umask 022, 256 open files and no core file, and closes each descriptor above 2. The key holds these values.

## Exec directory

`kiln_fence::exec::clone_binary` copies the binary to `<store>/exec/<digest>/<file name>` and hashes the copy. The directory holds the file only. The caller leases the directory path with `Lease::hold_path`, and the collector removes unleased directories.

`current_exe` of a fenced test is the exec path. A test that checks its own path fails fenced. The runner confirms each fenced failure with a plain run before it keeps a record.
