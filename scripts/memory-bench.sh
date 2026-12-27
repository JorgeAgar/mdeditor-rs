#!/usr/bin/env bash
# Linux with systemd and cgroup v2. Each run opens a separate window.
# Usage: scripts/memory-bench.sh OLD_BIN NEW_BIN [FILE]
# RUNS=5 SETTLE=2 scripts/memory-bench.sh old new docs/architecture.md
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

[[ $# == 2 || $# == 3 ]] || die "usage: $0 OLD_BIN NEW_BIN [FILE]"
file=${3:-$MDVIEW_ROOT/examples/demo.md}
runs=${RUNS:-5}
[[ $runs =~ ^[1-9][0-9]*$ && -f $file ]] || die "expected a positive run count and an existing document"
[[ -f /sys/fs/cgroup/cgroup.controllers ]] || die "requires Linux cgroup v2"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

sample() (
    # A scope runs the binary in place, charging its driver allocations
    # separately from this script. Check that exec succeeded before sampling.
    local bin=$1 pid proc group
    MDVIEW_TRACE_STARTUP=1 systemd-run --user --scope --quiet -- "$bin" -n "$file" 2>"$tmp/log" &
    pid=$!
    trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
    proc=/proc/$pid
    sleep "${SETTLE:-1}"
    if ! [[ $proc/exe -ef $bin ]] || ! grep -q '^first frame:' "$tmp/log"; then
        cat "$tmp/log" >&2
        die "no frame from $bin before sampling (try a larger SETTLE)"
    fi
    group=/sys/fs/cgroup$(sed -n 's/^0:://p' "$proc/cgroup")
    awk '/^Rss:/ {rss=$2} /^Pss:/ {pss=$2} /^anon / {anon=$2}
         /^shmem / {shmem=$2} FILENAME ~ /memory.current$/ {
             print rss, pss, anon/1024, shmem/1024, $1/1024
         }' "$proc/smaps_rollup" "$group/memory.stat" "$group/memory.current"
)

old=$(realpath "$1")
new=$(realpath "$2")
# Warm up both binaries, keeping the measured runs separate.
sample "$old" >/dev/null
sample "$new" >/dev/null
for ((i=0; i<runs; i++)); do
    if ((i % 2)); then
        sample "$new" >>"$tmp/new"
        sample "$old" >>"$tmp/old"
    else
        sample "$old" >>"$tmp/old"
        sample "$new" >>"$tmp/new"
    fi
done
echo "Median KiB over $runs runs of $file (columns overlap)"
printf '%-6s %10s %10s %10s %10s %10s\n' build RSS PSS anon shmem cgroup
for build in old new; do
    printf '%-6s' "$build"
    for col in 1 2 3 4 5; do
        cut -d' ' -f"$col" "$tmp/$build" | sort -n |
            awk '{v[NR]=$1} END {printf " %10.0f", (v[int((NR+1)/2)]+v[int((NR+2)/2)])/2}'
    done
    echo
done
