#!/bin/sh
# RUSTC_WRAPPER that keeps Cargo's full parallelism without its memory peak.
#
# Peak compiler memory comes from a few crates, not from the job count:
# `portal` OOM-killed the 32 GB runner with only two jobs (release run
# 48753093195) and SIGKILLed rustc on a 7 GB macOS runner, and the final
# binaries' release link is the other spike. The hundreds of other crates are
# small. So every rustc takes a shared lock, and a heavy crate takes the same
# lock exclusively: it waits until the crates in flight finish, compiles alone,
# and the rest run at `-j$(nproc)` around it. Without this, the only lever was
# `CARGO_BUILD_JOBS=1`, which serialized all of them.
#
# RUSTC_HEAVY_CRATES lists the heavy library crates (space separated); every
# binary except build scripts counts as heavy. RUSTC_HEAVY_LOCK names the lock
# file, which every Cargo process on the machine must share. Needs util-linux
# `flock`, so it is Linux-only.
#
# RUSTC_HEAVY_PEER_LOCK, when set, names a second lock that a heavy crate takes
# exclusively before the first. A parallel job whose memory peak is not a rustc
# (the wasm bundle's wasm-bindgen and wasm-opt) holds it shared for its whole
# run, so a heavy crate waits for that job to finish: the rustc lock alone let
# `portal` start while wasm-opt still ran, and the two peaks OOM-killed rustc
# (release run 50466310617). Taking the peer lock first means a heavy crate
# never holds the rustc lock while it waits.
set -eu

rustc=$1
shift

crate=
binary=
previous=
for argument in "$@"; do
  case $previous in
    --crate-name) crate=$argument ;;
    --crate-type) [ "$argument" = bin ] && binary=yes ;;
  esac
  previous=$argument
done

mode=--shared
case " ${RUSTC_HEAVY_CRATES:-portal} " in
  *" $crate "*) mode=--exclusive ;;
esac
case $crate in
  build_script_*) ;;
  *) [ -n "$binary" ] && mode=--exclusive ;;
esac

lock=${RUSTC_HEAVY_LOCK:-${TMPDIR:-/tmp}/rustc-heavy.lock}
if [ "$mode" = --exclusive ] && [ -n "${RUSTC_HEAVY_PEER_LOCK:-}" ]; then
  exec flock --exclusive "$RUSTC_HEAVY_PEER_LOCK" flock --exclusive "$lock" "$rustc" "$@"
fi
exec flock "$mode" "$lock" "$rustc" "$@"
