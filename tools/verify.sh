#!/bin/sh
# The receipt every commit quotes: the whole workspace's tests under three
# feature combos, the benches built, rustdoc over the full surface with a
# warning refused, the agree bins over the corpora, the Nix digest and the
# pins. What it prints is the receipt's shape — per combo, cargo-nextest's
# Summary and the doctest count; then the doc, the agree counts, the digest
# and the pins — and its exit status is the verdict: 0 when every step
# passed, 1 when any failed, the step's own words printed where it failed.
# A status printed and dropped is no receipt: before, no step's failure
# reached the exit, and a pins mismatch — which `pins.py` answers with 1 —
# read "as pinned" beside an exit 0.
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
# carry them: they are read from the working tree; each bin's count is
# held to what the corpora hold). Where nextest or sccache is missing the
# script says so and stops.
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
# Every step sets `failed` where it fails; the last line exits with it.
failed=0
rsync -a --delete --itemize-changes --exclude /target --exclude /.git --exclude /.delta --exclude /.claude/worktrees --exclude /tools/plan-lab/corpora --exclude /tools/fuzz/target --exclude /tools/refusals/target "$R/" "$V/" > "$S/rsync.out" 2>&1 || { failed=1; echo "rsync exit=$?:"; cat "$S/rsync.out"; }
awk '$1 ~ /^>f/ {print substr($0, index($0, $2))}' "$S/rsync.out" > "$S/changed"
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
    true
  } > "$log" 2>&1
  # The combo's verdict for the parent, where `wait`'s cannot reach it.
  c=0; [ $code -ne 0 ] && c=1; [ $dcode -ne 0 ] && c=1; echo $c > "$log.code"
}
combo "" "$TD" "$S/combo-default.log" & p1=$!
combo "--all-features" "$TA" "$S/combo-all.log" & p2=$!
combo "--no-default-features" "$TN" "$S/combo-nodefault.log" & p3=$!
wait $p1 $p2 $p3
cat "$S/combo-default.log" "$S/combo-all.log" "$S/combo-nodefault.log"
for c in default all nodefault; do [ "$(cat "$S/combo-$c.log.code" 2>/dev/null)" = 0 ] || failed=1; done
lap "combos (parallel)"

export CARGO_TARGET_DIR="$TD"
RUSTFLAGS="-D warnings" cargo check --workspace --all-targets > "$S/check-default.log" 2>&1; c=$?
echo "check default warnings exit=$c"; [ $c -ne 0 ] && { tail -30 "$S/check-default.log"; failed=1; }
export CARGO_TARGET_DIR="$TA"
RUSTFLAGS="-D warnings" cargo check --workspace --all-features --all-targets > "$S/check-all.log" 2>&1; c=$?
echo "check all-features warnings exit=$c"; [ $c -ne 0 ] && { tail -30 "$S/check-all.log"; failed=1; }
export CARGO_TARGET_DIR="$TN"
RUSTFLAGS="-D warnings" cargo check --workspace --no-default-features --exclude parso-plan-lab --all-targets > "$S/check-nodefault.log" 2>&1; c=$?
echo "check no-default-features warnings exit=$c"; [ $c -ne 0 ] && { tail -30 "$S/check-nodefault.log"; failed=1; }
export CARGO_TARGET_DIR="$TA"
lap check
LIBRARY_PATH=${LIBRARY_PATH:-} cargo bench --no-run --workspace --all-features > "$S/bench.log" 2>&1; r=$?
echo "bench exit=$r"; [ $r -ne 0 ] && { tail -30 "$S/bench.log"; failed=1; }; lap bench
cargo check --manifest-path tools/fuzz/Cargo.toml > "$S/fuzz.log" 2>&1; fz=$?
echo "fuzz check exit=$fz"; [ $fz -ne 0 ] && { tail -30 "$S/fuzz.log"; failed=1; }
# rustdoc over every feature: an intra-doc link to a module a rename moved
# is a `cargo check` cannot see and nothing else here reads (H6c left five).
doc=$(RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features 2>&1); d=$?
echo "doc exit=$d"; [ $d -ne 0 ] && { echo "$doc" | grep -aE '^(error|warning)' -A3 | head -30; failed=1; }; lap doc
C=$R/tools/plan-lab/corpora
# Each bin run on its own, its cargo status and its count kept for the
# parent: a pipeline's status is its last command's, and a count of 0
# was a pass.
agree() {
  cargo run --release -p parso-plan-lab --bin "$1" -- "$C" $2 > "$S/agree-$1.out" 2> "$S/agree-$1.err"; r=$?
  n=$(grep -c "$3" "$S/agree-$1.out")
  { echo "$r" > "$S/agree-$1.code"; echo "$n" > "$S/agree-$1.txt"; echo "$4" > "$S/agree-$1.want"; }
}
agree jsonagree "" "reads the same" 9 & a1=$!
agree xmlagree "" "same as quick-xml, streaming same, grammar same" 8 & a2=$!
agree der 1 "certificates.der" 8 & a3=$!
agree protobuf 1 "\.pb " 12 & a4=$!
agree http 1 "head\|httparse\|scan" 9 & a5=$!
wait $a1 $a2 $a3 $a4 $a5
for b in jsonagree xmlagree der protobuf http; do
  printf '%s %s/%s\n' "$b" "$(cat "$S/agree-$b.txt")" "$(cat "$S/agree-$b.want")"
  [ "$(cat "$S/agree-$b.code" 2>/dev/null)" = 0 ] || { failed=1; echo "agree $b: the bin failed:"; tail -5 "$S/agree-$b.err"; }
  [ "$(cat "$S/agree-$b.txt" 2>/dev/null)" = "$(cat "$S/agree-$b.want")" ] || { failed=1; echo "agree $b: $(cat "$S/agree-$b.txt") rows, $(cat "$S/agree-$b.want") held"; }
done
export CARGO_TARGET_DIR="$TD"
cargo test --release -p parso-macros --lib nix_expands -- --ignored > "$S/nix.out" 2>&1; r=$?
line=$(grep "^test result" "$S/nix.out" | awk '{print "nix digest: "$4" passed "$6" failed"}'); echo "${line:-nix digest: no result line}"
{ [ $r -eq 0 ] && [ "$line" = "nix digest: 1 passed 0 failed" ]; } || failed=1
cargo test --release -p parso-keyed-derive -- --ignored > "$S/keyed-digest.out" 2>&1; r=$?
kline=$(grep "^test result" "$S/keyed-digest.out" | awk '{print $4" passed "$6" failed"}'); echo "keyed-derive digest: ${kline:-no result line} (exit=$r)"
{ [ $r -eq 0 ] && ! echo "$kline" | grep -q "^0 passed" && echo "$kline" | grep -q " 0 failed$"; } || { tail -15 "$S/keyed-digest.out"; failed=1; }
cargo test --release -p parso-json-derive -- --ignored > "$S/json-digest.out" 2>&1; r=$?
jline=$(grep "^test result" "$S/json-digest.out" | awk '{print $4" passed "$6" failed"}'); echo "json-derive digest: ${jline:-no result line} (exit=$r)"
{ [ $r -eq 0 ] && ! echo "$jline" | grep -q "^0 passed" && echo "$jline" | grep -q " 0 failed$"; } || { tail -15 "$S/json-digest.out"; failed=1; }
cargo test --manifest-path tools/refusals/outer/Cargo.toml > "$S/outer.out" 2>&1; r=$?
echo "outer test exit=$r"; [ $r -ne 0 ] && { tail -15 "$S/outer.out"; failed=1; }
cargo run --manifest-path tools/refusals/outer/Cargo.toml --example dstamp > "$S/outer-ex.out" 2>&1; r=$?
echo "outer example exit=$r"; [ $r -ne 0 ] && { tail -15 "$S/outer-ex.out"; failed=1; }
lap agree+digest
python3 tools/plan-lab/pins.py spans || failed=1
python3 tools/plan-lab/pins.py builds || failed=1
lap pins
FORMAL_HOME="${PARSO_FORMAL_HOME:-$R/target/formal}"
if [ -d "$FORMAL_HOME" ]; then
  ./tools/formal/check.sh > "$S/formal.log" 2>&1; fm=$?
  echo "formal check exit=$fm"; [ $fm -ne 0 ] && { tail -30 "$S/formal.log"; failed=1; }
  lap formal
else
  echo "formal check skipped (no $FORMAL_HOME)"
fi
[ $failed -eq 0 ] && echo "verify: green" || echo "verify: FAILED"
exit $failed
