#!/usr/bin/env bash
# Structural checks: properties that follow from what a file does not contain.
set -euo pipefail
cd "$(dirname "$0")/.."
failed=0

# The key core reads no file, no environment variable and no clock.
if grep -nE 'std::(fs|env|io|process|time|net)|\bFile\b|Command|current_dir|env::var' \
  crates/kiln-rustc/src/key.rs; then
  echo "FAIL key.rs is not pure: it names an input source"; failed=1
fi

# Delivery clones or writes. Only the store commit links, and only into objects/.
if grep -n 'hard_link' crates/kiln-action/src/hit.rs; then
  echo "FAIL hit.rs makes a hard link"; failed=1
fi
links=$(awk '/fn /{f=$0} /hard_link/{print f}' crates/kiln-store/src/store.rs)
if [ "$links" != "    pub fn commit(&self, staged: &Staged) -> Result<(), StoreError> {" ]; then
  echo "FAIL kiln-store makes a hard link outside Store::commit"; failed=1
fi

# Delivery writes an output under a temp name and renames it, or clones a blob. A file
# under its output name is never opened for writing bytes.
if grep -n 'fs::write(' crates/kiln-action/src/hit.rs | grep -v 'fs::write(&tmp' ||
  grep -nE 'File::create|\.truncate\(|\.append\(' crates/kiln-action/src/hit.rs; then
  echo "FAIL hit.rs writes an output in place"; failed=1
fi

# The lint gate has no escape hatch: no attribute silences or defers a lint.
if grep -rnE '#!?\[(allow|expect)\b' crates --include='*.rs'; then
  echo "FAIL a source file silences a lint with #[allow] or #[expect]"; failed=1
fi

[ $failed = 0 ] && echo "ok   structure: key core pure, delivery by clone or rename, no hard links, no lint attributes"
exit $failed
