#!/bin/sh
# The receipt every commit quotes: the whole workspace's tests under three
# feature combos, the benches built, the agree bins over the corpora, the
# Nix digest and the pins. What it prints is the receipt's shape — per
# combo, cargo-nextest's Summary and the doctest count; then the agree
# counts, the digest and the pins.
#
#   tools/verify.sh [SCRATCH_DIR]
#
# The run is on a copy of the working tree (SCRATCH_DIR, default
# $TMPDIR/parso-verify), so the tree can be edited meanwhile. Three things
# make it faster than three `cargo test`s and a `cargo run` in a row:
#
#   sccache       one shared compile cache (RUSTC_WRAPPER), so the three
#                 combos' duplicated dependency builds and every worktree's
#                 cold build hit it; SCCACHE_DIR and SCCACHE_CACHE_SIZE are
#                 the cache's own, respected where set.
#   parallel      the three feature combos run at once, each in its own
#                 target dir (cargo locks a target dir for its build, so a
#                 shared one forced them serial); each dir bootstraps once
#                 from a copy-on-write clone of the first and stays warm.
#   cargo-nextest the test run, a test a process and run in parallel; the
#                 doctests stay with `cargo test --doc`, which nextest does
#                 not run. A test that fails on load and passes on retry
#                 is a flake (nextest's own word for it), retried twice.
#
# Requirements: cargo-nextest, sccache and rsync on PATH; the corpora under
# tools/plan-lab/corpora (the agree bins need them, and the copy does not
# carry them: they are read from the working tree). Where nextest or
# sccache is missing the script says so and stops.
for tool in cargo-nextest sccache rsync; do
  command -v "$tool" >/dev/null 2>&1 || { echo "verify: $tool is not on PATH" >&2; exit 2; }
done

R=$(cd "$(dirname "$0")/.." && pwd)
S=${1:-${TMPDIR:-/tmp}/parso-verify}
V=$S/tree
TD=$S/target-default; TA=$S/target-all; TN=$S/target-nodefault
export RUSTC_WRAPPER=$(command -v sccache)
export SCCACHE_CACHE_SIZE=${SCCACHE_CACHE_SIZE:-32G}
export SCCACHE_DIR=${SCCACHE_DIR:-$S/sccache}
mkdir -p "$V"
rsync -a --delete --itemize-changes --exclude /target --exclude /.git --exclude /.claude/worktrees --exclude /tools/plan-lab/corpora "$R/" "$V/" | awk '$1 ~ /^>f/ {print substr($0, index($0, $2))}' > "$S/changed"
cd "$V" || exit 1
t0=$(date +%s); lap() { t1=$(date +%s); echo "time $1 $((t1-t0))s"; t0=$t1; }
tr '\n' '\0' < "$S/changed" | xargs -0 touch 2>/dev/null
for D in "$TD" "$TA" "$TN"; do
  [ -d "$D" ] && continue
  if [ -d "$S/target" ]; then cp -Rc "$S/target" "$D" 2>/dev/null || cp -R "$S/target" "$D"; else mkdir -p "$D"; fi
done

combo() {
  f="$1"; d="$2"; log="$3"; s=$(date +%s)
  export CARGO_TARGET_DIR="$d"
  nx=$(cargo nextest run --release --workspace $f --retries 2 --no-fail-fast 2>&1); code=$?
  doc=$(cargo test --release --workspace --doc $f 2>&1); dcode=$?
  e=$(date +%s)
  {
    echo "combo[$f] nextest exit=$code $(echo "$nx" | grep -E '[0-9]+ tests run' | tail -1)"
    echo "combo[$f] doctests exit=$dcode $(echo "$doc" | grep '^test result' | awk '{p+=$4; fl+=$6} END {print p" passed "fl" failed"}') in $(echo "$doc" | grep -c '^test result') suites"
    echo "time combo[$f] $((e-s))s wall"
    [ $code -ne 0 ] && echo "$nx" | grep -aE '^FAIL|panicked|^error' -A4 | head -40
    [ $dcode -ne 0 ] && echo "$doc" | grep -aE 'FAILED|panicked|^error' -A6 | head -40
  } > "$log" 2>&1
}
combo "" "$TD" "$S/combo-default.log" & p1=$!
combo "--all-features" "$TA" "$S/combo-all.log" & p2=$!
combo "--no-default-features" "$TN" "$S/combo-nodefault.log" & p3=$!
wait $p1 $p2 $p3
cat "$S/combo-default.log" "$S/combo-all.log" "$S/combo-nodefault.log"
lap "combos (parallel)"

export CARGO_TARGET_DIR="$TA"
LIBRARY_PATH=${LIBRARY_PATH:-/opt/zerobrew/lib} cargo bench --no-run --workspace --all-features >/dev/null 2>&1; echo "bench exit=$?"; lap bench
C=$R/tools/plan-lab/corpora
agree() { cargo run --release -p parso-plan-lab --bin "$1" -- "$C" $2 2>"$S/agree-$1.err" | grep -c "$3"; }
agree jsonagree "" "reads the same" > "$S/ag-json.txt" & a1=$!
agree xmlagree "" "same as quick-xml, streaming same, grammar same" > "$S/ag-xml.txt" & a2=$!
agree der 1 "certificates.der" > "$S/ag-der.txt" & a3=$!
agree protobuf 1 "\.pb " > "$S/ag-proto.txt" & a4=$!
agree http 1 "head\|httparse\|scan" > "$S/ag-http.txt" & a5=$!
wait $a1 $a2 $a3 $a4 $a5
cat "$S/ag-json.txt" "$S/ag-xml.txt" "$S/ag-der.txt" "$S/ag-proto.txt" "$S/ag-http.txt"
export CARGO_TARGET_DIR="$TD"
cargo test --release -p parso-macros --lib nix_expands -- --ignored 2>&1 | grep "^test result" | awk '{print "nix digest: "$4" passed "$6" failed"}'
lap agree+digest
python3 tools/plan-lab/pins.py spans
python3 tools/plan-lab/pins.py builds
lap pins
