# kiln as RUSTC_WRAPPER

kiln caches the result of one rustc call. This document describes the M2a wrapper. It runs as one process and has no coordinator.

## Use with Cargo

```
export RUSTC_WRAPPER=<path>/kiln
export KILN_STORE=<store directory>
cargo build
```

- `KILN_STORE` sets the store directory. The default is `~/Library/Caches/kiln` on macOS and `$XDG_CACHE_HOME/kiln` elsewhere.
- `KILN_LOG_FILE` sets the log file. The default is `<store>/kiln.log`. `KILN_LOG=off` stops logging.
- `KILN_STRICT=1` makes an internal kiln error fail the rustc call with exit status 70 and a message. See "Fail-open".
- `KILN_BINARY_DEP_DEPINFO=1` makes the wrapper add `-Zbinary-dep-depinfo` to rustc on nightly. See "Proc macros".
- `KILN_ALLOWLIST=<file>` replaces the global proc-macro allowlist.
- Cargo can run the wrapper with `CARGO_INCREMENTAL=0` or without it. A unit with `-C incremental` is never cached.

The log has one line per wrapper decision: `<ms> pid=<pid> <event> label=<name> <detail>`.

| Event | Meaning |
|---|---|
| `hit` | Outputs came from the store. Detail is `K1`. |
| `miss-published` | rustc ran and the result is now in the store. |
| `miss-unpublished` | rustc ran. A publish gate refused the result. Detail is the reason. |
| `miss-failed` | rustc failed. Nothing is stored. |
| `miss-error` | rustc ran. A store write failed. The build result is valid, unless `KILN_STRICT=1`. |
| `passthrough` | Policy: the call is not cacheable. Detail has `reason=policy:<name>`. |
| `fallback` | An internal error happened before rustc started. kiln ran plain rustc. Detail has `reason=internal:<stage>`. |

## What the wrapper caches

The wrapper caches a rustc call only when all of these hold.

- The crate type is `lib` or `rlib`.
- `--emit` lists only `link`, `metadata` and `dep-info`, and includes `dep-info`.
- Every flag is known. `-C incremental`, `-C lto`, `-C target-cpu=native`, profile flags and `-l static` pass through.
- A `-L` kind other than `dependency`, `crate` and `native` (including a bare `-L dir`) runs plain rustc. So does `--sysroot`.
- Only these `-Z` flags are known: `unstable-options`, `macro-backtrace`, `binary-dep-depinfo`, `threads`, `checksum-hash-algorithm`, `embed-metadata`.
- The environment holds no `DYLD_*` variable except `DYLD_FALLBACK_LIBRARY_PATH`, and no `LD_PRELOAD`.
- The target is a built-in triple, or a JSON file that kiln can read.

Binaries, test harnesses, proc-macro crates, build-script runs and all probe calls (`-vV`, `--print`) pass through. Link actions belong to milestone M5.

## Fail-open

Every fallback to plain rustc has one typed reason. The log line holds `reason=<key>` and the message. The store counts each reason: `<store>/stats/fallbacks` has one reason key per line.

There are two kinds of reason.

- `policy:*` means that kiln decided not to cache the call. Examples: `policy:unsupported-codegen-option`, `policy:proc-macro-not-allowlisted`. The log event is `passthrough`. These decisions never fail a build.
- `internal:<stage>` means a kiln error. The stage is `setup`, `key`, `lookup`, `deliver` or `publish`. The log event is `fallback`.

An internal error before rustc starts leads to plain rustc with the original arguments. A panic does the same. After rustc starts, kiln never runs it again. A publish error goes to the log as `miss-error`, and the exit status of rustc stays. A hit that fails part way also runs plain rustc, which overwrites the partial files.

With `KILN_STRICT=1`, an internal error fails the call: kiln prints the reason on stderr and exits with status 70. A `miss-error` also fails the call. Policy reasons stay non-fatal.

## Key phases

A key is a pure function of an input snapshot (`key::KeyInput`). The module `key` reads no file and no environment variable. The module `key::gather` fills the snapshot. Every key starts with the action kind and schema version, `rustc-compile/v1`.

Phase 1 is `K1`, a digest of the declared inputs:

- the `rustc -vV` text, the digest of the rustc driver, and the digests of the standard library files for host and target;
- the target-spec file digest;
- the full normalized argument list, without `--out-dir`, with `--cfg` and `--check-cfg` sorted;
- the digest of each `--extern` file, and the digests of all `.rmeta`, `.rlib` (when no `.rmeta` exists) and dynamic library files in every `-L dependency` and `-L crate` directory, and of all `.a` files in every `-L native` directory;
- keyed digests of the environment variables that rustc reads on its own, and of all `CARGO_*` variables except a deny list;
- the digest of the crate root file;
- the working directory and the Cargo home directory.

Phase 2 is the read set of a record. A hit needs one record whose reads all hold. See `ACTION_RECORD.md`.

## Publish gates

The wrapper publishes a result only when all of these hold.

1. rustc exited with status 0.
2. The dep-info file parses, and every file in it can be hashed.
3. Each `# checksum:` line equals the digest that kiln computes. Only `sha256` is supported.
4. Each file in dep-info has the same stat fingerprint (device, inode, size, mtime, ctime) before and after the run. A file that was not known before the run needs a `ctime` older than the run start.
5. All expected outputs exist.
6. The captured stdout and stderr hold no token separator byte (0x1f).
7. With `KILN_BINARY_DEP_DEPINFO=1`: every dynamic library in dep-info is in the closure that argv gave, and dep-info lists every `--extern`.

## Paths

K1 pins the working directory and the Cargo home. A unit in another working directory misses. Registry crates run in their package directory, so they share across worktrees. Workspace members do not share across worktrees in M2a, because the remap strategy is not built.

A record names every path by token: `$CWD`, `$CARGO_HOME`, `$TARGET`, `$OUT`, `$SYSROOT`. A hit resolves tokens against the roots of the new call. `$OUT` is `--out-dir`. `$TARGET` is the parent of the `build` or `deps` directory above `--out-dir`. Captured stderr, stdout and dep-info are stored with tokens and expanded on a hit. The new `--out-dir` therefore appears in replayed artifact messages.

If an output holds the text of `$TARGET`, the record gets a `roots` read. A consumer then needs the same target directory.

## Environment

The wrapper starts rustc with the environment that Cargo gave. It does not clear any variable. Environment values never enter the store. Records hold HMAC-SHA256 digests, keyed by `<store>/hmac.key`. The stored dep-info drops the values of `# env-dep:` lines. A hit writes them again from the current environment, which the read set has proved equal.

## Proc macros

A proc-macro dynamic library can reach a unit by `--extern` or by a `-L` directory. The wrapper finds every such library in argv and puts its digest in K1.

- Stable toolchain: any such library means pass through. This is conservative, because stable gives no way to prove the closure.
- Nightly toolchain: each library must pass the allowlist. The wrapper reads the identity from the `.d` file that Cargo leaves next to the library. A registry macro must be in the global list (`allowlist/registry.toml`) with the same version. A workspace macro must be in the nearest `kiln.toml` above the working directory.

```toml
[[workspace-macro]]
name = "my_macros"
```

A project `kiln.toml` cannot allow a registry macro.

A macro of class `manifest` reads `Cargo.toml`. The record then holds a `derived` read. The wrapper uses the projection spec of the allowlist entry, or the digest of `Cargo.toml` and `Cargo.toml.orig` when the spec does not apply.

`-Zbinary-dep-depinfo` makes rustc list the dynamic libraries that it loads. With `KILN_BINARY_DEP_DEPINFO=1` the wrapper uses the list as a publish check. The flag is a tracked rustc option, so it changes the bytes of `.rmeta` and `.rlib` files (16 bytes differ in the `.rmeta` of the test crate). Cargo accepts the longer dep-info and builds fresh. The flag is off by default for this reason.
