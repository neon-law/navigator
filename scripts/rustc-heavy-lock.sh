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

exec flock "$mode" "${RUSTC_HEAVY_LOCK:-${TMPDIR:-/tmp}/rustc-heavy.lock}" "$rustc" "$@"
