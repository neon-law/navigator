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
if [ "$mode" = --shared ]; then
  exec flock --shared "$lock" "$rustc" "$@"
fi

if [ -n "${RUSTC_HEAVY_PEER_LOCK:-}" ]; then
  exec 8>"$RUSTC_HEAVY_PEER_LOCK"
  flock --exclusive 8
fi
exec 9>"$lock"
flock --exclusive 9

# A heavy crate reports its peak resident memory (VmHWM) and fails the build
# above RUSTC_HEAVY_MEMORY_BUDGET_MB (default 24576, set empty to disable), so
# growth shows up as a number in the log before it OOM-kills the 32 GB
# baseline runner (AGENTS.md, "Build within the baseline").
# Every ten seconds it also logs its own and the machine's memory, so a run
# the kernel kills still shows where memory went. RUSTC_HEAVY_TIME_PASSES=1
# adds rustc's per-pass time and memory (`-Z time-passes`).
if [ -n "${RUSTC_HEAVY_TIME_PASSES:-}" ]; then
  RUSTC_BOOTSTRAP=1 "$rustc" "$@" -Ztime-passes -Ztime-passes-format=text &
else
  "$rustc" "$@" &
fi
pid=$!
peak_kb=0
ticks=0
kb() { sed -n "s/^$1:[[:space:]]*\([0-9]*\) kB$/\1/p" "$2" 2>/dev/null || true; }
while kill -0 "$pid" 2>/dev/null; do
  hwm=$(kb VmHWM "/proc/$pid/status")
  if [ -n "$hwm" ] && [ "$hwm" -gt "$peak_kb" ]; then peak_kb=$hwm; fi
  ticks=$((ticks + 1))
  if [ $((ticks % 10)) -eq 0 ] && [ -n "$hwm" ]; then
    echo "rustc-heavy-lock: $crate at ${ticks}s uses $(($(kb VmRSS "/proc/$pid/status") / 1024)) MB; machine has $(($(kb MemAvailable /proc/meminfo) / 1024)) MB available" >&2
  fi
  sleep 1
done
status=0
wait "$pid" || status=$?
[ "$peak_kb" -gt 0 ] || exit "$status"

peak_mb=$((peak_kb / 1024))
budget_mb=${RUSTC_HEAVY_MEMORY_BUDGET_MB-24576}
echo "rustc-heavy-lock: $crate peaked at ${peak_mb} MB${budget_mb:+ (budget ${budget_mb} MB)}" >&2
if [ "$status" -eq 0 ] && [ -n "$budget_mb" ] && [ "$peak_mb" -gt "$budget_mb" ]; then
  echo "rustc-heavy-lock: $crate exceeded the ${budget_mb} MB budget; reduce its peak rather than enlarge the runner" >&2
  exit 1
fi
exit "$status"
