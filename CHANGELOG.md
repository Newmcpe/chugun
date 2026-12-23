# Changelog

All notable changes to `kiln` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- On macOS, kiln watches what each proc macro reads during a compile and keys the unit on it. Macros need no list entry any more, and a macro that reads files or variables no longer stops the cache for every crate above it. `KILN_WATCH=off` turns this off.
- Units with `-l static` are cached.
- Units with `-C incremental` are cached. Cargo sets the option for each workspace crate by default. The first compile of a unit in a target directory is published, and an edit stays incremental and adds nothing to the store.
- Units that load a proc macro are cached on a stable toolchain, when the macro is on the list or passes the source check.
- Proc-macro crates are cached on macOS.
- Executables and proc macros with `-C strip` are cached. Cargo sets this option for each build script when `debug` is off.

### Changed

- On stable, the key of a unit holds only the libraries that rustc can load. With Cargo before 1.100, all libraries share one directory, and almost no unit hit in another worktree.
- The source check of a macro reads the files that rustc compiled, not the whole package, and needs no `Cargo.lock`. It accepts a field or a variable that has the name of a world API, such as `metadata` or `env`.

### Fixed

- A proc macro could hide a file or environment read from the source check behind a quote in a char literal, such as `'\''|'"'`, or behind a literal suffix. A unit that used the macro then hit after the file changed. The check now uses the lexer of rustc, and records of older versions no longer hit.
- `kiln gc` and `kiln sweep --delete` stop when a lease cannot be read. Before, an unreadable lease counted as no lease, so a collection could delete records that a live build held.
- `kiln test` runs a test plain when a directory that the test can read cannot be read by kiln. Before, such a directory counted as absent, so a later run could replay a result of other content.
- A `Cargo.toml` that kiln cannot read stops the publish of a unit that loads a package-class macro through a dependency.
- `kiln test` reports a contradicted result that it cannot delete.
