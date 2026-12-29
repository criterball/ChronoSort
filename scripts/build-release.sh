#!/bin/bash
# Release build of the native app and the command line: local paths taken out, then checked for private words and for
# DLLs a clean Windows may lack. Copies nothing. Run with Git Bash (/usr/bin/bash), not another sh.
set -e
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"; cd "$here/.."
# Git's own tools: the small ones that come with the compiler treat backslashes differently.
grep=/usr/bin/grep; ws=$(cygpath -w "$(cd .. && pwd)"); proj=$(cygpath -w "$(pwd)")
# A folder of its own: cargo does not notice when only the path options change.
export CARGO_TARGET_DIR="${CS_RELEASE_TARGET:-target/clean}" CARGO_TERM_PROGRESS_WHEN=never
tgt=$(mkdir -p "$CARGO_TARGET_DIR"; cd "$CARGO_TARGET_DIR"; pwd)
export RUSTFLAGS="--remap-path-prefix=$ws=ws --remap-path-prefix=$proj=chronosort --remap-path-prefix=$(cygpath -w "$tgt")=target"
export CFLAGS="-ffile-prefix-map=$(cygpath -m "$ws")=ws -ffile-prefix-map=$ws=ws"; export CXXFLAGS="$CFLAGS"
cargo build --locked --release -p chronosort-native -p chronosort
words=$(printf '%s\n' "$(basename "$(cygpath -u "$ws")")" "$(basename "$(cygpath -u "$USERPROFILE")")" "$COMPUTERNAME" | /usr/bin/awk 'length>4')
# First a try with text that has them: a check that finds nothing there is no check.
[ "$(printf 'x\0%s\\y' "$ws" | $grep -a -c -i -F "$words")" = 1 ] || { echo "The check for private words does not work"; exit 1; }
for f in "$tgt"/release/{ChronoSortNative,chronosort-cli}.exe; do
  n=$($grep -a -c -i -F "$words" "$f" || true)
  [ "$n" = 0 ] || { echo "PRIVATE WORD in $f ($n)"; $grep -a -o -i -E ".{0,40}($(echo "$words" | /usr/bin/paste -sd'|')).{0,60}" "$f" | head -3; exit 1; }
  bad=$(objdump -p "$f" | $grep "DLL Name" | $grep -i -E 'vcruntime|msvcp|libgcc|libstdc|pthread' || true)
  [ -z "$bad" ] || { echo "DLL that may be missing in $f:$bad"; exit 1; }
  ls -la "$f"
done
echo "RELEASE BUILD OK"
