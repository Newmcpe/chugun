# Action record format, version 1

An action record is one JSON file. It maps a `K1` to the outputs of one rustc call and to the reads that the call made.

## Location

`<store>/actions/<first 2 hex of K1>/<remaining hex of K1>/<K2>.json`

One `K1` can have several records. A reader tries them newest first. The first publish for a `K2` stays. The file is written to a temporary name and then hard-linked, so a reader never sees a partial record. A record that does not parse, or has another `v`, is ignored. A record is at most 1 MiB.

## Fields

| Field | Type | Meaning |
|---|---|---|
| `v` | number | Format version. Always 1. |
| `k1` | hex | Digest of the declared inputs. |
| `k2` | hex | Digest of `k1` and the `reads` array. |
| `tool` | string | First line of `rustc -vV`. For people only. |
| `kind` | string | `rustc-unit`. |
| `crate` | string | Crate name. For people only. |
| `reads` | array | Facts that a consumer must check. |
| `outputs` | array | Files that a hit writes to `--out-dir`. |
| `stdout_blob`, `stderr_blob` | string or null | Store key of the captured text, with path tokens. |
| `exit` | number | Always 0. A failed run is never stored. |
| `created_ns` | number | Creation time. |

The keys are sorted. Digests are lower-case SHA-256 hex.

## Reads

| `t` | Fields | Holds when |
|---|---|---|
| `file` | `path`, `digest` | The file at the resolved path has this digest. |
| `absent` | `path` | Nothing exists at the resolved path. |
| `env` | `name`, `digest` | The HMAC of the current value equals `digest`. `UNSET` means the variable is not set. |
| `roots` | `digest` | The target directory string equals the producer one. |
| `manifest` | `spec`, `digest` | The projection `spec` of `$CARGO_MANIFEST_DIR/Cargo.toml` has this digest. |

A path is `$TOKEN/relative`, or an absolute path that is outside every root. For each file in dep-info there is one `file` read. For each Rust source file that is not the crate root there is one `absent` read for the other module path: `n.rs` gives `n/mod.rs`, and `n/mod.rs` gives `n.rs`. Rustc does not report these candidates.

## Outputs

Each output has `role` (`rlib`, `rmeta` or `dep-info`), `name`, `blob` (a store key, `sha256:<hex>`), `size`, and `template`. A blob with `template: true` is the dep-info text with path tokens, and with the value of each `# env-dep:` line removed.

## Store layout around records

```
<store>/objects/sha256/<2 hex>/<62 hex>   blobs, mode 0444
<store>/actions/...                        records
<store>/statcache/                         stat fingerprint to digest cache
<store>/probe/                             rustc probe results
<store>/hmac.key                           key for environment digests
<store>/kiln.log                           decision log
```
