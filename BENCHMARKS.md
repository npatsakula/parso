# parso benchmarks — settled record

Quiet machine (load < 1), `--sample-size 50`, criterion, mimalloc.
Commands (workspace root): `cargo bench --bench lex`, `--bench parse`,
`--bench dsl --features macros` in `parso`; `cargo bench -p parso-json
--bench json` in the `parso-json` member (the `serde` feature is now
`json`, the old name aliases it).
Recorded 2026-10-29. Numbers are ±3% unless noted; treat any rerun
with bounds >5% off the mean as machine noise and discard it.

## Lexer (`lex`, 60 KB doc, 15 token regexes)

| engine | throughput |
|---|---|
| `lexer!` delimited strings (`dsl/strs/emitted`) | **4.06 GiB/s** |
| `lexer!` emitted codegen (`dsl/emitted`) | **959 MiB/s** (inline const fallback) |
| byte tables (merged automaton + SWAR runs) | **528 MiB/s** |
| char engine (merged, streaming) | 78 MiB/s |
| derivative reference | 1.05 MiB/s |

Emitted codegen is 1.71× the tables: static dispatch, bool-table run
scans, no state machine. The runtime *group interpreter* between them
was tried and reverted — 2.2× slower than the tables, because it sat
in front of the automaton's SWAR run skipping (measured 235 vs 515).

## Parser (`parse`, doc grammar, 40 k-token chains)

| engine | throughput |
|---|---|
| LR(1) promoted | **24.6 M tok/s** (flat to 40 k) |
| span-forest (reference) | 3.2 K tok/s |

## JSON (`json`, ~1 MB doc)

| target | parso | serde_json | gap |
|---|---|---|---|
| typed parse | 2.39 ms / **385 MiB/s** | 1.65 ms / ~557 MiB/s | **1.45×** |
| typed reader (`read_entries`) | **1.49 ms / 617 MiB/s** | 1.65 ms | **0.90× — faster than serde_json** |
| typed to_string | 1.37 ms / **~670 MiB/s** | 0.77 ms | **1.79× — the serde-path floor** |
| `Value` parse | 4.35 ms / 210 MiB/s | 3.28 ms / 280 MiB/s | **1.33×** |
| small doc | 243 ns | ~194 ns | **1.29×** |

The streaming path lexes through the structural index since the
simdjson round: one validating pass producing `(start, end)` pairs
(8 B/token vs 24), kinds derived from the first byte through a
256-entry table, spans built only where text is consumed. The
`json/stages/structural` line is the emitted pass itself, published
as `parso::json::scan_structural`.

The native experiment (`.cargo/config.toml`, `target-cpu=native` —
libraries can't force flags on consumers, so this is both the
measurement harness and the documentation of what an opting-in
consumer gets): baseline native alone gives typed −2.7% and the scan
pass −9%. The avx2-gated body skip (`cfg(target_feature = "avx2")`)
emits a fixed-trip branchless mask accumulation — `mask |= (cond as
u32) << k` over 32-byte slices with `trailing_zeros` landing on the
first needle — which beats the portable u64 SWAR by another 3.6% on
the scan (522 vs 541 µs) and brings typed to 2.39 ms. Both engines
moved under native — serde_json −1% to 1.65 ms — so the gap is 1.45×,
measured against a fresh denominator, not 1.43×. The
honest ceiling of the approach: LLVM scalarizes find-first loops
outside its idiom recognizer — zero `vpcmpeqb` in the binary — so
friendly code plus native flags captures the branchless-scalar win
but not the vector leap; explicit SIMD was then measured and refused —
see below — and the `if`-shaped mask build
measured 2× *slower* than SWAR when unvectorized, which is why the
portable path stays SWAR and the mask form is avx2-gated. A nums
"regression" under native (89 → 102 µs) re-measured as drift.

`fearless_simd` itself was then wired end-to-end (opt-in feature
threaded through facade and core, the scan generic over the backend
with one dispatch per document, genuinely vectorized — 142
`vpcmpeqb` in the binary) and **measured a loss**: 591 µs against
519 for the branchless-scalar emission on the json document, quiet
machine, back-to-back, and a wash on the long-string corpus —
vectorizing the string-body skip inside a branchy token loop attacks
a component worth ~10% of the pass while the generic-backend
codegen gives the rest back. Rejected and reverted per the bar set
before the experiment. The door to vectors is not per-token loops
but the branch-free reformulation: classify every byte into
bitmasks with no early exit anywhere (the one shape autovec takes),
derive string spans from quote parity alone (the close is where
parity returns to zero — no per-byte needle scan at all), compact
once per token, and scan only number/keyword extents at compaction.
That design was then prototyped by hand and **measured too**:
branch-free table classify + parity walk (`json/stages/structural-masks`)
runs the document at **890 µs against 519** for the single-pass
emission — the second pass over the bytes, the scratch array, and the
classify loop cost far more than the dispatch branches they remove
(the per-needle arithmetic said so: the token dispatch is 13 needles +
a digit range, and a table load per byte beats 13 compares per byte in
every scalar form). The branch-avoidance question closes with three
numbers — scalar mask-compact 890, fearless_simd body skip 591,
branchless-scalar single pass **519, the champion** — and the scan
line with it: what remains of typed parse lives in serde's visitor
dispatch (the `parser!` rung) and the target type's allocations, not
in scanning.

The `parser!` rung's prototype then landed: `parso::json::read_entries`
reads the bench record straight off the structural index with no serde
machinery — fields dispatched on first byte and quoted length, values
parsed in place (short digit runs without `str::parse`, strings
borrowed when escape-free), unknown fields skipped by depth-walking
the index, duplicate fields rejected to match derive semantics. **1.49
ms — 38% under the serde path and 11% faster than serde_json**, the
first parso path to beat the oracle. The remaining productization is
macro-generating readers like it from a type and grammar: borrowed-vs-
owned string policy, the field-type vocabulary (Options, nested
records, enums), and the error contract are the design questions; the
number that justifies them is measured.

The structural template is now in the `lexer!` macro itself, emitted
as code: any grammar whose tokens are all literal/delimited/staged/
run shapes with pairwise-disjoint first bytes gets a `structural` scan
with constant match arms — classes as compressed `matches!` ranges,
literals as byte strings, no descriptor, no interpretation — plus
`STRUCTURAL_KIND` and `kind_at`, differentially pinned against its own
`lex` (spans, kinds, verdicts, error offsets —
`structural_scan_matches_lex`). A descriptor engine was measured on
the way (compiled byte tables, three profiler rounds: reference
scanners 8× slow per number, whole-slice literal compares becoming
memcmp calls at 18% of typed parse, `ws.contains` becoming memchr at
7%) and still carried a ~0.7 ms interpretation tax on json — the
inline-const-fallback treatment (emit the loop as code) deleted it:
`dsl/nums/structural` went 155 → **56.9 µs, 1.58× faster than emitted
`lex`** on the all-numbers document that was the template's worst
case, and json's streaming path now runs its own macro-emitted scan
(the hand-specialized copy deleted). The scan then took three more
profile rounds of its own: the Delimited body skip got the SWAR chunk
treatment (`__PARSO_HAS_ZERO` at 1.3% of the pass), `starts_with`
checks compiled to libc calls again — 5% of the scan — and became
inline compare chains, and the `/4` output reserve under-reserved
json by 8k tokens, one 2 MB growth copy per document inside a 24%
`push_mut` share; `/3` reserves it. Typed parse lands at 2.48 ms /
1.49×, the emitted scan pass at 597 µs (strictly more work than the
470 µs positions-only prototype: ends computed, 8 B pairs vs 4 B).

The JSON lexer is generated by `lexer!` at parso's own compile time
(the module lives in the facade, where the macro is reachable) —
strings through the Delimited template, keywords/punctuation through
literal groups, numbers through the table fallback per the staged
verdict — and pinned byte-for-byte against the runtime engine.

`Value` adds ~+5 ms over typed for both engines (BTreeMap-per-object
tree) — benchmarking through `Value` mostly benchmarks `Value`.

## Where the gaps live (measured, gperftools via `--profile-time`)

Anatomy of the 2.84 ms typed parse — 1,510 samples, `pprof` flat/cum,
shares of total:

| bucket | ms | note |
|---|---|---|
| emitted scan loop (`jsontok::lex` flat) | 0.60 | serialized `T[state*256 + byte]` chain, ~4 cycles/byte on non-string bytes |
| token Vec materialization | 0.30 | 270k × 24 B of stores; growth copies are warm-L3 and cheap (see reserve row below) |
| serde visitor frames | ~0.45 | `deserialize_any` / `VecVisitor` / `visit_map` flats |
| our Stream protocol | ~0.40 | `peek` / `expect_kind` / `next_key_seed` per token |
| strings (keys + values, unescape checks, field eq) | ~0.25 | keys pay `contains('\\')` 50k× on backslash-free text |
| numbers (`.any()` scan + `str::parse` re-scan) | 0.18 | the fused-values rung is worth less than the 0.3 estimate |
| allocs + misc | ~0.5 | tags `Vec<String>`, names, memchr |

The emitted scanner standalone: ≈0.86 ms / ~1.0 GiB/s (`json/stages/scan`,
same-session A/B). A handwritten structural-index prototype — one pass,
positions instead of token structs, simdjson's architecture in scalar
safe Rust (`json/stages/structural`) — runs the same document at
**0.47 ms / 1.87 GiB/s, 1.84× the emitted scanner**, before any SIMD:
the template build is greenlit, with `fearless_simd` (opt-in feature)
as the chunk-classification escalation. serde_json pays neither the scan
serialization nor the materialization — no token structs exist — and
that is the gap. Strings already run simdjson's string trick in scalar
SWAR at 4 GiB/s; what remains is their stage-1 architecture: classify
chunks branch-free → mask → compact to positions, numbers as lazy
class-runs, positions instead of token structs. That structural-index
template — emittable whenever shape analysis says the grammar is short
first-byte-disjoint literals plus runs, which covers JSON and most
practical lexers — is the named next rung. Tuning the automaton cannot
remove a load→address dependency chain; replacing the walk can.

- **Serialize 1.79×, at the serde-path floor** (profiled): floats
  ~21% (core's Grisu via `to_string` — the std-only shortest-
  round-trip; serde_json has ryu, a dependency we don't take),
  serde's `Serialize` dispatch ~30%, string writing ~30% (the bench
  document's strings are 3–8 bytes — per-string overhead, not
  per-byte, so the SWAR escape rewrite that landed for long-string
  documents measures flat here; the runs lesson's fourth
  appearance). Crossing the floor means the hand-shaped writer the
  `parser!` decision declined; the `read_entries` analog would
  serialize at reader-class speed.

## The serialize emission round

Floats serialize through `to_string` (the same shortest-round-trip
algorithm as `{}`, without the fmt machinery or the intermediate
String) and escaping is run-copying — one memcpy per escape-free run
instead of a push per char: typed to_string 1.49 → 1.36 ms. The ':'
consume fused into the key accessor measured as noise on the bench
document (~20k pairs, one peek-and-bump each); kept as a
simplification, not credited as a win.

## The inline const fallback

When the merged automaton fits the state cap, `lexer!` inlines its
tables as consts and the runtime engine is never built — the fallback
category is deleted, not optimized. Number-heavy documents went from
losing to the tables (505 vs 686) to beating them (942 vs 693 MiB/s).

## Negative results worth remembering

| experiment | measured | verdict |
|---|---|---|
| staged number emission (code) | 508 vs 640 MiB/s tables | gated out of planning: the automaton's compact walk beats branchy trial-and-commit on the short runs numbers are made of; recognition + reference scan kept dormant for a smarter emission (SWAR contiguous-range runs) |
| number-heavy grammars through `lexer!` | 505 emitted vs 686 pure tables | known gap: numbers pay the per-token fallback; mixed grammars unaffected (identifiers/strings dominate and emit) |

| experiment | measured | verdict |
|---|---|---|
| class runs in the automaton (ranges form) | json scan −8%, dsl −3%, strs −5% — but nums **+35%** emitted, **+90%** tables | reverted to needles-only after four designs (chunk-first, probe-then-chunk, unrolled scalar walk): a run state's engagement overhead beats the walk savings on the 1–2 digit runs real documents are full of, long runs win, and no compile-time signal separates the two — number extents belong to the structural index, not automaton run skipping; the retained sibling win is the run-state suffix renumbering with a register-compare gate (json scan −6.5% same-session) and manually inlined needle paths (tables +46% codegen loss fixed) |
| span-materializing cursor over the structural index | 2.69 → 4.07 ms | the first cut converted every peeked token to a full `Spanned` and matched first bytes through a byte-range `match` that compiled to a comparison chain — kind lookup alone measured 11% of the parse; fixed in place by the 256-entry kind table and a cursor that consumes positions natively (`peek_kind` for control flow, spans built only where text is consumed), landing at 2.58 ms |
| fused walk (no index, tokens on demand) | 2.57 → 3.01 ms | the second attempt at deleting the index, with the scanner emitted as inline code this time — still loses: an indexed peek is one load, any on-demand token costs a ws-skip plus a kind lookup plus an extent scan at every decision point, and interleaving scanner branches with the serde walk thrashes the branch locality the tight batch pass had; the index is the right data structure, its ~0.2 ms materialization buys a one-load peek — question closed by two measurements |
| reference scanners behind the structural descriptor | nums 702 µs; json typed 4.97 ms | the first descriptor engine reused `scan_staged`/`scan_delimited` whose class tests are linear `contains` searches — 8× slower per number; fixed by compiling every arm to byte tables, literal compare as a byte loop (a whole-slice `==` becomes a memcmp call per token: 18% of typed parse), a ws table (a `contains` compiled to memchr: 7%), and single-table kind lookup (double variant dispatch: 6.5%); residual descriptor interpretation tax ~0.7 ms on json → the facade keeps its specialized scan |
| arena AST | — | avoided: streaming removed its materialization case, depth limits cover drop safety |
| lazy span cursor | 4.0 → 5.9 ms | reverted: batched scanning beats interleaved |
| exact size hints (runtime engine) | +8% slower | reverted: geometric Vec growth already amortizes |
| token-vec reserve len/8 → len/4 (emitted) | −1.7% json scan, −4.5% dsl | kept — but note the flat samples priced the realloc-memcpy bucket at 0.19 ms while the fix bought tens of µs: growth copies are warm-L3; flat-sample share is not wall-clock share, the same-session A/B arbitrates |
| packed accept-in-transition | −11% / −40% | reverted: mask on the load→address critical path |
| runtime group interpreter | 515 → 235 MiB/s | reverted: in front of SWAR |

## The error round (2026-10-30)

Errors learned expected sets — `LexError` carries `expected` (a 256-bit
`ByteSet`) and `found`, `Lr::parse` returns position + the exact
action-row, the emitted scanners bake their sets as constants, and the
facade renders one house format across lex/parse/walk. The performance
story is that there is almost none, by construction:

- **All computation is cold.** `stuck_error` runs only after a scan
  already failed (a bounded rescan + a 256-entry row walk, filtered by
  an acceptance-reachability BFS over the dead automaton); the LR row
  scan runs once per failed parse. No happy-path line changed.
- **The one hot-path risk was `Result` width** — `LexError` 8 → 56
  bytes, `Result` 32 → 64. Measured: wash. The scan/structural groups
  wobble ±5–9% *between identical-code runs* on this machine today
  (three consecutive reruns of the same binary bracketed every "delta"
  the change appeared to show), so no line moved outside the band; the
  `Box<ByteSet>` fallback stays in the notes, unneeded.
- **The LR loop is order-sensitive.** The first cut of the error
  channel loaded the parser state before token classification, keeping
  it live across the classify call: `parser/lr` +10.9%, 40k tokens
  +6.7% — a spill per token, ~3.5 ns × 40 k. Restoring the original
  order (the cold no-column path loads state itself) measured **−9%**
  against the pre-change baseline: 9.07 → 8.13 µs, 2.07 → 1.80 ms.
  The error channel itself is free.
- **`grammar!` checks run once per crate build.** The facade's JSON
  grammar now goes through the macro: `from_prods` + `validate` +
  reachability at compile time (LR promotion stays opportunistic).
  Build time moved below measurement noise for the workspace; the
  runtime `grammar()` delegate rebuilds the same checked rows in
  ~microseconds (the whole `Json::new` handle costs 2.78 ms, dominated
  by lexer DFAs, not grammar rows).

## parso-xml, first numbers (2026-10-30)

~1.1 MB mixed-content catalog (6k book elements, attributes, entities,
CDATA, comments), quick-xml 0.37 as the oracle:

| path | time | vs quick-xml events (1.23 ms) |
|---|---|---|
| events (streaming walk) | 8.83 ms | 7.2× |
| dom | 10.04 ms | 8.2× |
| lex (tables, pull) | 4.19 ms | — |
| lex (emitted) | 3.29 ms | — |
| ast (grammar path) | 37.1 ms | — |
| construct (handle) | 5.94 ms | — |

Profile of `events` (gperftools): 65% tokenization — `next_span` /
`scan_at_runs`, the merged automaton stepping per byte (XML's `Word`
has ten exit bytes, over the run-state three-needle cap, so the SWAR
run skip never engages on the document's bulk); 17% the tag/attr
`expect` walk; ~7% allocation noise (per-tag attr Vec growth, text
rejoin Strings). The walker also interleaves scanning with walking —
the fused-walk shape the json round measured and rejected (2.57 →
3.01 ms): batch beats interleaved there and there is no reason XML is
different. Construct at 5.9 ms (json: 2.78) is the 13-DFA compile plus
grammar/LR promotion — build-once, amortized.

Ranked path: (a) batch-lex walker over materialized spans — json's
proven architecture, expected ~1.6×; (b) engine work — extend the
structural gate to shared-first-byte families with second-byte
dispatch, which is where json-class scan speeds (2 GB/s vs our 266
MB/s tables) come from; (c) walker micro (attr Vec pre-size, text
rejoin). (a)+(c) are mechanical; (b) is a design decision on the
engine, not a fix.

### the batch walk, first re-measure (2026-10-30, same session)

Fix (a) landed: `EventCursor` now walks a **materialized span list**
(batch lex once, then walk memory) instead of pulling `next_span` per
token; `Xml::events` stays infallible by lexing the batch on the first
pull, so lexing failures replay byte-exact from `next_event` — the
whole trap corpus, the exact-set pins and the verdict-parity suite
stayed green **unchanged** (which was the acceptance bar). One
semantic note, now documented in the crate: with the batch, a lex
error anywhere surfaces on the first pull rather than when the walk
reaches it — the grammar path always lexed up front, so the two paths
are now aligned on lex-before-structure instead of the walk reporting
whichever came first.

| path | before | after | |
|---|---|---|---|
| events | 8.83 ms | **6.76 ms** | −23%, 5.3× quick-xml (was 7.2×) |
| dom | 10.04 ms | **8.04 ms** | −19% |
| lex / lex-emitted / ast / construct | 4.19 / 3.29 / 37.1 / 5.94 | 4.27 / 3.29 / 36.4 / 6.01 | inside the ±5–9% band |

(quick-xml itself wobbled 1.23 → 1.29 ms across the session, inside
the band; ratios quoted against the same-session run.)

- **Producer A/B, same session**: the batch from the emitted scanner
  (`xmllex::lex` + an enum→span mapping pass) 6.90 ms vs the handle's
  runtime tables (`lex_str`, native spans) 7.75 ms — emitted shipped;
  the mapping pass costs ~1.7% of the path in the profile (one extra
  24-byte-per-token vec), the scan more than pays it back.
- **Walker micro measured as a loss, reverted.** `Vec::with_capacity(4)`
  for attrs plus pre-sized text-rejoin Strings ran 6.90 ms vs 6.70 ms
  without — consistent across two runs each side with disjoint
  confidence intervals. Mechanism: most tags in any real document (and
  in the bench's) carry **zero** attributes, and the pre-size pays an
  allocation the empty `Vec` skips entirely. Recorded as an
  anti-result: pre-sizing is only a win when the common case is
  non-empty.
- **Profile after**: scan 48.7% of the path (`xmllex::lex`, the merged
  automaton per byte — Word's ten exit bytes still over the run-state
  three-needle cap, so the SWAR skip never engages), text rejoin
  22.9% (entity expansion plus the rejoin Strings), batch indexing
  ~5%. The engine lever is now a bigger *share* than at 8.83 ms
  because the walk shrank around it: fix (b) — second-byte dispatch
  for shared-first-byte families in the structural gate — is the
  remaining big win, and it is an engine decision, not a facade fix.
- `uses_lr()` is **true** for the xml grammar (pinned by
  `construction_checks_pass`), so the 6.0 ms construct is the 13-DFA
  compile plus LR table construction, not a forest fallback.

### The needle-cap probe (2026-10-30, refused with receipts)

Widening the run-state needle cap 3 → 12 (so XML's 11-exit `Word`
qualifies for SWAR chunk skipping) measured **lex +95%** (4.27 → 8.13
ms), emitted +41%. Diagnosis in two experiments before the revert:
an instrumented state inventory shows exactly three states flip
(Word's body at 11 needles, both attr-value bodies at 4); and a
maximal-length single-run document (one 1 MB Word — ideal input, zero
engagement, zero tail) still scans at **~100 MB/s**. So the loss is
neither short-run engagement nor the per-byte tail — it is the
branchy per-needle inner loop itself: 11 XOR/zero-test iterations per
8-byte chunk don't unroll, and past a handful of needles one table
load per byte is simply the better codegen. The cap of three is not
an arbitrary budget; it is where SWAR stops paying. Corollary for
fix (b): the family emission's Word arm must be a branchless class
run (the `dsl/emitted` form), never a needle body.

## The family-gate round (2026-10-30)

The prefix-family structural gate (docs/family-gate.md) landed end to
end: the trie gate in `shape.rs` (rung 2, 930ce3f) and the nested
emission in the macro (rung 3, 8683bbd). XML numbers, same session:

| path | before | after | |
|---|---|---|---|
| lex (emitted) | 3.29 ms | **1.89 ms** | **1.11 GiB/s** |
| structural (new) | — | 2.04 ms | 1.03 GiB/s |
| events | 6.76 ms | **5.38 ms** | −21%, **4.3×** quick-xml (was 7.2× pre-round) |
| dom | 8.04 ms | 6.74 ms | −17% |

The arc: 7.2× → 5.3× (batch walk) → 4.3× (this round). The payoff
arrived through a side door — putting XML's `Word` on the emitted
class walk (`high_continues` in the group tables) took the whole
emitted lex down 43%, and the family structural pass *matches* the
accelerated group emission (2.04 vs 1.89 ms) rather than beating it:
`Word` is a class walk in both and comment bodies are table walks in
both. The structural template's value here is generality (any
shared-prefix grammar now qualifies), not additional speed over the
group path for this token profile.

The acceptance differential (structural vs lex: spans, kinds, verdicts,
full error equality) caught four real bugs before going green: the
bare-quote expected set, the ancestor-bare fallback for degraded
nested families, kind_at's trie guess vs the scan's actual trial at
degraded positions, and continuation-byte dispatch. JSON unchanged
inside the band. Remaining events cost is the walk (text rejoin
~23% of the path, attribute vectors), not the scanner.

## The regex-automata calibration oracle (RS, 2026-10-30)

The middle-end round's spike: the same 13 XML token languages
hand-translated to regex-automata patterns (`(?-u)` byte classes,
longest-first order so leftmost-first preference reproduces maximal
munch under disjointness), span-parity asserted against the emitted
scanner over the bench doc before any number is trusted. Bench-only
dev-dep (`parso-xml`), nothing ships.

| engine | time | throughput | vs lex-emitted (1.89 ms, 1.09 GiB/s) |
|---|---|---|---|
| `dfa::regex` dense, anchored per token | 6.6–7.7 ms | 278–324 MiB/s | 3.5–4.1× slower |
| `hybrid` lazy, anchored per token | 6.7–6.9 ms | 310–319 MiB/s | 3.5–3.6× slower |
| dense, unanchored next-token | 17.5 ms | 123 MiB/s | 9.2× slower |

The unanchored configuration — the only one where a prefilter layer
could engage — is the slowest: unanchored searches restart the DFA at
every byte, and this token set has no common literal to prefilter
(the `<!`/`</` families are a minority of first bytes). The dense
anchored number moved +16% between identical-code runs (6.63 → 7.71
ms), wider than our ±9% band — treat the bar as ~0.3 GB/s ± 15%.

Verdict: the specialized emission is 3.5–4× ahead of the strongest
generic engine, and even the runtime merged tables (4.27 ms) beat it
1.55×. Word's 11 exits admit no DFA acceleration on their side
either — the needle-cap lesson is symmetric. The engine-adoption
question is closed (`Inter`/`Complement` could not lower to Thompson
NFA without exporting our own DFAs anyway, and there is nothing to
gain); R7's SIMD budget stands — the headroom is the class run, the
lever is the Teddy-8 nibble kernel, not a generic engine.

### The ws-skip helper anti-result (R3, 2026-10-30, idle machine)

Extracting the whitespace-skip block `lex_str` and `next_span` share
into one `#[inline] fn skip_ws(&self, ..)` cost **+23.4% on xml/lex**
(5.39 vs 4.39 ms, p = 0.00, quiet 32-core machine) — with the helper
reverted the same session reads +0.35% (p = 0.30, no change). The
loop's codegen is layout-sensitive enough that a one-match extraction
reorders it; same family as the `next_span` −25% note and the 46%
method-call note in `scan_at_runs`. The duplication is deliberate and
commented at both sites. (Two earlier A/B attempts against this
verdict ran while a concurrent session benched — their numbers were
garbage; only the idle pairs count.)

## The middle-end round (2026-10-30/31)

Rungs R0–R6 + R8 of docs/middle-end.md landed (R7's SIMD ladder is
the queued next round). What moved, measured:

- **Dead emission deleted (R0)**: xml module −254 emitted-source
  lines; xml build 0.36 → 0.31 s (dev); perf neutral (xml lex −0.5%,
  p = 0.26; all eight dsl benches inside noise).
- **Kinds ride the spans (R1)**: the `kind_at` trie walk and its
  duplicated `k{kind}` DFA const tables deleted (−495 more emitted
  lines); xml structural 2.05 ms neutral (−0.1%, p = 0.82), events
  −0.9%; json stage-1 +9.4% from the kinds-vec growth until the exact
  reserve (full input length) took it back to the control-drift level
  — the spans heuristic (`len/3`) reallocs mid-scan on grammars that
  make a token every ~1.6 bytes.
- **One arm emitter (R2)**: raw PARSO_DUMP byte-identical across all
  ten grammars; every emitted-code bench inside noise on byte-identical
  binaries.
- **Char engine collapse (R5)**: construction stopped compiling
  char-DFA engines nobody scanned with — xml construct 6.04 → 5.46 ms
  (−9.6%); json parse no-change, reader inside ambient drift.
- **Raw alphabet (R6)**: `Re<u8>` compiles straight to the byte tier;
  the derivative oracle agrees with the raw engine over 509 inputs;
  the checks ran over u8 all along.
- **D5's three finds** (the rung that licenses the whole design):
  `Run::table()` marking every low byte as continuing a negated class;
  the reference `scan_delimited` missing the `''` EOF backtrack; and
  the old sql unit test that had pinned the missing backtrack as
  correct.
- **Calibration bar**: regex-automata's best tier is 3.5–4× behind the
  emitted scanner (table in docs/middle-end.md); the SIMD budget for
  R7 stands on that receipt.

### The SIMD ladder verdict (R7, 2026-10-31, idle machine)

The compare-OR kernel (fearless_simd, native width, one vector
compare per exit byte, masks folded to one bitmask) against the
per-byte `[bool;256]` table walk on the ideal single-run input
(1 MiB, one exit at the end):

| variant | throughput | |
|---|---|---|
| table walk (today's emitted form) | 4.0 GiB/s | baseline |
| autovec `contains` (7b) | 1.44 GiB/s | 2.8× slower — parked |
| **simd compare-OR** | **15.2 GiB/s** | **3.8×** |

The real XML document fails the pre-registered 8% bar: lex-emitted
−1.8% (p = 0.00 — a small real win), structural within noise, events
neutral against its own drifting control (+2.3% on the untouched
quick-xml control in the same pair). Mechanism: the bench document's
words are 5–8 bytes — shorter than one vector chunk — so the kernel
pays its scalar tail (a 10-exit linear scan) where the table walk
paid one load. "No compile-time signal separates short-run from
long-run grammars" now has receipts at two scales. The feature stays
off by default (emission byte-identical without it, dump-verified);
the differentials run green with the kernel live; the level is
detected once per process (OnceLock — per-token cpuid was measurable).

### The simd classify rung (2026-11-01, refused with receipts)

The kernel and the architecture are sound; the stage-1 gate failed on
the bridge's shape, and the refusal is the result.

- **Kernel (landed, generic)**: `classify_sets` — every byte of a
  native-width chunk classified in parallel against a structural set,
  a quote, and an escape mark (compare-OR, `to_bitmask`, u64 lanes).
  Microbenches, idle machine: **6.7 GiB/s** on the json bench shape,
  **18.6 GiB/s** escape-heavy — against the emitted scanner's
  1.65 GiB/s structural pass. Uniform engagement confirmed: no
  run-length sensitivity, the R7 failure mode structurally absent.
- **The data-driven bridge (landed, the rung's real keep)**: the
  maintainer caught the first bridge hand-writing the grammar
  (`valid_number`, `valid_escapes`, hardcoded `{}[],:` — a second,
  unprovable grammar shadowing the DSL). The rewrite consumes only
  `BridgeFacts` — facts' exact first-kind tables, the Delimited
  shape's quote/escape bytes, and **verification by walking each
  token's own byte DFA** ("mechanism may be hand-written; grammar may
  not" — now the module doc). The simd-vs-scanner differential is
  green: spans and kinds equal on the corpus, verdicts equal on
  traps, `01` pinned as the walk-level rejection it is on both paths
  (maximal munch in the bridge lexes `Num("0") Num("1")` exactly like
  the scanner — the differential caught full-slice verification
  making it a lex error instead).
- **Stage-1 gate: FAILED** — source construction 2.60 ms vs the
  scanner's 538 µs, 5× slower. The cause is architectural: the bridge
  double-walks every byte (classify classifies all of them, then
  per-token DFA verification walks every token body again — full
  scanner validation parity), where the scanner walks each byte once.
  simdjson avoids the second walk by validating lazily at value-read
  time — a semantic change to the source contract (validation moves
  from scan to read), a decision to make explicitly if ever taken,
  not a patch. The kernel stays landed and generic; the simd source
  stays feature-gated and off by default; the 25% stage-1 gate
  remains the bar any future attempt must clear.

### The fused-walk E1 probe (2026-11-01)

The reader merge's ceiling, measured before building (examples/
fused_floor.rs, throwaway): batch derive 1.300 ms / 419 MiB/s vs
hand-fused one-pass 0.934 ms / 583 MiB/s on the bench doc — a 39%
ceiling for scan+walk fusion (no spans batch, tokens in registers,
first-kind dispatch instead of automaton steps on structural chars).
Realistic target with full validation semantics kept: 20–30%.
Design note: docs/fused-walk.md (the data-driven cursor, pull-mode
derive lowering, the path stack, the rungs).

### The fused rung, two receipts (2026-11-01)

E1 (examples/fused_floor.rs) put the merge's ceiling at 39% (hand
one-pass 0.934 ms / 583 MiB/s vs batch derive 1.300 ms / 419 MiB/s).
Then two implementations measured the hard way to the same lesson:

1. **Pull-mode walk over a runtime facts cursor: 5.49 ms.** The
   cursor walked per-token DFAs through a OnceLock-fetched BridgeFacts
   — interpretation, not compilation.
2. **The same walk over expansion-baked static tables: 5.2 ms.** The
   `Scanner` trait now exists (semantics-only: `first_kind`, `is_ws`,
   `scan_one`; the implementation owns its alphabet layout — the
   maintainer's design), `lexer!` computes the facts AT EXPANSION and
   bakes `[u8;256]` sentinel tables + per-token DFAs as statics, and
   the fused source rides it. Static memory bought 5% — the cost was
   never the OnceLock or the Vec; **it is per-byte table walking
   itself**. The emitted scanner compiles the same DFAs into
   jump-table dispatch + SWAR bodies at 538 µs; any table walk is
   ~3.5× off that, whatever the storage class.
3. **Pull-mode over the compiled batch: 3.44 ms** (vs index-mode's
   1.48 ms) — the walk's own pull calls, Spanned construction, and
   peek double-pulls cost 2.3× over index arithmetic.

The shipping default is the fastest correct pairing currently
emittable (compiled batch + pull-mode walk). The 39% ceiling needs
rung (b): the compiled pull form — `lexer!` emitting `next_token`
from the same plan (SWAR bodies, baked dispatch, one token returned)
— which is the same move the SIMD discussion was deferred for; the
`Scanner` trait is its landing zone (a compiled impl overrides
`scan_one`; every consumer rides it unchanged).

### Rung (b): the compiled pull form (2026-11-01)

`lexer!` now emits the one-token pull form from the SAME plan the
batch `lex` emission walks — a `Tail::{Batch, Pull}` seam through the
three token-completion sites, `__parso_scan_at` (dispatch + group
arms + fallback, one token returned) and `next_token` (inline ws skip
+ the core, the direct-cursor API) — and the emitted
`Scanner::scan_one` IS the compiled core. The trait was widened to
`Result<(u8, usize), LexError>` for it: the pull form carries the
batch's full error data (expected set, found byte) on the trait
itself, and the fused cursor maps it through the same `from_lex` the
batch paths use — pull errors are text- and offset-identical to the
batch's, pinned by the strengthened `fused_cursor_matches_the_scanner`
(traps now assert full error equality) and the new
`pull_matches_lex_{kind,strs,nums,data,big}` differentials (the `Big`
grammar is the tree's only tier-2/OnceLock grammar, exercising
`ByteLexer::next_span_at` in the pull tail).

Receipts (idle machine, bench doc):

- **fused-tokens 1.364 ms / 668 MiB/s** — streaming the whole document
  token by token through the compiled pull. The interpreted walk took
  ~4.3 ms of scanning alone inside the 5.2 ms receipt; compiled
  dispatch+SWAR inline bought 2.5× on the same byte stream. The batch
  structural pass remains 538 µs / 1.65 GiB/s — the remaining gap is
  per-token overhead (adapter calls, Spanned construction, pending
  slot), not scanning.
- **fused-native 4.81 ms** — the derived read over the fused source,
  vs 5.2 ms interpreted: the compiled scan bought 7.5%. Still behind
  the batch pairing (parso-native 3.53 ms) because the walk overhead
  dominates — the fused token stream costs 1.364 ms where batch
  array reads cost ~0.74 ms (scan + read-back). PB3 (the walk
  tightening: static frame keys, adapter collapse, register tuples)
  attacks exactly this; the 8% bar (≤1.36 ms vs read_entries' 1.56)
  and the E1 ceiling 0.934 both live there.
- Batch emission byte-identity: the parameterization step's dump diff
  was EMPTY across all 20 workspace grammars; the additive step's diff
  removed exactly the 20 old table-walk `scan_one` bodies and added
  the pull items. `lex` binaries are unchanged by construction, so the
  lex benches stand.

Expansion size note: the pull tier duplicates the merged fallback
consts per grammar (fn-local in `lex` and in `__parso_scan_at`) —
the workspace dump grew 139k → 593k lines. Compile time did not move
measurably (json/xml touch-rebuild mins unchanged within noise); if it
ever does, hoisting the tables to module scope shared by both fns is
the lever — deliberately not taken now to keep the batch emission
byte-identical.

### PB3, first cuts: the profile-verified trims (2026-11-01)

The gperftools hook (`--profile-time`, the criterion Profiler impl) on
fused-native + parso-native, plus `nm`/objdump on the bench binary:

- **Frame keys were `String`**: the derive passes `&'static str`
  literals, the trait boundary erased it (`set_frame_key(&str)`), and
  FusedSource re-allocated per field hit — ~50k allocs on the bench
  doc, fused-only. `Frame.key` is `&'static str` now; the maintained
  path allocates nothing (the trait hooks take `&'static str` — every
  call site is a literal by construction).
- **`pull_value` was an outlined frame** (10% flat): #[inline] + the
  EOF error split cold; `pull_opt`, the FusedSource adapter and
  `FusedCursor::next_token` marked inline too.

Receipts (idle machine, same session): fused-native 4.81 → 3.83 →
**3.75 ms** (−22%), parso-native 3.53 → **3.00/3.04 ms** (−15%, the
inline chain serves both pairings), fused-tokens 1.364 → **0.977 ms**
(−27%), parso-native-cow → 2.63 ms, parso-reader 1.469–1.51 ms (the
floor, unmoved beyond noise/layout). After the cuts the profile's
allocation cluster fell from ~13% to ~4% and the remaining flat mass
is the walk protocol itself: `Try::branch` 27.5% + the derive body
24% + the pull chain ~10%.

**The 8% gate fails honestly**: fused 3.75 vs the reader's 1.47.
objdump shows why analytically — see the next entry (the ABI of a
pull). PB4 (the read() switch) stays blocked until the protocol rung
lands.

### The round's close: the sret receipt, the register protocol, the refused switch (2026-11-01)

The register protocol rung (fb83640) removed the pull ABI tax the asm
exposed (`Result<Option<Spanned>>` under sret — one outlined call and
four store→load round-trips per token): `Tok {u8, u32, u32}` in
registers, `TK_END` + sticky error, the derive lowered wholesale onto
`pull_raw`/`tok_err`. `Try::branch` fell 27.5% → 4% of the profile.

| pairing (bench doc, idle) | morning | now | |
|---|---|---|---|
| parso-native (`read()`, String) | 3.53 | **1.626 ms** | −54% round total |
| parso-native-cow | 2.63 | **1.363 ms** | 11% off the all-time 1.17 floor |
| fused-native | 4.81 | **2.176 ms** | −55% round total |
| parso-reader (`read_entries`, control) | 1.56 | 1.51–1.53 | the floor, unmoved |

The fused-vs-batch verdict, receipts-first: both walks are the same
shape now (read flat ~10–11% each); the fused tier trails by exactly
the per-token scan (inline `scan_at` + `skip_ws` ≈ 0.85 ms — call, ws
loop, dispatch per token) against the bulk SoA structural pass
(0.53 ms). For resident full-document typed reads, scan-then-walk
wins; the fused tier's case is partial/skip-heavy reads and streaming.
**The switch (fused-walk rung 3) is refused with receipts**;
`read_entries` stays (still 7% ahead of the derive, and the parity
oracle). The sticky-error contract is validate-at-read — the contract
half of the deferred SIMD discussion; the kernel half (ws-skip,
string-scan acceleration inside the emitted arms) attacks the fused
tier's remaining 0.85 ms when that discussion reopens.

### The SIMD discussion, resolved with receipts (2026-11-01)

The deferred discussion reopened with its contract half already
landed (sticky errors ARE validate-at-read) and built the kernel
half: `MaskSource` (feature `simd`) — classify once, then lazy
pulls from the masks: pure-structural bytes O(1) (the facts' new
`pure_structural` license: the byte's only token is the 1-char
literal, so the mark names it), string spans by mask parity with
bodies validated at read (the simdjson contract, explicit and
feature-gated), everything else delegated to the compiled `scan_one`
— canonical semantics and errors, never a second grammar. The lazy
redemption of the refused eager bridge (2.6 ms): no double walk
anywhere. Differentials: stream parity with the batch on the corpus
(including escaped-quote parity), full error-TEXT parity on every
lex-level trap, `01` maximal-munch parity, and the contract pinned
both ways (an invalid escape in a read field still errors — the
unescape message family; in a skipped field it never surfaces).

Receipts (idle machine, min-of-n staged probe + benches):

| doc shape | batch | fused pull | mask |
|---|---|---|---|
| short strings (bench doc) | 617 MiB/s | 459 | 477 |
| 400 B payloads | 3073 | 2125 | 2219 |
| 4 KiB payloads | **10.3 GiB/s** | 5.7 | 6.5 |
| 64 KiB payloads | **13.5 GiB/s** | 7.2 | 8.3 |

mask-native on the bench doc: 2.14 ms (fused 2.18, batch 1.626);
mask-tokens 965 µs (fused-tokens 985).

**The verdict, and it closes the question**: the mask tier is parity
at short tokens (the compiled dispatch is already O(1) on structural
bytes) and 14–16% over the compiled pull at 4 KiB+ spans — but the
batch pairing's SWAR string arms run at 10–13.5 GiB/s on
string-heavy documents, FASTER THAN THE CLASSIFY KERNEL ITSELF
(compare-OR per structural byte × the structural set vs the merged
DFA's 2-needle run skip). The compiled scanner already contains the
simdjson-class tricks in its hot arms; a mask pre-pass only pays when
spans are long AND the alternative is scalar — neither holds here.
**Third run-length receipt** (R7, the simd round, now at the source
level), and the first that closes its round: the SIMD ladder stays as
landed (kernel + mask source feature-gated off by default, the
streaming/partial-read contract available to whoever wants it), and
the engine question is answered — the headroom this round went
looking for in kernels was already spent in the arms.

### The reversible write tier (2026-11-01)

The print half of the original's (parse, print) pairs, ported (plan:
docs/writejson.md). Rungs: the escape derivation (body-exit needles
baked by `lexer!` from the Delimited shape + format policy, ONE
mapping table both directions — pins: set ≡ hand set over 256 bytes,
SWAR mask no-false-negative (measured 1.6M lanes: rare borrow false
positives, zero false negatives — every consumer branches to exact
paths on any bit), payload-level relex-and-decode law; the SWAR
genericity A/B +0.08% at p=0.69), construction-time ambiguity
rejection in `grammar!` (LR promotion = the unambiguity proof; the
exact productivity fixed point catches LR-promotable-but-empty
grammars the original's EmptyLang check exists for; budgeted
check_ambiguity on demotion, compile error with witness — expansion
cost unmeasurable, 0.23 vs 0.22 s touch-rebuild), and `WriteJson`
(the derive: direct emission over the shared single-source helpers;
the section law `read(write(v)) == v` pinned by corpus + 512-case
proptest; the law caught a latent READ bug on first contact —
key-signature collisions (name/note, both ('n',4)) dispatched only
the later collider's guard, so the first unguarded arm swallowed
both keys; every member of a multi-member signature group now
guards).

Receipts (idle machine, same session, bench doc):

| writer | time |
|---|---|
| serde `Ser` (handle) | 1.427 ms |
| derived `WriteJson` | **1.203 ms** (−16%) |
| serde_json | 845 µs |

The −16% is the serde-dispatch removal (~30% of the Ser profile);
the remaining gap to serde_json is float formatting (core Grisu vs
ryu) — the deferred number-formatting rung now has a write-side
stake too.

### Stream retired: the serde surface becomes an adapter (2026-11-01)

The last hand-spelled walk is gone. `Json::parse` = `read::<Value>`
+ `ValueDe` (a pure serde→DOM translation, zero JSON knowledge);
`Stream`/`SeqStream`/`MapStream`/`KeyDeserializer`/variant accesses
deleted (~540 lines). Making the DOM zero-copy forced `Value<'i>`
with `Cow` fields — clean strings and number spellings borrow from
the input — which also restored the serde path's borrowed-string
support (`visit_borrowed_str` off the `Cow::Borrowed` arm) and
honored the handle's `max_depth`. serde's number semantics mirrored
exactly (the `-0` → `f64` rule caught by the differential).

| DOM read (bench doc, idle machine) | time | |
|---|---|---|
| **`read::<parso_json::Value>`** | **2.118 ms** | **1.54× serde_json** |
| serde_json::Value | 3.267 ms | |
| `Json::parse::<serde_json::Value>` (compat) | 4.9 ms | the detour, honestly |

The compat path pays the DOM materialization it never paid before;
the native DOM — the path to use — is the fastest in class and a
borrowing one. Untagged enums landed alongside (plan:
docs/readjson.md): the recorded "can't rewind" exclusion was too
strong — `checkpoint`/`rewind` (position, depth, frames, sticky) on
the sources made serde's semantics work through BOTH the batch and
the fused cursor, with the format-property boundary recorded (a
JSON-shape feature; binary formats may lack self-delimiting values
and can have outright ambiguous tagless writes).

## The scanner↔parser bridge round (2026-11-02)

The `json/stages/lex+map+lr-parse` entry was **measuring a parse of
nothing**: its local `convert` said `"str"/"num"` where the grammar's
payload terminals are `"Str"/"Num"`, so every LR parse silently
returned an empty vec — the receipt for the whole round (the sixth
hand copy of the bridge's facts, actively drifted). Fixed alongside
the bridge's retirement of every hand copy: the map now rides the
proved `Json::map_tokens` (kind→terminal through
`parso_core::compat::Bridge`, constructed and closed at every
`Json::new`), the convert carries the real names, and a **non-empty
sanity assert** runs before the measurement so the group can never
silently parse nothing again.

Honest numbers, idle machine, same session: the corrected entry lands
at **17.9 ms** (from a fake-good 2.6 ms, +588%) — lex (the byte
lexer) ~2.6 ms of it, the rest the real LR parse over 10 000 records
with full tree building. Not comparable to the typed tiers (it builds
`Ast` trees); it is the stage breakdown's own line, now finally
telling the truth. The parse-side walk tiers are untouched by the
bridge — `map_tokens` maps, it does not scan — and their entries
above are unchanged.

## The source protocol to core (2026-11-02)

`cargo bench -p parso-json --features simd --bench json -- 'mask|fused'`,
criterion `--save-baseline`/`--baseline` pair around the rung (the code
moved crates; the bars were "within noise"), idle machine:

| group | change | verdict |
|---|---|---|
| `json/typed/fused-tokens` | −0.2% (p = 0.85) | no change |
| `json/typed/fused-native` | **−6.1%** (p = 0.00) | improved |
| `json/typed/mask-native` | −0.6% (p = 0.35) | no change |
| `json/stages/mask-tokens` | **−19.1%** (p = 0.00) | improved |

The mask tier's win is a dead per-token read: the json binding cached
`BridgeFacts` behind a `OnceLock` and consulted it **on every pull**
(`facts().and_then(|f| f.pure_structural(c))`); the generic core stores
the `&'static BridgeFacts` it was constructed with, so tier 1 is one
inline table load. The fused-native win rides the same boundary cleanup
(the cursor's scanning core is the generic `ScanSource` now; sticky
`LexError`s map at the take instead of the store). No group regressed —
the generalization's tax was zero where it did not pay.

## The xml token tier (2026-11-02) — receipts deferred

The cursor refactor rides the events hot path, so the rung carries a
before/after bar on `xml/{events,dom,typed}`. The first comparison was
**discarded on the control**: all four groups "regressed" — including
`xml/quick-xml/events`, the untouched external oracle, by the same
factor — the baseline had been captured while the workspace compiled,
and the re-run itself sat on a machine at load ~1.8 (`npm install`,
editor, analyzer). The house rule applies: contaminated A/Bs are
garbage, only idle pairs count. The acceptance that did land: the
token-tier differential (batch and pull cores vs the emitted scanner,
kinds/spans/verdicts, over DOCS + TRAPS + the deser-xml fixtures) and
every unedited suite. The idle A/B re-runs when the CPU is; its receipt
appends here.

## The xml token tier — the deferred receipt (2026-11-02, idle)

Four criterion pairs were run; two were discarded by the house rule
(the untouched `quick-xml/events` control moved +4.5-6.6% — library
growth shifting binary layout, the `skip_ws` lesson's class), and the
two "valid" pairs (control within ±2%) still disagreed with each
other on dom (+7.6% vs +20%). Criterion could not resolve this A/B on
this machine. The instrument that could: `examples/diag`'s per-phase
decomposition, min of 200, same feature set both sides —
`70756da` (pre-rung-3 direct-indexing cursor) vs `HEAD`:

| phase | pre | post | change |
|---|---|---|---|
| lex (emitted scan) | 1.771 ms | 1.774 ms | flat |
| walk only | 3.479 ms | 3.982 ms | **+14.5%** |
| events (scan+walk) | 5.250 ms | 5.756 ms | +9.6% |
| dom | 6.802 ms | 7.187 ms | +5.7% |

The scanner is untouched (lex flat); the cost is the walk's, ≈4 cycles
per token. Two raw fast-path shapes were tried against the same
baseline — accessor-per-call (`pairs()`+`kinds()`+`index()`/
`set_index()` per token: +11/+14/+20) and the landed shape (one
combined `raw()` accessor, the cursor's own index: +10/+13/+21) —
both within criterion's noise of each other and neither recovering
the delta: the residual is the cursor's grown state (lookahead buffer
+ regime bookkeeping) reshaping the walk loop's codegen, not the
token fetch. Recovering it would mean re-specializing the batch walk
— the twin the rung removed — declined at 4 cycles/token. Symbol-level
profiling to confirm sits behind `perf_event_paranoid`. The ladder's
default stays `BatchSource` (batch still beats interleaved pulls);
the early-exit tier and the protocol unification are what the percent
bought.

## One engine in the handles (2026-11-03)

The handles stopped constructing a runtime `ByteLexer` (json's
`parse_ast` and xml's `lex` ride the emitted scanner — their equality
with the runtime tables is the test differentials' job, self-
constructed there; streaming borrows the emitted module's lazy
`stepper()`, built on first streaming use). Criterion, ambient ~20%
(the deltas dwarf it), `--save-baseline` pair:

| group | before | after | change |
|---|---|---|---|
| `json/stages/construct` | 1.526 ms | **22.2 µs** | **−98.5%** |
| `xml/construct` | 3.482 ms | **41.6 µs** | **−98.8%** |
| `xml/lex` | 4.370 ms | 2.013 ms | **−54.0%** |

The byte-DFA compile WAS the construct cost — grammar validation and
LR promotion are µs-scale without it (the "construct 5.9ms is the
13-DFA compile" attribution, now proven by removal). `xml/lex` lands
~9% above the retired `lex-emitted` twin's number (1.836 ms): the
handle's `Vec<Spanned>` mapping (kind + span construction per token)
the raw module call skips. The runtime engine remains core's product
for non-macro users and the emitted-vs-runtime differentials' other
half.

## Enum dispatch in the xml walks (2026-11-03)

The cursor and the streaming walk now dispatch on the emitted kind
ENUM (`kind_of` + thirteen named arms) instead of usize `K_*` aliases.
The perf bar: measured **neutral within the day's noise** — three A/B
pairs, one with a baseline contaminated by concurrent compiles (the
recorded lesson, caught by the quick-xml control), two on a machine
that drifted ±5-10% mid-day (the control moved −7.6%/+4.5% across
them, dom bounds ±10%); no group shows a consistent directional move
beyond the control's wander, and the morning idle snapshot's
absolutes (events 5.78 ms, typed 6.85) overlap the post-change ones
(5.73–6.05, 6.83–7.15). The mechanism predicts it: the usize→enum
translation folds into the same jump table. The bar was "no walk
regression" — cleared.

## The simd tiers, snapshot (2026-11-03, ~71% idle — absolutes + paired
controls; the change% columns were against stale cross-day baselines)

- **Default paths flat**: `xml/events` 5.86 ms simd = no-simd; `lex`
  ±2%; json parse/to_string/small/typed within noise. R7's stance
  unchanged — enabling the feature costs nothing elsewhere.
- **`xml/mask-tokens`, its FIRST receipt: 2.41 ms vs 2.82 ms
  scan-pulls (−14.5%)** — rung 4's "expected ≈ wash" was wrong: the
  degenerate license pays on tag-heavy documents (`=` and `>` are the
  two pure-structural bytes, and each is one `scan_one` dispatch
  saved). Still default-off — one document shape, and json's
  `mask-native` (2.23 vs fused 2.16 ms) is the other sign.
- **`json/stages/mask-tokens` 745 µs vs `scan` 800 µs** — the mask
  token-walk now beats the emitted scanner itself (the −19%
  facts-cache fix's tail).
- **Anomaly, flagged**: `json/stages/structural` 578 µs simd vs
  510 µs no-simd paired (+13%, beyond drift) — contrary to R7's
  "within noise". Internal stage, needs an idle pair before anyone
  believes it.

## The SoA lex emission (2026-11-03, ~65% idle — the profile-driven cut)

The gperftools profile of `xml/events` (10.10 s, `--profile-time` on the
criterion hook): lex 30.5%, **`emitted_batch`'s remap 9.7%** — the emitted
`lex` built a `Vec<(Kind, Range)>` (24 B/token) that existed only to be
copied into the batch tier's parallel arrays; 0.95 s of the 10.10 was
literally `Vec::push`. The walk side measured for the record: `text_run`
28.7% (push_str 0.72 s + per-char push 0.54 s — the growth ladder:
`grow_amortized` 0.82 s cum, mimalloc realloc 0.52 s), `start_tag` 10.6%,
`end_tag` 8.2%, try-`branch` 6.4%, and a libc `memcmp` behind the 1-byte
gap check (`input[a..b] != b" "`) at 1.5%. Disasm: lex's inner loop is
two data-dependent indirect branches per token (960 ms on the jump-table
resolve + 930 ms on the ws-exit — misprediction, not fixable without
re-specializing the walk); `text_run`'s build loop pays a PLT `memcpy`
per fragment and an out-of-line `do_reserve_and_handle` per grow.

The cut: `lexer!`'s `lex` returns `Structural` natively (the same SoA
shape `structural` returns — the type hoisted out of the shape-gated
block, one ABI for both scans), the three batch push sites write the two
arrays directly, `Tail::best_value` collapses (both tails store the kind
index), and `emitted_batch` becomes a by-value pass-through — the batch
tier now MOVES lex's arrays, zero copies. `Structural`'s doc carries the
why.

Receipts (alternated old/new, three passes each, diag min-of-200):
**walk-only 4.12 → 3.67 ms (−11%)**, **events 5.99 → 5.55 ms (−7.3%)**,
lex and structural flat — the internal structural phase is the control
(same binary, untouched phase); quick-xml wandered +5% the WRONG
direction (ambient noise understates the gain). Criterion pair agrees:
`xml/events` 5.87 → 5.54 ms (−5.6%, disjunct intervals). The profile's
9.7% prediction: the remap's shares included allocator accounting that
overlaps elsewhere — −7.3% on events is what materialized.

json, the changed path is flat: `stages/scan` 860 vs 875 µs (within
wander — the SoA zip-remap into `Spanned`s costs nothing against the old
tuple-move). The composites moved anyway — `parso-native` +8%,
`stages/structural` +13% on BYTE-IDENTICAL emitted code (the module
grew, the linker moved everything after it: the layout tax caught
red-handed with a perfect control; profiles show the same functions
with shifted shares). Recorded as the phenomenon it is — it will reshuffle
with the next commit that touches the module; the causal instrument
(scan flat, xml diag self-controlled) is the receipt that counts.

## The text_run build cuts (2026-11-03, same conditions — the profile's
walk-side follow-through)

Two mechanism cuts in the text builder, both predicted by the events
profile: (1) the raw regime knows the run's whole extent from the
arrays, so the built `String` is allocated once at the exact upper
bound (every gap of N input bytes emits one space, entities decode
shorter — `run_capacity` walks the pairs without consuming; the pull
tier keeps its incremental reserves) and every `Built`-creation site
reserves from it — the growth ladder (`grow_amortized` 0.82 s cum,
mimalloc realloc 0.52 s) and the `format!("{w}{t}")` joins die; (2) the
verbatim probe's 1-byte gap check is two compares instead of a slice
`!= b" "` — the libc `memcmp` the profile showed per gap.

Receipts (alternated, three passes, diag min-of-200; structural phase
the internal control, flat): **walk-only 3.62 → 2.98 ms (−17.5%)**,
**events 5.52 → 4.83 ms (−12.4%)**, lex flat. Criterion pair agrees:
`xml/events` 5.54 → 5.04 ms (−9.1%, disjunct intervals). Day total for
the two rungs: events 5.99 → 4.83 ms (**−19.4%**), walk 4.12 → 2.98 ms
(−28%), events now 3.7× quick-xml (from 4.4× this morning, caveat
unchanged: 102004 vs 144008 events — granularity differs).

## The scan primitives stratum (2026-11-03, rung 1 of the simd-default arc)

`parso-core/src/scan.rs`: the three byte-loop shapes every emitted
scanner walks — `class_run_end` (moved from simd.rs, now with the
run's baked class table beside the exits), `find_any_of` (the body
skip), `first_not_in_set` (the ws skip) — as one stratum: fearless
vector chunks, then the 8-byte SWAR (or the class walk where the exit
set is too wide for SWAR to pay), then a ≤7-byte scalar tail. The
layered interior is the width-cliff lesson: a vector-then-scalar
kernel is slower than the old inline SWAR-8 for 8..width-byte bodies,
and the old kernel's 16-deep `exits.contains` tail had the same
disease. fearless_simd is now a REQUIRED dependency (the user's call —
the zero-dep-default positioning is a recorded open item; the `simd`
feature remains as the mask/classify tier's gate).

The proptests caught a real SWAR bug on first run: the classic
`(v - ONES) & !v & HIGH` zero-detect is sound only as a word-level
boolean — borrow chains mark spurious lanes above a true zero (why
the emission's `__PARSO_HAS_ZERO` is correct: it only decides a
needle is IN the chunk, never where). Lane-exact member marks need
the low-bit-masked add (`(x & 0x7F7F..) + 0x7F7F..` carries cannot
cross lanes). Recorded for the next time someone reaches for the
borrow form.

Receipts: the R7 microbench on the moved kernel — 66 µs vs the table
walk's 264 µs on the 1 MiB ideal run (≈15.9 GiB/s, the R7 number
holds through the new layered tail); 512-case proptests per kernel
against scalar references (fearless ≡ reference on this build);
102/104 core tests and all 28 workspace suites green both feature
sets; the feature-build emission re-path (`scan::class_run_end` with
the class table, the structural Run arm baking its own) smoke-checked
on xml/events 5.01 ms — in family, formal pairs at rung 2.

## The emission rides the primitives — and where it measurably must not (2026-11-03, rung 2)

The `CARGO_FEATURE_SIMD` expansion gate is gone: `PARSO_DUMP` is now
provably feature-independent (sorted dumps byte-identical across
feature sets), the body scans (`find_any_of`) are the emission's
unconditional shape (the CfgAvx2 auto-vec bait and the inline SWAR
retire — asm confirms the fearless avx-512 kernel inlined into both
facades' hot loops, `vmovdqu64` + `vpcmpeqb` over 64-byte chunks),
`Scanner` gains `ws_bytes()`, and the facade re-exports `scan`.

**Two guarded-kernel shapes were measured OUT, with the disasm to say
why** — the honest core of this rung:

1. **ws skip**: a 2-byte probe + kernel call (first cut) cost +9% lex /
   +13% structural — a call per 2–6 byte indent loses outright. A
   hoisted countdown (the minimal possible guard: one predictable
   branch per gap) still cost ~5% lex, and the disasm shows why: LLVM
   compiled the nested guards to an unrolled byte-chain with
   duplicated bounds checks — two compares and two branches per byte
   where the old loop had one check and a shared bound. The kernels
   never engage on real gap shapes anyway (json 0–1 bytes, xml 2–6:
   both under every vector width). The plain table loop stays; this is
   the survey's regime boundary verbatim — the ws skip's win is
   architectural (classify-once, where the skip stops existing), and
   `first_not_in_set` waits in the stratum for exactly that rung.
2. **class runs**: same disease — real runs (names 3–10 bytes; digit
   classes are past the kernel's exit cap from the start) live under
   vector width, and the R7 kernel's ideal-run receipt (15.9 GiB/s on
   a 1 MiB single word) was an ideal-input artifact. The plain walk
   stays; `class_run_end` keeps its proptests for the rung where run
   boundaries come from a bitmask shift instead of a walk.

Receipts (alternated diag pairs, three passes): lex 1.83–1.89 vs
1.83–1.88 ms (flat), structural 2.06 flat (the same-binary control),
events within the quick-xml control's wander; `json/stages/scan` flat
(865 vs 860 µs); `json/stages/structural` reads 651 µs (+8% on its
baseline — the bench that wandered 524→601→651 across the day's
emission changes: layout-suspect, the inlined zmm kernels are visible
in its asm; the formal idle pair lands with rung 3). All 28 suites
green both feature sets.

## simd by default (2026-11-03, rung 3 — the flip and the adjudication)

`parso-json` and `parso-xml` default `simd` on (the mask/classify
tier: lazy mask sources, the simdjson classifier; the scan kernels
have been unconditional since fearless became a required dependency).
The floor is `default-features = false`; 28 suites green in every
combo (default, all-features, no-default).

Receipts (same-session): `xml/mask-tokens` 2.32 ms now rides in the
default build (the degenerate-license receipt's 2.41 holds);
`json/stages/mask-tokens` 726 µs (the 745 receipt's tail);
`xml/structural` flat 2.02 across builds.

**The `json/stages/structural` anomaly is adjudicated: binary
layout.** The bench read 524→601→649→651→609 µs across today's
builds while its emitted source stayed byte-identical (the dump is
feature-independent by rung 2) — and the cleanest pair settles it:
default vs `--no-default-features` differ by 6% on that bench, where
the only difference between the two binaries is which cfg-gated
modules sit in the parso-core rlib. Same code, different layout,
6%. The simd snapshot's flagged +13% was the same phenomenon; the
causal instrument (the diag's same-binary structural phase, flat at
2.06 ms through every change today) never moved. Recorded as the
machine's standing caveat with a mechanism, not a mystery.

The day's net for the simd-default arc: the primitives stratum (three
kernels, layered, proptested — one real SWAR bug caught pre-ship),
the emission on `find_any_of` with inlined avx-512 body scans, the
gate gone, the dump feature-independent, and TWO guarded-kernel
anti-results recorded with disasm (the ws skip and class runs stay
loops until classify-once makes them architectural). What did NOT
land: a default-path speedup from the kernels themselves — the
honest receipts say parity (the bodies were already SWAR'd; the ws
and run shapes never engage). The performance ceiling moved to the
classify-once rung, exactly where the survey said it would be.

## The codegen revision, implemented (2026-11-04, M4 Max, repo benches)

The plan is `docs/codegen-revision.md`. Everything here is measured on
periodic **and** seeded random corpora, which the benches now carry
(`dsl/random*`, `parser/lr/40k-random`, `json/random*`, `json/lr/*`,
`xml/random/*`). `cargo bench` here needs
`LIBRARY_PATH=/opt/zerobrew/lib`. `--profile-time` captures, but
`go tool pprof` can't symbolize it on macOS (83% lands in `libc++`), so
profiles came from `sample`.

**The link clone** (`lr.rs`): 1.31 → 21.6 Mtok/s on random parens, 25.3 →
26.3 periodic. The pin counts payload clones instead of timing.

**The 27% scalar gap is not `unsafe`.** A safe copy of the unsafe control
ran 535 µs against its 495; putting `scan::find_any_of` into it gave 710,
parso's own time. The per-string level load, dispatch and vector chunk
were the cost. Two inline SWAR words before the dispatch:

| | before | change |
|---|---|---|
| `json/stages/structural` | 701 µs | −21% |
| `json/random/structural` | 2.18 ms | −7% |
| `json/random-records/structural` | 1.53 ms | −10% |
| `json/typed/parso-native` | 1.54 ms | −9% |
| `dsl/strs/emitted` | 152 µs | −17% |
| `dsl/random-strs/emitted` | 30.3 µs | −32% |

**The direct-coded LR tier** (`parse_kinds`, safe Rust, JSON's 50 states):

| Mtok/s | periodic | random |
|---|---:|---:|
| `Lr::parse`, boxed AST | 37.8 | 31.3 |
| `Lr::parse_tape`, tables | 73.9 | 58.0 |
| `parse_kinds`, tape | 408 | 224 |
| `parse_kinds` + `Tree::fold` | 188 | 108 |

Both gates pass on random: 3.9× tape over tape (bar 1.5×), 3.5× tree over
AST (bar 3×). The table tier classifies through a binary search, so part
of the 3.9× is dense kinds rather than direct coding. Differential: four
fixed grammars plus 60 one-off random LR(1) grammars at 512 token streams
each, trees and errors equal. Expansion stays cheap: a 1,363-state grammar
built its binary in under 5 s, code size 635 KB, against 486 KB at 403
states.

The gain needs a caller that keeps the tree. Rebuilding a boxed `Ast` from
it pays most of the saving back:

| | `Lr::parse` | `parse_kinds` + `to_ast` |
|---|---:|---:|
| `xml/ast` | 22.8 ms | 18.4 ms |
| `xml/random/ast` | 31.2 ms | 26.7 ms |
| `json/stages/parse_ast` | 9.3 ms | 10.1 ms |
| `json/random/parse_ast` | 10.3 ms | 10.0 ms |

So XML moved and JSON stayed. Scan to walkable tree with no values
(`json/lr/*/scan-to-tree`) is 2.2 ms periodic and 4.4 ms random. Typed
`parso-native` on the periodic document is 1.40 ms, or 1.10 ms borrowing,
so the revision's 1.7 ms estimate was optimistic, and a tree isn't the road
to `ReadJson`. Against `parse_ast` it is 4× cheaper.

**Safe NEON through `fearless_simd`: the gate failed, nothing integrated.**
NEON itself needs no `unsafe`: the classifier below runs under
`#![forbid(unsafe_code)]`. A 19-variant matrix split the cost, in µs,
interleaved in one run with `structural` as the baseline (fat LTO, fresh
Vecs, 101 passes, medians, spans and kinds checked against scalar, no
anomalies on these documents):

| | `structural` | fearless + safe push | fearless + raw pointers | intrinsics + raw pointers |
|---|---:|---:|---:|---:|
| dense, two-pass | 591 | 527 (1.12×) | 348 (1.70×) | 355 (1.66×) |
| dense, windowed | 591 | 433 (1.36×) | 369 (1.60×) | 372 (1.59×) |
| irregular, two-pass | 1081 | 747 (1.45×) | 686 (1.58×) | 681 (1.59×) |
| irregular, windowed | 1081 | 841 (1.29×) | 768 (1.41×) | 766 (1.41×) |
| strings, two-pass | 127 | 75 (1.70×) | 80 (1.60×) | 73 (1.75×) |
| strings, windowed | 127 | 125 (1.02×) | 54 (2.34×) | 53 (2.42×) |
| random, two-pass | 2127 | 1186 (1.79×) | 1133 (1.88×) | 1123 (1.89×) |
| random, windowed | 2127 | 1429 (1.49×) | 1325 (1.61×) | 1274 (1.67×) |

The intrinsics column is `vpaddq` movemask plus `vmull_p64` parity.

- **`fearless_simd` isn't the limit.** Alone it is slower (dense 88 µs against
  74), but with the same extraction the end-to-end gap is within noise.
  `vmull_p64` and `vld4q_u8` buy nothing visible here.
- **Extraction is the cost, mostly on dense input.** With the fearless
  classifier, raw pointers save 179 µs on dense two-pass, 60 on irregular and
  53 on random.
- **Pre-sized zeroed slices don't close it.** Dense two-pass improves to 464 µs
  (1.27×), still behind windowed safe push, and the rest are flat or worse.
  The cost of zeroing the slices wasn't separated out.
- **The scalar fix took the earlier 2.2× down to about 1.7×** on dense.
- **The gate still fails in safe Rust:** the best safe shape is windowed at
  1.36× on dense, two-pass at 1.45× on irregular, and neither shape clears
  1.5× on both.
- **Unexplained:** safe-push windowed on strings is bimodal between builds
  and classifiers: 125 µs here, 62 in the earlier run of the same design, and
  64 with `vpaddq` and shift-xor. Explain that before shipping this shape.

**What dominates the walk: token order, not memory or SIMD.** Same tokens,
same bytes, one space between tokens, only the order changed (scratch probe,
fat LTO, 151 interleaved passes, lexing only, since shuffled documents aren't
valid JSON). µs:

| | `structural` shuffled / sorted | NEON walk, raw, shuffled / sorted | classify only, shuffled / sorted |
|---|---:|---:|---:|
| dense, 280k tokens | 2024 / 525 | 1124 / 321 | 96 / 98 |
| irregular, 204k tokens | 1667 / 449 | 890 / 275 | 105 / 90 |
| random, 213k tokens | 2033 / 758 | 1141 / 428 | 133 / 102 |

Unpredictable order costs a nearly constant amount per token: about 3 ns on
the NEON walk, 3.7 on an unsafe scalar control, and 5.3–6 on `structural`.
Branch misses turned out to be the main cause; the counters are below. Fresh
against reused buffers moved at most 14%, and only in two-pass. After warm-up
the runs take no faults, so these benches hide first-run cost: a first 3 MB
Vec took 192 faults and 316 µs against 51 µs later.

Safe `Vec::push` costs about 0.5 ns per token on sorted input and at most
0.3 on shuffled, which refines the extraction note above. The probe's
branch-free edge flatten (raw pointers) barely notices order on irregular and
random, and helps most where the walk suffers:

| | `structural` | NEON walk | edge flatten |
|---|---:|---:|---:|
| dense, original | 619 | 345 | 415 |
| dense, shuffled | 1937 | 1114 | 600 |
| irregular, original | 906 | 651 | 570 |
| irregular, shuffled | 1597 | 859 | 578 |
| random, shuffled | 1963 | 1097 | 835 |

**Fusion stays unbuilt:** on random records `fused-native` is 3.58 ms against
3.16 ms for the batch path, the same loss as on the periodic document.

**Shift-DFA, no emitter tier:** on a 10-state number automaton in safe Rust,
about 2× a plain table, and level with emitted code (27 µs each on random,
70 against 65 periodic), with the emitted side also writing kinds. It didn't
beat the emission, which was the bar. The 2× could matter to the runtime
`ByteLexer` tables, which is unexplored.

### What `structural` paid for order, and a safe flatten

**The ladder.** Starting from a safe scalar control, I put `structural`'s
shapes back one at a time, on shuffled tokens (µs, fat LTO). Only one moves:

| | control | + one arm per punctuation byte | + byte digits | + `find_any_of` | + ws skip | + keyword arms | `structural` |
|---|---:|---:|---:|---:|---:|---:|---:|
| dense | 1612 | 2045 | 1572 | 1646 | 1610 | 1596 | 1976 |
| irregular | 1290 | 1659 | 1321 | 1313 | 1294 | 1283 | 1663 |
| random | 1508 | 1938 | 1545 | 1544 | 1514 | 1486 | 1994 |

**The fix.** Single-byte literals now share one arm and read their kind from
a table. On shuffled tokens `structural` went 1976 → 1649, 1663 → 1358 and
1994 → 1672, level with the control. Real token order gains far less. Both
builds alternated over five rounds, repo benches (median µs, with the range
of the per-round ratios):

| | split arms | shared arm | change |
|---|---:|---:|---:|
| `json/stages/structural` | 544 | 522 | −4.0% [−6.2, +2.0] |
| `json/random/structural` | 2110 | 2037 | −3.4% [−4.5, +1.0] |
| `json/random-records/structural` | 1423 | 1400 | −1.6% [−3.2, −0.7] |
| `json/typed/parso-native` | 1409 | 1381 | −2.0% [−3.7, −0.4] |
| `json/random-records/parso-native` | 3046 | 3039 | −0.2% [−1.7, +0.4] |
| `xml/structural` | 2227 | 2141 | −3.9% [−4.9, −3.2] |
| `dsl/*/structural`, four benches | | | within ±0.3% |

All of this is under the 10% this file treats as noise, so it is only a
small win. A first A/B against a saved Criterion baseline reported +2–6%
regressions on the same code; the control itself had drifted about 6% between
those runs. Alternate builds for anything this small.

**Safe edge flatten.** It writes through one checked 96-slot array borrow per
block, in tiers of 8/16/24. Two-pass over `fearless_simd`, with no `unsafe`,
same spans and kinds on every document (µs, multiple of `structural` in the
same run):

| | `structural` | safe scalar | safe flatten | raw flatten | raw walk |
|---|---:|---:|---:|---:|---:|
| dense, original | 530 | 586 | 492 (1.08×) | 358 (1.48×) | 356 (1.49×) |
| dense, shuffled | 1617 | 1706 | 664 (2.43×) | 655 (2.47×) | 1167 (1.39×) |
| irregular, original | 1078 | 1082 | 562 (1.92×) | 543 (1.98×) | 671 (1.61×) |
| irregular, shuffled | 1335 | 1336 | 598 (2.23×) | 595 (2.24×) | 929 (1.44×) |
| strings, original | 199 | 107 | 113 (1.76×) | 82 (2.43×) | 73 (2.73×) |
| strings, shuffled | 282 | 171 | 122 (2.32×) | 87 (3.25×) | 78 (3.60×) |
| random, original | 2207 | 2032 | 894 (2.47×) | 854 (2.58×) | 1138 (1.94×) |
| random, shuffled | 1764 | 1604 | 923 (1.91×) | 880 (2.00×) | 1199 (1.47×) |

This changes the earlier reading. Safe extraction costs nearly nothing once
extraction stops branching per token; what cost so much was the per-token walk
under unpredictable order. Dense in original order is the exception, the one
document whose rhythm the predictor learns. There the gate of 1.5× still
fails, at 1.08× here and 1.24× in a later run. With buffers reused, dense goes
443 µs safe → 426 with exact kind counts → 404 over the intrinsic classifier →
362 raw. Zeroing is 7–14 µs and `Six` ties `vmull_p64` (362 each). Exact kind
counts help dense and strings but cost irregular and random 9% and 6%, so the
tiered count stays.

Still unexplained: `structural` on the strings document ran 126 µs and 199 µs
across builds, and it is what makes that row's multiple swing. Not integrated:
two-pass can't stream, and these probes assert on anomalies instead of handing
over to the scalar path. The documents are mine, so none of this says how real
files split between the dense and irregular behaviours.

### The counters

Read through `kperf`, user mode only, as root, on a P-core QoS. Self-test
first: 0.499 misses per random conditional branch, 0.750 per random four-way
indirect jump, about 0 on predictable input. That measures a penalty of 17–20
cycles per conditional miss and 23 per indirect miss. Median of 41 runs, per
token, with the shared arm unless the row says otherwise:

| | cycles | instructions | IPC | indirect misses | conditional misses |
|---|---:|---:|---:|---:|---:|
| dense original, `structural` | 8.0 | 54.7 | 6.85 | 0.000 | 0.000 |
| dense original, safe flatten | 6.9 | 52.5 | 7.66 | 0.000 | 0.001 |
| dense shuffled, `structural`, split arms | 30.9 | 57.9 | 1.87 | 0.781 | 0.008 |
| dense shuffled, `structural` | 25.0 | 58.6 | 2.34 | 0.530 | 0.042 |
| dense shuffled, NEON walk | 17.6 | 35.7 | 2.03 | 0.000 | 0.508 |
| dense shuffled, safe flatten | 9.3 | 52.9 | 5.66 | 0.000 | 0.097 |
| irregular original, `structural` | 20.6 | 58.5 | 2.84 | 0.247 | 0.232 |
| irregular original, safe flatten | 10.3 | 57.4 | 5.55 | 0.000 | 0.123 |
| random original, `structural` | 42.2 | 69.9 | 1.65 | 0.400 | 0.948 |
| random original, safe flatten | 14.2 | 64.0 | 4.52 | 0.000 | 0.231 |

- **Misses are the cost.** Going from original to shuffled, misses times the
  measured penalty covers about 75–80% of the added cycles on dense and
  irregular. That penalty comes from a tight loop, so treat it as a floor.
- **Split arms.** They add 0.25–0.34 indirect misses per token on shuffled
  input, about 6–8 cycles, which matches the gap the ladder found. The shared
  arm brings `structural` back to the control's 0.53, with 1.00 indirect jump
  per token: LLVM's dispatch on the token's first byte.
- **Why the flatten wins.** Its instruction count is close to `structural`'s
  (52.5 against 54.7 on dense). It wins by not missing.
- **Why dense fails the gate.** `structural` already has no misses there and
  runs at IPC 6.85, so nothing is left for the flatten to remove: only 1.16×
  in cycles. The walk's 5.5 cycles comes from executing fewer instructions.

**The random document flatters the flatten.** Its generator draws 0–2
whitespace characters per token. With the same tokens in the same order
(ns/token):

| | `structural` | safe scalar | safe flatten |
|---|---:|---:|---:|
| original whitespace | 9.46 | 9.19 | 3.95 |
| same order, one space | 6.72 | 6.34 | 3.96 |
| shuffled, one space | 7.38 | 7.05 | 4.06 |

So uniform whitespace costs scalar scans about 2.7 ns per token, and that is a
property of my generator more than of real files, which are usually minified
or regularly indented. The flatten's lead on this document drops from about
2.4× to 1.7×. The "shuffled" rows above also use one space, which is why
random got faster when shuffled, and why they understate what order costs on a
document that also has irregular whitespace.

### Real files, and the NEON decision

`twitter.json` and `citm_catalog.json` from simdjson's `jsonexamples`,
`canada.json` from `nativejson-benchmark`, not vendored. "Minified" is the same
tokens with nothing between them; `canada.json` ships minified, so it gets one
row. µs, interleaved, fat LTO:

| | tokens/byte | `structural` | safe scalar | safe flatten | raw flatten |
|---|---:|---:|---:|---:|---:|
| twitter | 0.09 | 195–276 | 200 | 174 | 127 |
| twitter, minified | 0.12 | 145–204 | 137–148 | 151 | 108 |
| citm_catalog | 0.08 | 655–659 | 619–658 | 406 | 313 |
| citm_catalog, minified | 0.27 | 268–283 | 235–259 | 230 | 183 |
| canada | 0.15 | 1047–1082 | 842–851 | 952 | 818 |

**NEON stays out.** Against the scalar scan it would replace, the safe flatten
clears 1.5× only on pretty-printed citm_catalog. On canada it loses to the safe
scalar control, because number tokens are the document and the flatten still
validates each one with scalar code. Even raw pointers barely beat scalar there.
The generated documents favoured it: these files have few tokens per byte, long
strings and little per-token unpredictability for it to remove.

**Number digits are a real scalar gap.** Adding byte digit loops to the control
takes canada from 842 to 1064 µs, which is `structural`'s number. The ladder saw
no such cost on the generated documents, whose numbers are short. Not fixed yet;
what happened when I tried is below.

**Code layout is also a real effect.** `structural`'s range on twitter is the
same source and input in two probe binaries: 195 µs in one, 267–276 in the
other, stable within each. Layout is the likely cause but isn't proven, and it
is larger than every single-shape effect on that file. Treat differences on
string-heavy documents between binaries as unmeasured, including the earlier
126–199 µs swing on the strings document.

### The digit walk, and the noise floor

**Three shapes for `[0-9]` runs in staged tokens,** builds alternated over five
rounds against the byte loop:

| | SWAR from the first byte | 4 bytes, then SWAR |
|---|---:|---:|
| canada | −2.5% | −30% |
| `dsl/nums/structural` | **+126%** | −10% |
| `dsl/random-nums/structural` | +28% | −9% |
| `json/stages/structural` | +8% | +3% |
| twitter | +2% | +5% |
| citm_catalog | 0% | +2% |

Why SWAR alone loses on short mixed numbers is unexplained. In isolation the same
slowdown reproduces (2.43 → 5.39 ns per number), so it is the walk's shape and not
the emitter. The 4 was never derived: only 4 and 8 were tried. So neither shape
shipped, and `RANGE_HEAD` didn't land.

**The noise floor** (`parso-plan-lab/floor.py`): same source, 8 shuffled function
orders, 8 input alignments or 4 environment sizes, 3 rounds each, 14 JSON and 6
XML documents, repo release profile. Spread across settings, with the wobble
between repeats of one setting for comparison:

| | function order, median / worst | alignment, median / worst | environment, median / worst | repeats, median |
|---|---:|---:|---:|---:|
| json `structural` | 6.3% / 11.5% | 6.0% / 12.6% | 2.1% / 6.8% | 3.6–4.6% |
| json `lex` | 4.9% / 14.8% | 4.7% / 12.2% | 3.4% / 10.9% | 3.4–4.7% |
| xml `structural` | 7.9% / 32.5% | 3.6% / 11.8% | 2.3% / 11.1% | 3.4–4.1% |
| xml `lex` | 2.6% / 10.0% | 2.2% / 8.9% | 1.9% / 10.5% | 2.1–3.0% |

Alignment and environment barely exceed repeat wobble. Function order does on some
documents: `gigantic.svg` `structural` runs 550–728 µs on 6% repeats. So a timing
difference only counts past that document's own floor. The canada −30% clears its
7%; the `nums` −10% would clear a median floor but not the worst, so effects that
size need counters as well.

**The 195/276 gap is still unexplained.** All 745 instructions of `scan_structural`
match between those two fat-LTO binaries, only the address differs, and disabling
neighbouring variants at run time moves it 6%. But relinking the repo profile moves
twitter only 4.4%, so relinking didn't reproduce it. Either fat LTO behaves
differently or relinking misses the cause.

**What real documents look like** (`profile` in the lab): strings average 12–89
bytes on most, numbers 1.5–14 characters, whitespace is 0–71% of bytes. Two XML
files, `large.plist` and `sample_rss.xml`, are rejected and left out of the numbers
above. That is `parso-xml`'s documented choice of reversible quoted values over bare
quotes in text, pinned in its tests, and not a defect here: `<a>Let's</a>` is
well-formed XML that it refuses. Two of eight real files fail to lex for it; the
event walk refuses more, see the typed section below.

### Speed decisions, and where XML's scan time went

Every speed choice is now one `ScanDecisions`, made once by `planner::decide` and
printed under `PARSO_DUMP`. `#[plan(...)]` forces a shape for testing and refuses
one that can't apply. `parso-plan-lab/screen.py` times each forced shape over 8
shuffled link layouts against the default, with `counters` run on the same builds.
The format left unpatched is the control: it moved 0.3–0.8% at the median and
3% at worst, which is what a rebuild does by itself.

**The two XML changes, now the defaults.** `structural`, time and instructions
against the old defaults, MB/s after:

| | floor | `Word` table | DFA skip | both | instructions per token | MB/s before → after |
|---|---:|---:|---:|---:|---:|---:|
| `gigantic.svg` | 9.1% | +25.6% | −76.8% | −77.3% | 3,657 → 775 | 2,247 → 9,911 |
| `medium.svg` | 3.5% | −3.5% | −64.0% | −68.8% | 252 → 145 | 906 → 2,906 |
| `rpm_other.xml` | 4.4% | −11.5% | −36.9% | −49.0% | 165 → 116 | 868 → 1,701 |
| `huge.xml` | 3.8% | −15.8% | −23.5% | −41.9% | 177 → 113 | 1,240 → 2,135 |
| `libreoffice_document.fodt` | 1.9% | −15.4% | −18.0% | −35.9% | 169 → 109 | 1,077 → 1,681 |
| `rpm_primary.xml` | 1.8% | −14.4% | −13.9% | −33.2% | 132 → 96 | 1,005 → 1,505 |

The `Word` arm was a nine-range `matches!`. The skip applies to a body state that
doesn't accept and that at most four bytes leave, high bytes counted, so it can't
change where the automaton goes. Those are facts of the grammar, not of the
documents. `medium.svg` goes from IPC 3.42 to 6.52, which fits losing the
automaton's serial dependency on its own state. The `Word` table alone makes
`gigantic.svg` worse because the extra table costs the automaton loop a register,
reloading an address inside it, 2 more instructions on 14. That loop's speed
depended on unrelated code nearby, which is also why forcing arms split moved that
file 23%. With the skip on, those bytes rarely reach the loop.

Tokens and errors are unchanged: 8,844 results on the real documents and 200 seeded
damages of each, 4,826 of them errors, digest equal before and after; dropping one
needle moves 3,232. The JSON expansion is byte-identical.

**It stops at the scan.** Old and new defaults on the generated 1.1 MB document,
3 alternating rounds, one layout, no floor measured:

| | old | new | |
|---|---:|---:|---:|
| `xml/structural` | 2.19 ms | 1.86 ms | −14.9% |
| `xml/ast` | 23.5 ms | 23.2 ms | −1.2% |
| `xml/events` | 4.75 ms | 4.89 ms | +3.1% |
| `xml/typed` | 5.35 ms | 5.46 ms | +2.1% |
| `xml/dom` | 5.56 ms | 5.58 ms | +0.3% |
| `xml/lex` | 2.29 ms | 2.33 ms | +1.7% |
| `xml/scan-tokens` | 2.59 ms | 2.72 ms | +4.9% |
| `xml/mask-tokens` | 2.48 ms | 2.58 ms | +4.0% |
| `quick-xml/events` | 1.54 ms | 1.54 ms | −0.3% |

The other 21 `dsl` and `lex` benches moved 0.5% at the median, 2.8% at worst. The
+2–5% rows are the size of layout noise, so they are neither regressions nor clear
of being ones. `xml/ast` reads 23 ms inside the whole suite and 18.4–19.6 ms run
alone, in both trees, so the 18.4 ms recorded above is not contradicted. Scan is
about 8% of it. The generated document also undersells the scan gain, −15% against
−33 to −77% on real files.

**What the screen said about the rest.** No default changed for these.

- *Digit runs in staged tokens:* nearly all of the gain is the fraction site, `canada`
  −23%, `numbers` −14%, `mesh.pretty` −11%, `mesh` −10%; integer and exponent sites
  alone clear no floor. `head4` and `head8` lose nothing past a floor on any real
  document. `head2` costs `marine_ik` +8% and pure SWAR +14%. `lex` doesn't move
  because it never runs this code: `shape.rs:803` keeps numbers out of its groups, on
  a measurement from before word walks existed.
- *Single-byte arm merge:* JSON moves 0.7–6.4% in time and under 1% in instructions.
- *Body skip:* no inline head costs up to +28% (`twitterescaped`), so a head stays;
  `head4` against `head2` is noise, except `update-center` at −6.1% on a 6.0% floor.

**Instructions and misses don't explain everything.** Cycles match timing in every
row checked, but a body skip with no head adds 33% cycles on `twitterescaped` at the
same instruction count, IPC 5.46 → 4.08, and pure SWAR adds 24% on `marine_ik` with
6% fewer instructions. Mispredicts are 2–7% of cycles on real files, too few to be
it. The likely cause is data dependency: a byte loop's position is predicted, while
a word walk's next position is computed from the load. That would also explain
SWAR's +126% on short numbers. It is not tested yet.

All of this is one M4 Max.

### Typed reads on real documents

`typed` in the lab reads real files through `ReadJson` and `ReadXml`, with serde_json
and quick-xml beside them as a yardstick only, the same structs, and each pair checked
to agree first. The stages nest: scan, then the cursor with every value skipped, then
the values. One layout, so the 7% floor applies to any single comparison.

| MB/s | scan | + cursor | typed | scan / cursor / values | serde_json | serde_json, exact floats |
|---|---:|---:|---:|---:|---:|---:|
| `citm_catalog` | 2,915 | 2,269 | 2,035 | 70 / 20 / 10% | 1,731 | |
| `github_events` | 3,713 | 2,767 | 2,272 | 61 / 21 / 18% | 2,001 | |
| `twitter` | 2,899 | 2,350 | 2,007 | 69 / 16 / 15% | 1,990 | |
| `mesh.pretty` | 2,271 | 1,899 | 1,263 | 56 / 11 / 33% | 1,519 | 1,220 |
| `twitterescaped` | 2,147 | 1,698 | 1,179 | 55 / 15 / 30% | 1,394 | |
| `random` | 2,393 | 1,616 | 831 | 35 / 17 / 49% | 761 | |
| `mesh` | 1,851 | 1,340 | 795 | 43 / 16 / 41% | 976 | 945 |
| `numbers` | 2,234 | 1,729 | 767 | 34 / 10 / 56% | 1,224 | 1,112 |
| `canada` | 2,247 | 1,689 | 665 | 30 / 10 / 61% | 780 | 521 |

The last column is from a separate run with `float_roundtrip`, parso at 822, 690, 854
and 1,347 there, so compare it within that run. The "1.45× serde_json" from generated
documents is 0.63–1.18× here, but most of the number gap is rounding: serde_json's
default isn't exact, and with it exact parso leads on `canada` and `mesh.pretty` and
trails on `numbers` and `mesh`. The cursor is a flat 29 instructions per token on all
nine files. A float fast path for mantissas up to 2^53 moved nothing (`canada` +0%,
`numbers` −4%), so it was removed: `str::parse` already takes that path.

**The XML event walk,** from `lex` batches and a double attribute walk to `structural`
batches, one `find_any_of` per attribute and a raw-first token pull. Event streams and
errors digest-equal on the real documents and 200 damages of each:

| MB/s | events before | events after | quick-xml events | typed before | typed after | quick-xml serde |
|---|---:|---:|---:|---:|---:|---:|
| `medium.svg` | 614 | 1,437 | 3,577 | | | |
| `libreoffice_document.fodt` | 582 | 858 | 1,955 | | | |
| `rpm_primary.xml` | 527 | 663 | 1,461 | 420 | 495 | 728 |

After the first two changes, a profile puts scan at 35–40% of the walk and malloc at
about 8%, mostly `Vec<Attr>`, which is in the public event type.

**Five of eight real XML files can't be read this way:** `huge.xml`, `rpm_other.xml`,
`large.plist` and `sample_rss.xml` have bare quotes in text, `gigantic.svg` has a
`<!DOCTYPE`. Both are documented choices in `parso-xml/src/lib.rs`, not defects, but
they decide more than speed does for this path. Two files aren't enough to call the
XML typed numbers general.

Reading real data also showed that `Option` fields reject `null` by design, `ReadJson`
has no map impl, and `ReadXml` takes children in document order with no skip type, so
the structs here avoid nullable fields and capture skipped children through `mixed`.

**A correction to the table above.** Its "cursor" column skips the whole document,
and a typed read doesn't do that: it skips only the fields a struct leaves out. So
"10–21% of typed time" overstated what the cursor costs a typed read. Sampling typed
reads on `twitter`, `canada`, `random` and `citm_catalog` puts the time in the scan
(25–66% before counting string bodies), then `dec2flt` on `canada` (30%), allocation
on `canada` and `random` (18–20%), and `skip_value` only where a struct skips a lot
(`twitter` 16%, `citm_catalog` 1%).

### Skipping by kinds, and where a digit walk pays

`skip_value` over a batch now reads kinds alone, 16 at a time while no close in the
chunk can reach the depth the value started at. `staged_run` gets words only for a run
in an optional stage, a fraction or an exponent, and an integer keeps bytes.

MB/s against the last commit, the same 5 rounds of alternating binaries in one layout,
so the 7% floor applies to any single row:

| | scan | | walk | | typed | |
|---|---:|---:|---:|---:|---:|---:|
| `canada` | 2,215 → 2,874 | +30% | 1,606 → 2,758 | +72% | 655 → 688 | +5.0% |
| `numbers` | 2,081 → 2,370 | +14% | 1,614 → 2,304 | +43% | 755 → 807 | +6.9% |
| `mesh` | 1,810 → 2,140 | +18% | 1,342 → 1,953 | +46% | 783 → 819 | +4.6% |
| `mesh.pretty` | 2,207 → 2,566 | +16% | 1,815 → 2,445 | +35% | 1,223 → 1,330 | +8.7% |
| `github_events` | 3,713 → 3,785 | +2% | 2,747 → 3,713 | +35% | 2,214 → 2,431 | +9.8% |
| `twitter` | 3,215 → 3,253 | +1% | 2,353 → 3,164 | +34% | 1,899 → 2,046 | +7.7% |
| `twitterescaped` | 1,992 → 1,974 | −1% | 1,600 → 1,936 | +21% | 1,133 → 1,199 | +5.8% |
| `citm_catalog` | 2,864 → 2,800 | −2% | 2,213 → 2,741 | +24% | 1,925 → 1,934 | +0.5% |
| `random` | 2,416 → 2,419 | 0% | 1,598 → 2,326 | +46% | 810 → 796 | −1.7% |

Only `github_events` and `mesh.pretty` clear 7% clearly on typed, and `twitter` barely.
The rest of the typed column can't be told from layout on this evidence. `rpm_primary`
typed reads 448 → 434 with no XML change, which shows what that noise looks like.

**Digit sites,** 8 shuffled layouts and 5 rounds, `structural` time against bytes, with
each document's own floor:

| | both sites, head 4 | integer only | fraction only | floor |
|---|---:|---:|---:|---:|
| `canada` | −24.1% | +1.8% | −22.3% | 3–4% |
| `numbers` | −11.2% | −0.3% | −12.1% | 6–7% |
| `mesh.pretty` | −11.7% | −1.8% | −11.0% | 5–6% |
| `mesh` | −11.2% | +1.0% | −7.4% | 5% |
| `random` | **+4.0%** | **+3.2%** | −0.2% | 2% |

`random.json`'s numbers are integers of 1 to 4 digits, with no fractions. So the plan's
rule, one walk chosen from the byte set alone, fails: the same `0..9` wins at one site
and loses at another. The rule shipped goes by position in the grammar. It was read off
JSON, the only real grammar here with a staged token, so it has predicted nothing it
wasn't fitted to. With it, forcing bytes back costs `canada` +32.9%, `numbers` +15.3%,
`mesh.pretty` +12.5% and `mesh` +9.8% (floor 10.6%), and no document gains past its
floor. Exponents move nothing either way. A head of 8 was no better than 4 and gives up
more on `mesh`, so the other heads were deleted as shapes.

Counters agree. Forcing bytes back adds instructions (`numbers` +21.1%, `canada` +18.7%,
`mesh.pretty` +9.0%, `mesh` +7.9%) and misses (+0.024 to +0.049 per token), and on the
documents where timing doesn't move, instructions don't either, apart from `marine_ik`,
which runs 2.8% fewer instructions on bytes at a timing inside its floor. Three rows pass
the screen's verdict; `mesh`'s timing stays inside its 10.6% floor.

What the counters don't cover: `random`'s loss came from the integer site, which this
comparison leaves on bytes in both binaries, so that loss is still timing only. And the
exponent site's instructions round to +0.0% on every document, so the rule's reach to
exponents has no evidence for it or against it.

Fraction length lines up with the instruction change: mean fraction digits are 14.6 on
`canada`, 13.5 on `mesh.pretty`, 12.0 on `numbers`, 10.3 on `mesh` and 5.7 on
`marine_ik`, the one document where words cost instructions. The corpus has only 626
exponents, 620 of them in `marine_ik`, which is why that site can't be read.

**Whitespace** stays the table loop. A head of 2 or 8 bytes in front of the kernel, 4
layouts: `structural` loses on most documents (`apache_builds` +60%, `github_events`
+37%, `mesh.pretty` +31%, `twitter` +25% at head 2; `medium.svg` +22% at head 8), though
`lex` gains on `citm_catalog` (−21%) and `gigantic.svg` (−25%). Why the same walk goes
opposite ways on the two surfaces is not explained. The option is gone from the plan.

**Numbers on `lex`:** the gate at `shape.rs` still rests on a 508 vs 640 MiB/s reading
that no longer holds in that direction. `structural` reads `canada` at 2,966 MB/s to
`lex`'s 655, and `numbers` at 2,364 to 633, though the surfaces differ in more than
numbers. Typed reads don't use `lex`, and stages have no group emission, so this stays
a measurement.

**Receipts:** `skip_value` is compared with the token loop on the same tokens, its batch
hidden, for result, position and error: malformed sequences, closes around every chunk
boundary at depths 1–20, 4,096 random token sequences and lex errors after a prefix.
Six seeded mutants are caught. A seventh, narrowing the known-kinds check, only sends
more work to the slower path and rightly changes nothing. All one M4 Max.

## XML on lexer modes (2026-11-05, M4 Max, parso-plan-lab)

All 8 real XML files read now, where 3 did before. MB/s, median of 41 passes, one binary:

| document | scan | events | `any` | typed | quick-xml events | quick-xml serde |
|---|---:|---:|---:|---:|---:|---:|
| `rpm_primary.xml` | 1453 | 548 | – | 524 | 1315 | 650 |
| `rpm_other.xml` | 2118 | 767 | – | 554 | 2371 | 451 |
| `huge.xml` | 1905 | 813 | 421 | – | 1685 | – |
| `medium.svg` | 2617 | 1192 | 1015 | – | 3246 | – |
| `gigantic.svg` | 9683 | 4893 | 4634 | – | 23310 | – |
| `libreoffice_document.fodt` | 1726 | 744 | 519 | – | 1753 | – |
| `large.plist` | 1298 | 514 | 248 | – | 1056 | – |
| `sample_rss.xml` | 3012 | 1325 | 787 | – | 2926 | – |

quick-xml's events are lazy: they don't decode entities or parse attributes, and parso's
do both. `any` captures the whole document into a tree. Typed numbers exist for two files
because the other six don't fit a derived struct, whose children are in document order.

Against the last commit, alternating two binaries, 5 rounds of 15 passes:

| document | stage | before | after | |
|---|---|---:|---:|---:|
| `rpm_primary.xml` | scan | 1,555 | 1,466 | −5.7% |
| `rpm_primary.xml` | events | 592 | 536 | −9.5% |
| `rpm_primary.xml` | typed | 447 | 520 | +16.3% |
| `medium.svg` | scan | 2,965 | 2,669 | −10.0% |
| `medium.svg` | events | 1,239 | 1,216 | −1.9% |
| `libreoffice_document.fodt` | scan | 1,707 | 1,757 | +2.9% |
| `libreoffice_document.fodt` | events | 771 | 747 | −3.1% |

The typed row isn't a like-for-like gain from modes. The struct has children nobody wants,
and the old binary captured them through `mixed` where the new one uses the new
`Typed::skip`. With `mixed` still in place, the same comparison read 445 → 353, −20.7%,
because `mixed` now keeps and allocates every blank run. Nobody measured the old walk with
a skip. No floor was measured for the `events` or `typed` stages, and `scan` floors read
6–8% at the median on real documents, so only the typed row is clearly past noise.

**Receipts:** `parso-plan-lab/src/bin/xmlagree.rs` compares events with quick-xml's one by
one on all 8 files, then resident, streaming and grammar verdict on each and on 200 seeded
damages of each, 1,600 in all, with no disagreement. 15 seeded mutants in the streaming
restart, the DOCTYPE skip, text runs, the blank skip and the batch fallback are all caught.
One survived at first, a second DOCTYPE when streaming, and the trap corpus grew until it
didn't. All one M4 Max.

## The skip from the grammar (2026-11-12, M4 Max, parso-plan-lab)

`skip_value` is now `json_grammar::skip_value`, the recognizer `grammar!` emits for
`skip value;`. The one it replaces counted brackets 16 kinds at a time and looked at
nothing between them, which is why it was fast and why 159 of 1,800 damaged documents
skipped clean. This is what the grammar's verdict costs.

MB/s against the last commit, two binaries alternating, 5 rounds of 15 passes, medians.
`walk` reads the document into a struct with no fields, so it is the scan plus a skip of
everything; `typed` reads the lab's struct for the document:

| | scan | | walk | | typed | |
|---|---:|---:|---:|---:|---:|---:|
| `twitter` | 3,393 → 3,312 | −2.4% | 3,289 → 2,570 | −21.9% | 2,102 → 1,904 | −9.4% |
| `twitterescaped` | 2,026 → 2,034 | +0.4% | 1,998 → 1,701 | −14.9% | 1,200 → 1,128 | −6.0% |
| `citm_catalog` | 2,900 → 2,907 | +0.2% | 2,851 → 2,360 | −17.2% | 2,000 → 1,989 | −0.5% |
| `canada` | 2,878 → 2,866 | −0.4% | 2,747 → 2,032 | −26.0% | 701 → 703 | +0.3% |
| `numbers` | 2,364 → 2,369 | +0.2% | 2,296 → 1,936 | −15.7% | 813 → 809 | −0.5% |
| `mesh` | 1,994 → 2,029 | +1.8% | 1,838 → 1,537 | −16.4% | 813 → 816 | +0.4% |
| `mesh.pretty` | 2,561 → 2,649 | +3.4% | 2,446 → 2,219 | −9.3% | 1,312 → 1,350 | +2.9% |
| `github_events` | 3,618 → 3,687 | +1.9% | 3,537 → 2,863 | −19.1% | 2,383 → 2,220 | −6.8% |
| `random` | 2,417 → 2,360 | −2.4% | 2,308 → 1,674 | −27.5% | 814 → 803 | −1.4% |

The scan didn't change and reads within ±3.4%, which is the noise to hold the other
columns against; no floor was measured for `walk` or `typed` in this run. The old skip
was nearly free, `walk` within 1–5% of `scan`, and the new one puts `walk` 9–28% under
it on every file. A typed read pays in proportion to what its struct leaves out:
`twitter`, `github_events` and `twitterescaped` lose 6–9%, and the six documents whose
structs take most of the document don't move.

How the recognizer got here, same method, each against the old skip:

| emission | `walk`, worst file | `typed`, `twitter` |
|---|---:|---:|
| one state per read, returns on the stack | −37.5% | −8.4% |
| returns resolved at expansion, tail positions jump | −29% | – |
| up to two more kinds read in the state that read the first | −27.5% | −9.4% |

The second and third steps moved `walk` and not `typed`, whose `twitter` rows are the
same number inside the scan's noise: a typed read skips short values, where what costs
is entering the recognizer and not the loop inside it.

**Not tried:** a bulk walk for a value with no nesting change in a chunk, which is what
the old skip was, would have to be shown equal to the recognizer in verdict and
position before it could come back, and kinds alone can't tell `[1 2]` from `[1,2]`
without reading every one of them. Instructions per token were not counted.

**Receipts:** `jsonagree` reads 0 lenient and 0 disagreeing on all 9 documents and
1,800 damages, where it counted 159 lenient before. `parso-json/tests/skip.rs` holds the
batch and pull forms to each other and to `parse_kinds`. Nine seeded mutants in
`parso-macros/src/descent.rs`: seven caught, and two that only move work between a
state and the dispatch loop rightly pass. One survived at first, a terminal taken
without checking it against a kind already read, which only matters after an empty
production chosen by a kind that follows it somewhere else; `tests/descent.rs` has a
grammar for that now. All one M4 Max.

## Readers on the grammar's choices (2026-11-12, M4 Max, parso-plan-lab)

The JSON readers no longer decide syntax. `#[derive(ReadJson)]`, the hand-reader calls,
the tuple and map impls and the DOM ask `json_grammar::choose_*` which production a kind
selects, and those functions are the parse plan's rows, emitted by `grammar!`. The
pulls are the ones the hand code made, so this should cost nothing, and the table is
there to show that it doesn't.

MB/s against the last commit. Each side is built in four link layouts (the default and
three shuffled function orders), all eight binaries alternate over 3 rounds of 15
passes, and a layout is its median. `best` compares the fastest layout of each side,
`median` the middle ones, and `spread` is how far the last commit's own four layouts
are apart, which is what a difference has to exceed:

| typed | last commit, four layouts | this commit, four layouts | best | median | spread |
|---|---:|---:|---:|---:|---:|
| `twitter` | 1831 1859 1873 1859 | 1757 1888 1814 1885 | +0.8% | −0.5% | 2.3% |
| `twitterescaped` | 1101 1113 1131 1120 | 1082 1105 1098 1121 | −0.9% | −1.3% | 2.7% |
| `citm_catalog` | 1854 1914 1969 1916 | 1947 1826 1813 1902 | −1.1% | −2.7% | 6.2% |
| `canada` | 678 704 688 690 | 690 704 695 710 | +0.9% | +1.5% | 3.8% |
| `numbers` | 783 802 808 804 | 803 827 792 825 | +2.4% | +1.4% | 3.2% |
| `mesh` | 774 816 820 823 | 794 776 818 828 | +0.6% | −1.5% | 6.3% |
| `mesh.pretty` | 1294 1260 1271 1312 | 1302 1188 1268 1270 | −0.8% | −1.1% | 4.1% |
| `github_events` | 2165 2199 2230 2174 | 2220 2195 2153 2153 | −0.4% | −0.6% | 3.0% |
| `random` | 781 753 803 802 | 776 754 775 776 | −3.4% | −2.0% | 6.6% |

No document moves past its spread. `walk`, which doesn't touch these readers, reads
−1.7% to +0.5% at the median in the same run.

**The decisions fold.** In the assembly, `choose_value(k) == number` is one compare
with the kind, `choose_elements(k) != nil` one compare, and the three-way match on
`choose_elements_rest` two. Returning the shared `Prod` and matching on it leaves
nothing behind.

**What did cost, and was taken out.** The first build of this lost 11% on `mesh`, 9% on
`mesh.pretty`, 6.5% on `random`, 6% on `citm_catalog` and 4% on `canada`, at a spread
under 3.2% on each, so it was real. Putting back the old array separator match changed
nothing, nor did the old number check, nor did removing the field the cursor gained.
What it was: the new error helper the walks call with the grammar's words was marked
`#[cold]`, and `tok_err`, which they called before, is not. With the attribute off the
same code reads as the table shows. Why a cold call on a path never taken costs a
tenth of a number array's time wasn't looked into; the derived function's blocks are
laid out differently and that is all that is known.

**Receipts:** `jsonagree` is clean on all 9 documents and 1,800 damages. Twelve seeded
mutants, four in the emission of `choose` and eight in the readers that call it (a key
unchecked after a comma, anything ending an object or an array, a first key unchecked,
a hand reader's key needing no comma, a tuple passing a missing comma), are all caught.
The message each reader gives is pinned in `parso-json/tests/typed.rs`. Instructions
per token were not counted: the counters need root. All one M4 Max.

## A tree from the grammar (2026-11-12, M4 Max, parso-plan-lab)

`ast;` in `grammar!` emits an enum per rule and a fold from the reduce tape. The lab's
`tree` binary gives JSON a grammar of two rules with it, `value` and `pair`, lists
written `sep(pair, ',')` and `sep(value, ',')`, and no reader, and times building that
tree on real documents.

MB/s, median of 15 passes after half a second of warm-up, the median of three runs of
one binary. The stages nest: `scan` finds tokens, `tape` adds the LR parse, and `typed`
adds the emitted fold, where `boxed` adds `Tree::fold` and `Tree::to_ast` instead, the
tree every grammar had before this:

| document | scan | tape | typed | boxed | hand DOM | `serde_json::Value` | typed / boxed | typed / serde |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `github_events` | 3,749 | 2,156 | 1,447 | 498 | 1,330 | 683 | 2.9× | 2.12× |
| `mesh` | 2,056 | 991 | 617 | 159 | 859 | 712 | 3.9× | 0.87× |
| `numbers` | 2,338 | 1,320 | 912 | 239 | 1,285 | 833 | 3.8× | 1.09× |
| `random` | 2,426 | 1,242 | 762 | 228 | 738 | 390 | 3.3× | 1.95× |
| `twitter` | 3,411 | 1,968 | 1,341 | 449 | 1,226 | 657 | 3.0× | 2.04× |
| `citm_catalog` | 2,881 | 1,796 | 1,194 | 458 | 1,363 | 917 | 2.6× | 1.30× |
| `canada` | 2,871 | 1,386 | 714 | 225 | 823 | 624 | 3.2× | 1.14× |

The columns to the right of `boxed` are not the same work. The hand DOM is
`parso_json::read::<Value>` and decodes escapes; `serde_json::Value` decodes strings
and parses numbers; the typed tree keeps each token's text and decodes nothing. So
`typed` beside `serde` says a tree from twelve lines of grammar is in the range of a
hand-written one, and not that it is faster at the same job. `typed` against `boxed`
is like for like, both trees of token texts from one tape.

**Lists as one slice.** The first fold pushed every list item by item, back to front as
the reductions come, and turned it round. Taking a list whose item is one rule as a
slice of that rule's value stack, which holds the items side by side by then, moved
`typed` on a cold first build from 582 to 732 on `canada`, 1,100 to 1,393 on `twitter`,
584 to 771 on `random`, 1,013 to 1,269 on `citm_catalog` and 741 to 921 on `numbers`.
Those are single runs of two builds, not alternated, and the first rows of that run
were before the warm-up existed, so only the size of the step is to be read from them.

**What is left on the table.** On `canada` the fold costs 0.68 ns a byte where the tape
parse costs 0.37 and the scan 0.35. A JSON grammar is predictive, and one descent could
build the tree with no tape between; that tier isn't built.

**Receipts:** `tests/ast.rs` holds every tree to its tokens on three grammars, one
left-recursive, 20,000 random token strings and 5,000 generated sentences each, with
the trees also written out by hand, and builds one nested 200,000 deep. Fourteen seeded
mutants in `parso-macros/src/ast.rs`: twelve caught at first, a thirteenth, leaves
dropping the separators of a list of exact terminals, once the grammar had such a
list, and the last was dead code, which is gone. `tree` checks on each document that
the tree's leaves are the tokens and that it holds as many values as serde_json's. No
floor was measured and nothing here is an alternated comparison of two builds. All one
M4 Max.

## XML walks on the grammar's choices (2026-11-12, M4 Max, parso-plan-lab)

The two XML event walks, over a batch and over windows, each decided what a token
begins with its own match on token kinds. Both now ask one module, `syntax.rs`, which
asks the `choose_*` functions `grammar!` emits. For that the grammar was left-factored
in two places and says a text run in so many words (docs/parser-plan.md, "XML's walks
on the choices").

`typed` in `parso-plan-lab`, MB/s, measured again with `parso-plan-lab/ab.py`: each
side built in four link layouts, the eight binaries alternating over 3 rounds of 15
passes, a side's figure the median over its layouts. `before` is the last commit with
this commit's lab, for the `grammar` row. `spread` is how far `before`'s own four
layouts stand apart, which is what a change has to exceed. The first table here was
one layout a side and five rounds; it is replaced, and what it claimed is below.

| document | stage | before | after | change | spread |
|---|---|---:|---:|---:|---:|
| `rpm_primary.xml` | events | 534 | 564 | +5.6% | 1.9% |
| | grammar | 102 | 110 | +6.8% | 2.0% |
| | typed | 534 | 558 | +4.6% | 3.5% |
| `rpm_other.xml` | events | 778 | 802 | +3.1% | 2.2% |
| | grammar | 204 | 216 | +6.4% | 2.0% |
| | typed | 559 | 574 | +2.8% | 5.3% |
| `huge.xml` | events | 808 | 858 | +6.2% | 2.3% |
| | grammar | 174 | 178 | +2.0% | 0.6% |
| | any | 440 | 463 | +5.1% | 1.4% |
| `medium.svg` | events | 1,194 | 1,180 | −1.2% | 2.6% |
| | grammar | 220 | 254 | +15.5% | 0.5% |
| | any | 1,006 | 999 | −0.7% | 4.9% |
| `gigantic.svg` | events | 4,910 | 4,919 | +0.2% | 1.3% |
| | grammar | 2,424 | 2,592 | +6.9% | 0.2% |
| | any | 4,635 | 4,669 | +0.7% | 1.5% |
| `libreoffice_document.fodt` | events | 736 | 761 | +3.5% | 1.0% |
| | grammar | 144 | 153 | +6.2% | 0.0% |
| | any | 511 | 526 | +2.9% | 2.0% |
| `large.plist` | events | 512 | 548 | +7.1% | 2.2% |
| | grammar | 110 | 114 | +3.6% | 1.8% |
| | any | 248 | 254 | +2.2% | 2.5% |
| `sample_rss.xml` | events | 1,317 | 1,440 | +9.3% | 2.1% |
| | grammar | 295 | 301 | +2.0% | 1.4% |
| | any | 766 | 780 | +1.8% | 4.3% |

The scan, which nothing here touches, moved between −1.8% and +1.2%, with its own
layouts 0.6% to 5.9% apart.

**How to read it.** Events are not slower on any of the eight documents, which was the
gate, and with the layout taken out six of the eight are faster by more than the spread:
`rpm_primary.xml`, `rpm_other.xml`, `huge.xml`, the office document, `large.plist` and
`sample_rss.xml`, +3.1% to +9.3%. The two drawings didn't move. The first table read
the same three largest gains as real and left the rest open; the rest are real too.
Where it comes from: the walk no longer tests whether an element is open inside each
of the start tag, end tag, text and CDATA arms after dispatching on the kind; it finds
the place once and dispatches on what the grammar says. A drawing is nearly all
attributes, which that doesn't touch.

**The grammar path.** `grammar` is `Xml::validate`: scan, LR tape, `Tree`, `Ast`, then
the checks. It reads the reshaped grammar, so its work changed. The first reshaping
gave a text run rules of its own (`run`, `piece`) and cost it 5% to 23% on the documents
that are mostly text, 110 → 85 on `large.plist` and 171 → 140 on `huge.xml`, a reduction
per rule per piece. Writing the pieces into the productions of `content` and `more`
took the count back to what it was, and the table above is that grammar. `medium.svg`'s
+15.5% is attributes: a tag is one production now where an empty one and a pair each
had their own.

**Receipts:** `xmlagree` clean on 8 documents and 1,600 damages, events against
quick-xml, streaming and the grammar path. 22 seeded mutants in `syntax.rs`, the two
walks and `checks.rs`: 16 caught by the suite at first, 4 only by `xmlagree`, and 2
survived, a processing instruction with no target and `validate` not checking
attributes, both because the suite compared the paths with each other and nothing said
a trap must be refused. With that assertion and six more traps the suite catches 21 and
the table in `syntax.rs` the last, a second DOCTYPE read as an element, which is
refused either way and only says something else. The assertion also found three
documents filed as traps since before modes: `<a>></a>`, `<a>/></a>` and `<a>--></a>`
read, content being raw. No floor was measured. All one M4 Max.

## Derived XML readers on real documents (2026-11-12, M4 Max, parso-plan-lab)

`#[derive(ReadXml)]` read a struct's children in declaration order, one of each or a
`Vec` last, with no text beside attributes. Of the lab's eight documents that fit the
two rpm files, and the other six were read only through the `Any` capture. It now takes
children by name in whatever order they come, with `Option`, `#[xml(text)]`, attributes that
may be missing, unasked children passed over, and enums by tag (docs/typed.md, rung 4).
Three of the six read as derived structs:

- `sample_rss.xml`, a feed: channel and items, ten fields of an item of which four are
  missing from some items, text in CDATA, most children not asked for.
- `large.plist`, a property list: every value one of seven elements, so the children
  are an enum and a dict is `Vec<PlistValue>`, keys and values in turn.
- `gigantic.svg`, a drawing: six kinds of element under the root and four under a
  group, each kind repeated with the others between.

Each is held to quick-xml's serde reader on the same type, `agree_xml` in the lab's
`typed`. The feed and the drawing are equal. The property list is equal but for one
string, `Open `, whose trailing space quick-xml drops and parso keeps, the document
having it; the lab compares up to whitespace at the ends of strings and prints how many
strings that touched.

MB/s, median of 5 runs of 15 passes, one binary:

| document | events | typed | any | quick-xml events | quick-xml serde |
|---|---:|---:|---:|---:|---:|
| `sample_rss.xml` | 1,450 | 1,076 | 765 | 2,882 | 797 |
| `large.plist` | 551 | 373 | 246 | 1,046 | 280 |
| `gigantic.svg` | 4,887 | 4,137 | 4,566 | 23,218 | 1,322 |

`typed` and `quick-xml serde` are the same work, one type from one document, and typed
is 1.35×, 1.33× and 3.1× of it. `any` is not the same work: it keeps every node and
decodes no number, which is why it is ahead on the drawing, where nearly everything is
attributes the struct parses as `f64`. quick-xml's event reader stays 1.9× to 4.8×
ahead of parso's events, as it was.

**The readers that were there.** The derive is rewritten, so the two rpm structs now
go through the by-name loop, and `RpmChange`, text beside two attributes, is derived
where it was written by hand. Against the last commit by `parso-plan-lab/ab.py`, four
link layouts a side, 3 rounds of 15 passes: `rpm_primary.xml` typed 555 → 558 (+0.5%,
the last commit's layouts 1.1% apart) and `rpm_other.xml` 569 → 577 (+1.4%, 0.9%), so
the by-name loop costs them nothing. Events and the grammar path, which this commit
doesn't touch, are within −0.5% to +2.7% on all eight. The first build of this lost
5.8% on `rpm_other.xml`: `#[xml(text)]` gathered the text in a `String` and then parsed it
through `HeadValue::parse_attr`, which for a `String` field is a copy; `from_text` hands
the buffer over.

**`any` did get slower on two documents.** The first measurement, one layout a side,
had `libreoffice_document.fodt` at −5.7% and `medium.svg` at −4.7% and couldn't tell
that from a link layout. Four layouts can: 526 → 502 (−4.6%, spread 1.0%) and
1,008 → 972 (−3.6%, spread 1.8%), in the best layout as in the median, with the other
four within ±0.4%. The cause is in the binaries: before, `Typed::element::<Any>` was 992
bytes and called `body_and_end::<Any>`, 3,500 bytes with the capture loop `mixed` in
it; after, the inliner folds all of it into `element`, 3,548 bytes. No line of that path
changed; the driver gained a field and the lab three more readers of the same source.
It is not the lab's order of work either: with the three new documents taken out of
the run the two rows stay where they are. Forcing `mixed` out of line was tried and is
a trade, not a fix, against this commit with four layouts: `medium.svg` +2.9% and the
office document +3.8%, `large.plist` −2.6% at a spread of 1.6%, `huge.xml` −1.8% and
`sample_rss.xml` −2.5% inside theirs. So it is left as the inliner has it, and what
`any` reads on a document is good to about ±4% across commits that don't touch it.

**What it doesn't do.** A name is matched as written, prefix included, where quick-xml
matches the local name; so the lab's feed types name no child whose local name two
elements share, since quick-xml would call it a duplicate. `huge.xml` and `medium.svg`
could be derived and aren't, being more schema than a lab wants; the office document
mixes text with elements and is what `Any` is for. No field takes every child whatever
its name, and there is no `deny_unknown`.

**Receipts:** `parso-xml/tests/typed.rs` reads 3,000 generated documents as what the
generator wrote, children shuffled, optional ones there or not, unasked ones and
comments among them, text cut into runs with CDATA and references, one in ten also
through the streaming driver at a window of 1 to 256 bytes; fourteen refusals pinned
with their byte and path. 23 seeded mutants in `typed.rs` and the derive, all caught by
that suite. Thirteen compile-time refusals and the emitted shapes pinned in the macro
crate. All one M4 Max.


## JSON readers on steps (2026-11-12, M4 Max, parso-plan-lab)

The JSON readers no longer write the order they read a production in. The derive, the
DOM and the driver calls stand at positions of `json_grammar::steps` and move on by
reading what the grammar has there (docs/parser-plan.md), so a reader that forgets a
`:` or reads a `]` twice doesn't compile. Positions are zero-sized and every step is
one compare the reader made anyway, so this should cost nothing. The table is there to
show whether it does.

`python3 parso-plan-lab/ab.py 9c5b121 . --docs 'json$' --stages typed,walk`: four link
layouts a side, 3 rounds of 15 passes, MB/s at the median layout, `spread` the base's
own four layouts.

| typed | 9c5b121 | this commit | median | best | spread |
|---|---:|---:|---:|---:|---:|
| `twitter` | 1882 | 1878 | −0.3% | −1.6% | 4.1% |
| `twitterescaped` | 1136 | 1130 | −0.5% | −0.7% | 2.5% |
| `citm_catalog` | 1994 | 1924 | −3.5% | −1.0% | 4.1% |
| `canada` | 708 | 696 | −1.6% | −2.2% | 3.3% |
| `numbers` | 828 | 836 | +1.0% | +1.1% | 0.4% |
| `mesh` | 830 | 834 | +0.5% | +0.0% | 1.5% |
| `mesh.pretty` | 1300 | 1290 | −0.8% | +1.8% | 4.8% |
| `github_events` | 2250 | 2238 | −0.5% | +0.0% | 4.1% |
| `random` | 792 | 820 | +3.5% | +3.3% | 1.4% |

No document is slower past its spread in this run, and `random` and `numbers` are
faster past theirs. `canada` is the row to read with care: three runs of this tool on
builds that differ in nothing canada reads gave −1.4%, −1.6% and −1.4% at spreads of
1.4%, 1.0% and 1.0% before this one, so it is about a percent and a half slower, at or
just past what the layouts explain. Its inner loop, a number, a comma, a number, is the
same instructions as the base's; what differs outside it wasn't found. `walk`, which
these readers don't touch, read −4.2% to −0.1% in this run, within its spread on every
document but `random`, −0.7% at 0.6%.

**What did cost, and was taken out.** The first three builds lost 3.8% to 4.1% on
`canada`, 4.5% to 7.7% on `mesh` and 3.1% to 5.6% on `random`, at spreads under 2% on
most, whatever shape the steps took: the `]` accepted after the loop or inside each
arm, the first element chosen or told apart in one compare. The functions had got
smaller, `Mesh::read` 18,768 bytes to 16,576, and the assembly said why: the cursor's
`next_tok`, an index check and two loads, was a call in every loop where the base had
it inline, 54 calls from `Mesh::read` to the base's 42 and none of the base's in a
loop. It was `#[inline]` and the inliner, weighing reshaped callers, left it out. With
`#[inline(always)]` on that one function the table above is what the same readers
give. The same attribute on `text_i` moved nothing and isn't there.

**Pulling first.** A step's `take` looks at the next token and then advances. JSON's
cursor looks by pulling into a pending slot, so that was a store and a load back per
token, and the DOM read 2% to 10% slower on it in one layout. Steps gained
`pull(cur)`, a token held until the position that reads it `accept`s it; on that the
DOM was at parity and the derive was written on it from the start.

**Receipts:** fourteen mutants seeded in the driver, the DOM and the derive. Nine don't
compile: a key taken without its step (E0425), an object opened as an array (E0308),
the colon's step left out of the DOM and of the derive (E0599, no `delegated` at the
colon's position), the key's token read again as the colon (E0382), a list going on
from a place made up (E0308), an array and an object ending before their close (E0308),
a member's comma not read (E0599). Five compile and are caught by `parso-json`'s suite,
and are what types don't hold: the driver's colon not read, which is a call that owes
nobody a position, an element said read that wasn't, a `]` read from the token past it
in the DOM and in a derived `Vec`, a token pulled after a comma and dropped. `jsonagree`
is clean on 9 documents and 1,800 damages, and every message pinned in
`parso-json/tests/typed.rs` is as it was. All one M4 Max.

## XML tags on steps (2026-11-12, M4 Max, parso-plan-lab)

The two event walks asked the grammar what a token begins and read the inside of a tag
in an order of their own: `expect(K_Name)`, `expect(K_Eq)`, `expect(K_EndName)`,
`expect(K_End)`, and a loop looking for a DOCTYPE's `>`. They now read a start tag, an
end tag and a DOCTYPE on the positions of `xml_grammar::steps`
(docs/parser-plan.md, "XML's walks on the choices"), and neither compares a kind to a
constant. The batch walk keeps, for each open element, the position its `>` left, a
type of no bytes on the stack beside the name, and the end tag spends it.

`python3 parso-plan-lab/ab.py 77518a8 . --docs 'xml$|svg$|plist$|fodt$'`: four link
layouts a side, 3 rounds of 15 passes, MB/s at the median layout, `spread` the base's
own four layouts.

| events | 77518a8 | this commit | median | best | spread |
|---|---:|---:|---:|---:|---:|
| `rpm_primary.xml` | 572 | 564 | −1.2% | −1.7% | 2.1% |
| `rpm_other.xml` | 804 | 804 | −0.1% | +0.4% | 1.3% |
| `sample_rss.xml` | 1450 | 1450 | +0.0% | −0.3% | 1.0% |
| `large.plist` | 560 | 584 | +4.5% | +5.1% | 2.0% |
| `gigantic.svg` | 4889 | 4856 | −0.7% | −1.0% | 0.6% |
| `huge.xml` | 864 | 882 | +2.1% | +2.3% | 1.9% |
| `medium.svg` | 1186 | 1180 | −0.4% | −0.9% | 2.0% |
| `libreoffice_document.fodt` | 768 | 756 | −1.7% | −2.1% | 2.0% |

Six documents are within the spread, `large.plist` and `huge.xml` are faster past it,
and `gigantic.svg` is 0.7% slower at a spread of 0.6%, which is past it by a tenth of a
point on one run and is recorded as that. The readers above the events move with them
or less: derived structs −0.6% to +2.0%, all within their spreads, and `Any` −0.2% to
+1.7%, within on all six but `sample_rss`, +1.7% at 1.7%. `validate` reads the same
grammar as before, the only change to it being a label, and wasn't timed.

**Receipts:** eighteen mutants seeded in the two walks, the DOCTYPE reader and the
emission of `resumed`. Eight don't compile: an attribute's `=` not read, in either
walk (E0599), its value not read (E0599), an end tag's name not read (E0308), an empty
element kept as open (E0308), the streaming end tag resuming before the content
(E0599, no `resumed` there), a subset's `]` and a DOCTYPE's `>` not read (E0308). Ten
compile and are caught, nine by `parso-xml`'s suite and one by the macro tests: the `=`
read from the name's token, an end tag's `>` not read or fetched twice, which nothing
owes a position for at the end of a call, a token fetched and dropped, an element left
open or pushed when empty, a subset token fetched twice, a fetched token held as the
end of input, `resumed` emitted after a token. `xmlagree` is clean on 8 documents and
1,600 damages: events against quick-xml, streaming, and the grammar path. All one M4
Max.

## The tree in one pass (2026-11-12, M4 Max, parso-plan-lab)

`ast::parse_tokens` parsed to a reduce tape and folded the tape. Where one token decides
every production of a grammar it now builds the tree as it reads the kinds, the fold's
own action for a rule run where a top-down walk completes that rule's production, with
no tape (docs/parser-plan.md, "One pass where one token decides"). The lab's JSON
grammar, two rules with `sep` lists, is such a grammar.

`python3 parso-plan-lab/ab.py 4f50f29 <this> --bin tree --lab-from <this>`: both sides
built with this commit's lab, four link layouts a side, 3 rounds of 15 passes, MB/s at
the median layout, `spread` the base's own four layouts. `typed` is `parse_tokens`
from the text, scan included; `fold` is the scan, the tape parse and `ast::fold`, which
is what `typed` was before and what a grammar that isn't predictive still gets.

| document | typed, 4f50f29 | typed, this commit | median | best | spread | fold, 4f50f29 | fold, this commit | median |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `twitter` | 1335 | 1674 | +25.4% | +26.8% | 2.4% | 1337 | 1326 | −0.8% |
| `citm_catalog` | 1214 | 1438 | +18.5% | +18.2% | 3.8% | 1214 | 1230 | +1.2% |
| `canada` | 724 | 865 | +19.4% | +21.3% | 2.7% | 726 | 733 | +1.0% |
| `numbers` | 896 | 1108 | +23.5% | +24.1% | 0.3% | 896 | 902 | +0.6% |
| `mesh` | 608 | 772 | +26.8% | +28.2% | 1.3% | 612 | 610 | −0.2% |
| `github_events` | 1448 | 1778 | +22.8% | +23.7% | 0.8% | 1453 | 1453 | +0.0% |
| `random` | 750 | 936 | +24.8% | +25.7% | 0.5% | 750 | 746 | −0.4% |

The gate was that the one pass be no slower than the fold on any document, and it is
18.5% to 26.8% faster on all seven, far past every spread. The fold, whose actions
moved from the arms of one loop into methods the one pass also calls, is where it was:
−0.8% to +1.2%, within its spread (0.4% to 3.9%) on every document but `numbers`,
+0.6% at 0.4%. The tape parse alone, in the same run, −1.5% to +0.2%.

What the one pass saves is the tape, written by one loop and read by another, and the
tables' dispatch, a production being chosen by a match on one kind. What it keeps is
every allocation of the tree, which is most of the time on `canada`: the scan and the
tape parse together run at 1,400 MB/s there and the tree at 865.

**Receipts:** the tree of each of the seven documents is compared with `fold` of its
tape before anything is timed. `tests/ast.rs` holds every tree in every property to
the fold, on a grammar with every shape of sugar that one token decides and on two
that take the tape; nesting 200,000 deep and a list of 200,000 items build off the
call stack. Thirteen seeded mutants: four in the walk (nothing done where a production
completes, a rule in last position not come back from, a production's end with no
state, the recognizer made to come back too), three in the one pass (a production
ending one token on, tokens after the start rule let be, a refusal taken for a tree),
four in the actions the walk and the fold share (a value starting where it ends, a
list left back to front, a counted list an item short, a payload from the token
after), and the choice of path forced each way. Nine are caught by the tree tests and
four stop the tests' own grammars from building. All one M4 Max.

## Skipping faster: two candidates, neither kept (2026-11-12, M4 Max, parso-plan-lab)

Skipping by the grammar cost speed when it replaced counting brackets, and this rung
tried to win some back. The rule set before anything was tried: a candidate is kept
only if `walk`, a document read with every value skipped, gains more than the base's
layout spread on at least six of the nine documents and is slower on none.

Where it stands, from `ab.py 75f2aad . --docs 'json$'`, MB/s at the median of four
layouts: `scan`, finding the tokens, and `walk`, the scan and the skip.

| document | scan | walk | walk / scan |
|---|---:|---:|---:|
| `twitter` | 3255 | 2501 | 0.77 |
| `twitterescaped` | 1990 | 1656 | 0.83 |
| `citm_catalog` | 2816 | 2288 | 0.81 |
| `canada` | 2892 | 2030 | 0.70 |
| `numbers` | 2358 | 1935 | 0.82 |
| `mesh` | 2073 | 1560 | 0.75 |
| `mesh.pretty` | 2414 | 2054 | 0.85 |
| `github_events` | 3622 | 2801 | 0.77 |
| `random` | 2396 | 1685 | 0.70 |

**More reads in a state.** The emitted recognizer reads up to `INLINE_READS` kinds past
a state's own before it goes back to its dispatch loop, and it was 2. `walk` against
the same commit with 3 and with 4, four layouts each, the base's spread after:

| document | 3 reads | 4 reads | spread (3) | spread (4) |
|---|---:|---:|---:|---:|
| `twitter` | +2.7% | +5.8% | 2.8% | 3.1% |
| `twitterescaped` | +2.3% | +4.1% | 2.3% | 2.4% |
| `citm_catalog` | +0.2% | −1.4% | 1.5% | 2.7% |
| `canada` | −0.1% | −1.6% | 1.3% | 0.6% |
| `numbers` | +1.4% | +2.2% | 0.7% | 0.3% |
| `mesh` | +1.9% | −0.7% | 5.1% | 1.1% |
| `mesh.pretty` | +3.0% | +0.6% | 6.2% | 3.1% |
| `github_events` | +4.1% | +4.2% | 1.3% | 3.9% |
| `random` | −1.5% | +6.8% | 2.4% | 5.5% |

With 3, two documents gain past their spread. With 4, five do, and `canada` is 1.6%
slower at a spread of 0.6%, for a binary 95 KB larger. Neither is six with none slower,
so the constant stays 2.

**A table tier.** One indexed load per token, `T[state][kind]`, giving the next state
and whether to push or pop, in place of a `match` on the state with a `match` on the
kind inside. It wasn't emitted. `parso-plan-lab/src/bin/skiptier.rs` has JSON's table
written by hand, ten states and no entry doing more than one thing, which is the best
a tier could emit for it, and times it against `skip_value` over the same kinds,
already scanned. Nanoseconds a token, one layout, the second of two runs:

| document | emitted | table | table / emitted |
|---|---:|---:|---:|
| `twitter` | 0.981 | 1.414 | 1.44 |
| `twitterescaped` | 0.956 | 1.414 | 1.48 |
| `citm_catalog` | 0.997 | 0.874 | 0.88 |
| `canada` | 0.960 | 0.843 | 0.88 |
| `numbers` | 0.833 | 1.562 | 1.87 |
| `mesh` | 0.849 | 1.451 | 1.71 |
| `mesh.pretty` | 0.877 | 1.451 | 1.65 |
| `github_events` | 1.620 | 2.067 | 1.28 |
| `random` | 0.939 | 1.076 | 1.15 |

The table is 12% faster on two documents and 15% to 87% slower on seven, and the first
run agreed to within a few hundredths on all but `github_events`, 1.835 and 2.201.
These are one layout a side, and no layout moves a row by half. The reading that fits:
in the table loop the next state is loaded from an address the state before it made, a
chain a token long through a load, where the emitted code's state is in its branches
and a predictor carries it; on `numbers`, where one token in two is a comma and the
pattern never varies, the emitted code runs at 0.83 ns a token and the table at 1.56.
Where the table wins, `canada` and `citm_catalog`, wasn't looked into.

So strict skipping stays where it is: `walk` is 0.70 to 0.85 of `scan`, about a
nanosecond a token, and neither a wider state nor a table changes that by the measure
set for it. Both skips were held to one verdict and one stopping place on each of the
14 JSON documents and on 300 damaged copies of each one's kinds before timing. No
library code changes with this.

## Writers spelled by the lexer (2026-11-12, M4 Max, parso-plan-lab)

The JSON writers spelled their own punctuation, `out.push(',')`, in four files. They
now take each token's text from `json_grammar::spelling`, which the grammar emits from
the lexer's rules, through `spell!`. The lab's `typed` gained three rows for it, MB/s
by the bytes written: `write-dom`, a `Value` through `WriteJson`; `write-ser`, a
`serde_json::Value` through parso's serializer; `serde-write`, the same tree through
`serde_json::to_string`, which this change doesn't touch and is there as a control.

`write-dom` against 2c85cac by `ab.py --stages write-dom,write-ser,serde-write`, four
layouts a side, at the median layout, in three forms: `push_str` of the constant; a
function, `#[inline(always)]`, pushing a `char` when the length is one; and the macro
that is kept, which makes that `char` in a constant. The base's spread is for the last
run, as are the two columns after it.

| document | base MB/s | `push_str` | function | macro | spread | `write-ser` | spread | `serde-write` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `twitter` | 2158 | −1.2% | −2.6% | −0.7% | 2.2% | +0.2% | 0.8% | −0.5% |
| `twitterescaped` | 2150 | −0.9% | −2.4% | −0.6% | 2.2% | +0.1% | 1.1% | +0.4% |
| `citm_catalog` | 1712 | −2.1% | −1.5% | −0.1% | 5.1% | −0.7% | 1.8% | −1.3% |
| `canada` | 4162 | −13.0% | −6.0% | −5.7% | 0.6% | −0.9% | 2.3% | +0.4% |
| `numbers` | 3022 | +1.9% | −1.4% | −1.6% | 1.0% | −1.1% | 3.9% | +0.2% |
| `mesh` | 1790 | −22.0% | −1.8% | −4.6% | 4.6% | −1.8% | 2.2% | −0.1% |
| `mesh.pretty` | 2245 | −21.1% | +1.5% | −2.9% | 3.6% | +1.7% | 3.0% | −0.2% |
| `github_events` | 2377 | −0.9% | −0.9% | +0.3% | 1.3% | +0.4% | 1.3% | +0.2% |
| `random` | 1351 | −0.4% | −1.2% | −0.2% | 2.7% | +0.3% | 1.7% | +0.9% |

`push_str` of one byte is the cost: 13% to 22% on the three documents that are arrays
of numbers, a comma a number. In the same run `serde-write` moved +13.2% and +12.3% on
the two `mesh` documents and −6.2% on `citm_catalog`, in code nobody changed, at
spreads of 0.9%, 0.6% and 2.6%, so four layouts cover less of a writer's variation
than of a reader's, and a row here is to be read with its control.

What is left on `canada`, −5.7% at a spread of 0.6%, is not the code. `Value::write`
disassembled from the first layout of each side is the same 477 lines, instruction for
instruction, and sits at `…95a8` in one binary and `…b824` in the other; the best
layout of the four is −0.7%. The function form read −6.0% there and wasn't
disassembled, so it isn't known to be worse than the macro; the macro is kept for
leaving nothing to the inliner.

Where the writers stand, the macro's side of that run:

| document | `write-dom` | `write-ser` | `serde-write` |
|---|---:|---:|---:|
| `twitter` | 2143 | 1814 | 1852 |
| `twitterescaped` | 2138 | 1810 | 1857 |
| `citm_catalog` | 1711 | 1084 | 1608 |
| `canada` | 3923 | 212 | 1270 |
| `numbers` | 2974 | 234 | 888 |
| `mesh` | 1708 | 270 | 658 |
| `mesh.pretty` | 2179 | 273 | 654 |
| `github_events` | 2384 | 2102 | 1748 |
| `random` | 1348 | 1191 | 1400 |

`write-ser` is at 0.17 to 0.42 of `serde-write` on the four documents of floats, and
that is `write_f64`, core's shortest round trip through a `String` of its own; the DOM
keeps a number's text and doesn't format. It was so before this change and is a rung
of its own, as docs/writejson.md already has it.

## One XML walk for both: tried, not kept (2026-11-12, M4 Max, parso-plan-lab)

`events.rs`, the walk over a lexed document, and `stream.rs`, the one over windows of
a stream, each read a start tag, an end tag and the dispatch on a token's kind in code
of their own, the same steps in the same order. The rule set before trying: one walk
written once is kept only if `events` stays within the base's layout spread on all
eight documents and the streaming differential is unchanged.

What was tried: a trait `Walk<'b>` for what differs, a token and how it is fetched,
what a fetch can halt with (an error, or over a window the want of more input), a
token's text, what is kept of an open element and what gives the place its end tag is
read from (the batch walk pops the position its `>` left, the stream says `resumed()`),
the text run and what follows a DOCTYPE; and generic `event`, `start_tag` and
`end_tag` over it, 174 lines, with `EventCursor` and a `StreamEvents` with its window
as the two implementations. It was right: parso-xml's 52 tests green in each form and
xmlagree clean on the eight documents and 1,600 damages. It was 33 lines more than the
two walks it replaced, 373 in for 340 out.

`events` against 0b46b33 by `ab.py 0b46b33 . --stages events,typed,any`, four layouts
a side, 3 rounds of 15 passes, median layout, the base's spread of that run in
brackets. Four forms, each found by reading what the last one compiled to:

1. as first written, the walk making an `Event` and each caller wrapping it,
   `.map(Some)` and `.map(EventStep::Event)`;
2. the event made in the caller's own type, an associated `Out`, so it is built where
   it is returned;
3. `start_tag` and `end_tag` `#[inline(always)]`: the base's `next_event` is one
   function of 4,556 bytes with the tag inside, and form 2 had `walk::start_tag` as a
   call of 1,848;
4. form 3 with `EventCursor::text` inlined and the repeated-attribute check a loop:
   form 3 had left `text` a function of 112 bytes called a token and `Iterator::any` one
   of 204 called an attribute, both inside `next_event` in the base.

| document | base MB/s | 1 | 2 | 3 | 4 |
|---|---:|---:|---:|---:|---:|
| `rpm_primary` | 568 | −5.7% (1.2%) | −3.8% (0.2%) | −9.4% (1.4%) | −4.5% (1.1%) |
| `rpm_other` | 808 | −3.5% (1.5%) | −3.7% (1.5%) | −8.1% (2.0%) | −4.2% (1.5%) |
| `sample_rss` | 1468 | −7.2% (1.6%) | −4.3% (1.6%) | −5.8% (1.5%) | −4.6% (2.6%) |
| `large.plist` | 592 | −8.8% (1.7%) | −4.1% (2.1%) | −3.1% (1.4%) | −3.8% (2.7%) |
| `gigantic.svg` | 4856 | −0.8% (0.1%) | −0.4% (0.3%) | −3.2% (0.3%) | −1.1% (0.2%) |
| `huge` | 886 | −7.3% (2.2%) | −5.1% (2.9%) | −4.5% (0.7%) | −3.0% (3.6%) |
| `medium.svg` | 1175 | −1.5% (1.6%) | −1.3% (1.8%) | −10.2% (1.5%) | −4.0% (0.9%) |
| `libreoffice` | 755 | −4.6% (1.3%) | −3.0% (0.7%) | −7.3% (1.6%) | −3.4% (1.2%) |

Seven of eight past the spread in forms 1, 2 and 4, all eight in form 3, and no form
within it on more than one. Form 4 has the same functions out of line as the base,
`next_token`, `peek`, `attr_value`, `expand_entity` and the cold `refused`, in a
`next_event` of 4,292 bytes to the base's 4,556, and is still 1.1% to 4.6% slower on
the seven past their spread; what is left inside that one function wasn't found. Form 4's other rows:
derived structs `rpm_primary` −4.1% (1.1%), `rpm_other` −3.4% (2.2%), `sample_rss` −3.5% (1.7%), `large.plist` −1.4% (1.3%), `gigantic.svg` −0.6% (0.7%); `Any` `sample_rss` −0.9% (1.6%), `large.plist` −0.2% (1.6%), `gigantic.svg` −1.1% (0.4%), `huge` −0.9% (2.2%), `medium.svg` −2.3% (2.8%), `libreoffice` −2.1% (1.4%).

So the two walks stay two. What already holds them together is unchanged: one
`syntax.rs` for what a token begins and for the DOCTYPE, the steps' types for the
order inside a tag, `checks.rs` for what no grammar says, and the differential, which
is what would catch them parting.

## Numbers and escapes (2026-11-12, M4 Max, parso-plan-lab)

Where the typed read stood against serde_json, one run: ahead by 11% to 16% on the
documents of objects and plain strings, behind by 10% to 26% on the four of floats and
by 16% on `twitterescaped`. This is what those two were made of and what was done.

**What a float costs, alone.** `numstr` converts the number texts of a document,
already found, best of 25 passes after 300 ms of work, nanoseconds a float; two runs:

| document | digits | `str::parse` | `parse_f64` | fast-float2 | lexical-core |
|---|---|---:|---:|---:|---:|
| `canada` | 17 | 9.70, 10.54 | 10.55, 10.48 | 8.59, 8.49 | 8.05, 8.65 |
| `numbers` | 12 | 6.67, 6.83 | 4.24, 4.27 | 5.29, 5.09 | 4.93, 5.06 |
| `mesh` | 12 | 6.97, 7.24 | 4.07, 4.20 | 5.29, 5.18 | 5.15, 5.07 |
| `mesh.pretty` | 17 | 8.59, 8.91 | 7.81, 7.91 | 6.12, 6.15 | 6.33, 6.10 |

`parse_f64` is new: a number of at most seventeen bytes after its sign, whose digits
are an integer of at most 2^53 and whose power of ten is at most 22 either way, is one
multiplication or one division of two exact doubles, read in one pass with eight
digits of the fraction at a time; every other number is `str::parse`'s. It is the
fastest of the four on twelve digits. On seventeen it is `str::parse`, which is within
a fifth of the two crates, so no other conversion would have bought much there, and
none was written. The figures are with the exact case inlined; it was then put out of
line, below.

**What a float costs in a read.** `floatparts`, nanoseconds a float, best of 40:
`scan` finds the tokens, `skipped` reads the document skipping every value, `kept`
reads it into the document's vectors taking each number's token and converting
nothing, `f64` converts.

| | `scan` | `skipped` | `kept` | `f64` | serde_json | serde_json, `float_roundtrip` |
|---|---:|---:|---:|---:|---:|---:|
| `numbers`, 15.0 bytes a float | 5.73 | 7.01 | 8.49 | 14.94 | 10.69 | 12.49 |
| `canada`, 20.3 bytes a float | 6.33 | 9.76 | 17.66 | 31.03 | 24.31 | 36.00 |

(The last column and its `f64`, 14.80 and 29.27, are another build's run.) On
`canada` eight of the thirty-one nanoseconds are the vectors, a `Vec<f64>` a point,
and thirteen the conversion; read as `(f64, f64)` a point it is 21.88. serde_json is
ahead there by not rounding: without `float_roundtrip` it reads 11,975 of `canada`'s
111,080 floats to other bits than `str::parse` does, and with it none, at 36.00 to
parso's 29 to 31. On `numbers` serde_json's default is right on all 10,001 and is
still ahead, reading a number's digits once where parso finds the token and then
reads it.

**What an escape costs.** The body of every string with a backslash, `unescape`
against itself before, nanoseconds a byte: `twitter` 0.737 to 0.286, where an escape
is a `\"` or a `\n` in text, and `twitterescaped` 0.856 to 0.527, where the text is
`\uXXXX` a character, 31,818 of them in 209,766 bytes. It went `char` by `char` and
pushed each; it now copies what stands between two backslashes as one run, finds the
next eight bytes at a time, and reads four hex digits through a table with one test.
A plain string, the copy included: 16.08 to 14.39 ns on `twitterescaped`'s, 14.7 bytes
each, of which the copy alone is 11.

**The read.** `typed` against 5bfb6c5 by `ab.py --stages typed,serde-typed`, four
layouts, 3 rounds of 15 passes, MB/s at the median layout, the base's spread, and
serde_json in the same run:

| document | 5bfb6c5 | now | | spread | serde_json | parso / serde |
|---|---:|---:|---:|---:|---:|---:|
| `twitter` | 1911 | 2029 | +6.2% | 2.2% | 1882 | 1.08 |
| `twitterescaped` | 1132 | 1253 | +10.7% | 2.0% | 1321 | 0.95 |
| `citm_catalog` | 1934 | 1954 | +1.0% | 5.2% | 1710 | 1.14 |
| `canada` | 696 | 696 | +0.0% | 1.4% | 764 | 0.91 |
| `numbers` | 836 | 948 | +13.3% | 0.5% | 1166 | 0.81 |
| `mesh` | 838 | 919 | +9.6% | 2.2% | 955 | 0.96 |
| `mesh.pretty` | 1326 | 1360 | +2.6% | 3.4% | 1460 | 0.93 |
| `github_events` | 2252 | 2322 | +3.1% | 4.7% | 1966 | 1.18 |
| `random` | 830 | 883 | +6.3% | 2.7% | 741 | 1.19 |

The four float documents are from the run of the final form, the other five from the
run before it, whose only difference is the next paragraph's and no float of theirs.
serde_json moved −2.0% to +2.0% across the two.

Two things cost `canada` and were found by it. With eighteen bytes let into the exact
case whatever the first, it read 5.2% slower at a spread of 2.2%: half its numbers
have no sign and are eighteen bytes of seventeen digits, and each ran the case to its
end to be refused. With the sign counted out and the case inlined it was still −1.4%,
−1.0% and −2.3% in three runs at spreads of 0.6%, 0.9% and 0.9%; out of line it is
+0.0%, for `numbers` at +13.3% where it had +15.3% and `mesh` at +9.6% where it had
+12.4%. Out of line is kept, none slower being the rule.

What is left: `numbers` at 0.81 of serde_json and `canada` at 0.91 of a serde_json that doesn't round,
both the price of finding a number and then reading it; a conversion in the scan's
own pass is the rung that would take it and isn't this one. `twitterescaped` at
0.95, where a `\u` still costs about three and a half nanoseconds, a
`char` pushed each.

## Escapes chained, and indents by the word: kept on nine documents, lost on nine more (2026-11-13, M4 Max, parso-plan-lab)

Two things the batch scan did a call at a time or a byte at a time. `twitterescaped` is
`\uXXXX` a character, each sending the string arm back to `find_any_of` to be handed
the byte it stood on; and whitespace is stepped over by a table a byte at a time, where
`citm_catalog` is 71% whitespace in runs of 17 to 29 and `mesh.pretty` 52% in runs of
10. Everything is `ab.py` against 37339aa, four layouts, 3 rounds of 15 passes, median
layout with the base's spread after, MB/s.

**Kept: a string's escapes are chained.** After an escape the arm asks the next byte
itself, and only one that isn't the mark goes back to the body skip. It is in the one
emitter of the structural string arm, for any `lexer!` whose delimited token has
escapes. On the nine documents the lab has structs for, `scan` and `typed`:

| document | scan, base | scan | Δ (spread) | typed, base | typed | Δ (spread) |
|---|---:|---:|---:|---:|---:|---:|
| `twitter` | 3,168 | 3,212 | +1.4% (7.6%) | 1,964 | 1,942 | −1.1% (2.2%) |
| `twitterescaped` | 1,977 | 2,822 | +42.7% (3.2%) | 1,232 | 1,519 | +23.2% (1.8%) |
| `citm_catalog` | 2,779 | 2,808 | +1.1% (8.7%) | 1,932 | 1,956 | +1.2% (4.9%) |
| `canada` | 2,866 | 2,880 | +0.5% (0.5%) | 698 | 697 | −0.1% (1.3%) |
| `numbers` | 2,350 | 2,360 | +0.4% (1.3%) | 949 | 948 | −0.1% (0.5%) |
| `mesh` | 1,990 | 2,078 | +4.4% (13.3%) | 924 | 922 | −0.1% (7.2%) |
| `mesh.pretty` | 2,450 | 2,650 | +8.2% (10.0%) | 1,312 | 1,367 | +4.2% (5.8%) |
| `github_events` | 3,682 | 3,710 | +0.7% (2.7%) | 2,312 | 2,340 | +1.2% (2.4%) |
| `random` | 2,381 | 2,380 | −0.0% (4.0%) | 880 | 882 | +0.2% (1.5%) |

and on nine nothing was tuned on, which the lab now has as rows of their own, the scan
and the DOM with serde_json's DOM as the control (within −1.1% to +0.5% throughout):
five more of simdjson's examples, and four made from the ones above, `citm_catalog`
indented by tabs, with `\r\n` line ends, and it and `twitter` with every gap taken out:

| document | scan Δ (spread) | dom Δ (spread) |
|---|---:|---:|
| `apache_builds` | −0.1% (0.9%) | +0.4% (2.1%) |
| `gsoc-2018` | +3.3% (1.1%) | +2.1% (1.6%) |
| `instruments` | −0.1% (3.7%) | +1.2% (2.1%) |
| `marine_ik` | +0.3% (2.0%) | +0.6% (1.3%) |
| `update-center` | −0.8% (1.8%) | +0.7% (2.0%) |
| `citm_catalog.tabs` | +3.6% (8.1%) | +2.7% (2.5%) |
| `citm_catalog.crlf` | +3.2% (4.0%) | +1.8% (2.8%) |
| `citm_catalog.min` | +7.6% (8.3%) | +2.0% (2.6%) |
| `twitter.min` | +0.0% (6.0%) | +0.0% (3.7%) |

The eight XML documents, whose lexer has no such arm, moved −0.6% to +1.3% on
`scan-struct`, `events` and `typed`, each within its spread. So one document gains 43%
on the scan and 23% read, and none of twenty-six is slower past its spread.

**Not kept: an indent taken eight bytes at a compare.** It was committed once, in
de946b0, as a second scan chosen by a document's first line end, having passed the
house rule on the nine documents: `citm_catalog` +48.0% scan and +29.6% typed,
`mesh.pretty` +5.9% and +3.3%, none slower. Two things were wrong with it that the nine
couldn't show. It was made of them: the word compared against was eight spaces, the
choice was two spaces after a line end within 64 bytes of a document of a kilobyte, and
it went around the planner, which makes every other speed choice. And it had been run
on nothing else. Run on the nine held-out documents, the same commit:

| document | scan Δ (spread) | dom Δ (spread) |
|---|---:|---:|
| `apache_builds` | −11.7% (0.7%) | −5.8% (0.8%) |
| `gsoc-2018` | +5.4% (0.8%) | +3.3% (1.2%) |
| `instruments` | +12.4% (1.8%) | +5.2% (2.1%) |
| `marine_ik` | +8.5% (3.8%) | +3.4% (2.3%) |
| `update-center` | −3.2% (3.1%) | −0.7% (2.7%) |
| `citm_catalog.tabs` | +0.5% (12.8%) | +0.3% (3.6%) |
| `citm_catalog.crlf` | +54.1% (5.3%) | +22.6% (2.6%) |
| `citm_catalog.min` | +1.8% (13.1%) | +0.9% (3.7%) |
| `twitter.min` | −0.7% (4.0%) | +0.2% (1.9%) |

`apache_builds` is indented by two to six spaces with a space either side of a colon,
and for an indent that short a word loaded, compared and counted is more than the two
or three steps of the table it replaces. Made a planner decision, `ws_skip`, in one
scan with the word compared against the lexer's own whitespace, it was tried in two
forms and lost in both:

| document | which bytes of the word are any whitespace: scan, typed or dom | how many bytes of the word repeat one whitespace byte, the longest taken: scan, typed or dom |
|---|---:|---:|
| `twitter` | −28.0% (5.0%), −18.4% (1.3%) | −3.4% (3.5%), −3.4% (3.6%) |
| `citm_catalog` | −11.1% (6.8%), −7.5% (2.5%) | +19.9% (10.0%), +11.6% (9.2%) |
| `mesh.pretty` | −39.4% (9.4%), −26.4% (6.9%) | −13.4% (14.8%), −5.5% (8.7%) |
| `github_events` | −31.1% (5.0%), −21.7% (4.2%) | −9.2% (4.0%), −5.9% (4.0%) |
| `apache_builds` | −42.7% (0.6%), −24.1% (1.7%) | −19.6% (3.3%), −9.5% (4.6%) |
| `instruments` | −30.5% (4.9%), −15.1% (3.2%) | −6.2% (5.4%), −3.3% (4.7%) |
| `update-center` | −5.2% (2.7%), −0.1% (4.0%) | −6.1% (5.1%), −1.4% (4.4%) |
| `citm_catalog.tabs` | −43.8% (14.9%), −22.3% (4.4%) | −9.7% (15.6%), −4.3% (7.5%) |
| `citm_catalog.min` | −8.2% (10.4%), −2.9% (2.0%) | −9.3% (9.5%), −1.8% (3.4%) |

The first is four operations a whitespace byte in a chain the next position waits on,
and the table loop, a byte a cycle with nothing waiting, is faster than it even on
`citm_catalog`. The second is an XOR and a count a whitespace byte, none waiting on
another, and wins where indents are deep and loses where they aren't; both cost
`update-center` and `citm_catalog.min`, which have no whitespace to skip, 5% to 9% of
the scan by being in its loop. Earlier, with spaces alone in the one scan: a byte, a
byte, then words, `mesh` −3.2% (1.0%) with `citm_catalog` +50.7%; the word step inside
the table loop, `mesh` −10.5% and `random` −10.4%; a line end asked before the loop,
`canada`, which has no whitespace, −11.3% to −18.6%. So the skip is out, the scan's
whitespace is the table loop it was, and de946b0's second scan is gone with it. What
would take an indent without these costs is whitespace found a block at a time before
the tokens are, simdjson's way, another scanner than this one; the lab's mask source,
tried before this, was slower than the batch scan on every document but one.

**Receipts.** `the_scan_is_the_table_engines` in parso-json's suite: 6,000 token soups
of 1,100 bytes, indents of 0 to 40 spaces with tabs and `\r\n`, escapes chained one to
four, wrong ones and ones cut by an end left anywhere past the first kilobyte, held to
the table engine's spans, kinds and error. The macro tests pin the chain as emitted.
Five seeded mutants in the chain, each caught by parso-json's suite with the macro
tests left out, one of them by never ending.

## MessagePack on a counted lexer (2026-11-14, M4 Max, parso-plan-lab)

The first figures for `parso-msgpack`, against `rmp-serde` for structs and `rmpv` for a
tree. The documents are the JSON corpus transcoded in memory (`msgpack_of`: `serde_json`'s
tree through `to_vec_named`), the structs the JSON rows' own, deriving both formats. One
layout, 51 passes, MB/s, **on a machine that had other work on it**: read the ratios, which
are within one run, and take the absolute figures as rough. Nothing here went through
`ab.py`; a difference under a tenth is not established.

Where it started (cf62310), 15 passes: `typed` was 0.24 to 0.60 of `rmp-typed`, with `scan`
level with `rmp-skip`. The loss was above the lexer: UTF-8 checked on every key, four calls
a value each returning fifty-six bytes through memory, a 128-bit integer for every number.

Where it is (1e06825):

| document | scan | walk | typed | rmp-skip | rmp-typed | typed / rmp | write / rmp |
|---|---:|---:|---:|---:|---:|---:|---:|
| `numbers` | 3,631 | 3,625 | 3,339 | 2,463 | 2,232 | 1.50 | 0.80 |
| `twitter` | 2,324 | 2,245 | 1,717 | 1,831 | 1,642 | 1.05 | 1.02 |
| `github_events` | 3,126 | 2,975 | 2,304 | 3,013 | 2,501 | 0.92 | 1.05 |
| `random` | 1,427 | 1,325 | 589 | 1,130 | 671 | 0.88 | 0.97 |
| `mesh` | 1,892 | 1,876 | 1,172 | 1,557 | 1,350 | 0.87 | 0.90 |
| `citm_catalog` | 929 | 888 | 807 | 1,137 | 1,042 | 0.77 | 1.42 |
| `canada` | 1,323 | 1,305 | 766 | 2,057 | 1,015 | 0.75 | 1.15 |

Held out, no struct, the borrowed `Value` against `rmpv`'s `ValueRef`:

| document | scan | dom | rmpv-dom | dom / rmpv |
|---|---:|---:|---:|---:|
| `update-center` | 2,200 | 1,062 | 986 | 1.08 |
| `instruments` | 1,092 | 581 | 549 | 1.06 |
| `gsoc-2018` | 10,390 | 4,961 | 4,822 | 1.03 |
| `apache_builds` | 2,070 | 1,051 | 1,074 | 0.98 |
| `marine_ik` | 1,081 | 488 | 659 | 0.74 |

**What was kept**, each a property of the reader or of every counted lexer, none of a
document: one token lexed ahead, so a value's kind is a field's read; a token of sixteen
bytes; a boxed error; keys matched as bytes; integers as `u64` or `i64`; the innermost
frame's count in the cursor itself; one table row a first byte, kind and header and what
follows, where there were two dependent lookups; and `next_plain`, the common tokens taken
inline with no call.

**Tried and not kept:** outlining the rare paths of `next_token` (opening, closing, errors)
to slim the one function called a token. Nothing moved; the frame was saved all the same.

**The target was `typed` at or above `rmp-serde` on every document, and five of twelve rows
are below 0.9 of their control.** The cause is one thing. `canada`, `marine_ik` and `mesh`
are arrays of two or three numbers, and `citm_catalog` is small maps of small integers.
Counting in the lexer makes a container's end a token, so an array of two floats is four
tokens here, opening, two floats, end, where a reader that counts for itself reads three
things; `scan` itself is 0.64 of `rmp-skip` on `canada` and 0.82 on `citm_catalog`, and a
typed read can't be faster than its scan. What would take it back is a reader that asks
the cursor for a container's items without pulling its end, which changes what a grammar
over a counted lexer sees, and is not tried. `random` at 0.88 is strings into `String`,
allocation on both sides.

Agreement, `msgpackagree`: on the seven documents and 200 seeded damages of each, the
grammar and `rmpv` agree on what is MessagePack but for the reserved `0xc1`, skipping
succeeds exactly when the grammar takes the input, and a struct both derives read is the
same struct: 0 disagree of 1,400. `rmp-serde` reads 36 that parso refuses, each for bytes
after the value, which `from_slice` does not look at and `read` refuses. Before keys were
matched as bytes it was 49, the other 13 being keys that are not UTF-8.

## Ends waived, the reader emitted, and a measure a loaded machine doesn't move (2026-11-14, M4 Max, parso-plan-lab)

**This section replaces the one b747d9e put here, which was wrong.** That one read cycles
with no account of which cores ran the work, on an afternoon when the scheduler put the lab
on efficiency cores. It said `numbers` was 0.61 of `rmp-serde` where the section above has
1.50, called the section above wrong, and gave as the cause that is left a chain of loads
from one token's place to the next. On performance cores `numbers` is 1.37 at that
revision, the section above was right to within the load it warned of, and the chain is an
efficiency core's: there the same instructions took 2.2 cycles a byte where a performance
core takes 1.1, while `rmp-serde`'s took 1.6 on both. An efficiency core takes more cycles
for the same instructions and not by one factor for every kind of code, so a ratio of two
readers measured there is not their ratio anywhere else.

**The measure.** MB/s by the clock moved threefold between two runs of one binary that day.
`LAB_INS=1 typed CORPORA PASSES` prints, in place of MB/s, instructions a byte, the least of
the passes; cycles a byte, the least of the passes that a performance core did all of; and
how many passes those were. All from `proc_pid_rusage`, no root: `ri_instructions`,
`ri_cycles`, and `ri_pinstructions` to tell whose they were. Where no pass was a performance
core's the cycles are marked `E` and are not to be compared with anything. Instructions
repeat to four digits whatever the machine is doing. Cycles on performance cores repeat to
two or three parts in a hundred. Lower is better in both.

**Three revisions**, 9 passes, the less of two or three runs, every pass on a performance
core: 94154ab, where the section above ends; b747d9e, ends waived; and the reader `parser!`
emits in place of the one written by hand. `typed` against `rmp-typed` on the tuned seven,
`dom` against `rmpv-dom` on the five held out. The ratio is the control's cycles over ours,
so above one is ahead of it.

| document | in/B start | in/B waived | in/B emitted | in/B control | cy/B start | cy/B waived | cy/B emitted | cy/B control | ratio start | ratio waived | ratio emitted |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `numbers` | 9.32 | 9.43 | 8.65 | 6.98 | 1.23 | 1.25 | 1.09 | 1.68 | 1.37 | 1.34 | 1.54 |
| `twitter` | 10.11 | 10.08 | 9.53 | 11.13 | 2.31 | 2.33 | 2.25 | 2.47 | 1.07 | 1.06 | 1.10 |
| `github_events` | 7.21 | 7.33 | 7.11 | 7.75 | 1.73 | 1.75 | 1.69 | 1.66 | 0.96 | 0.95 | 0.98 |
| `random` | 32.56 | 32.21 | 31.25 | 28.57 | 6.54 | 6.43 | 6.12 | 5.74 | 0.88 | 0.89 | 0.94 |
| `mesh` | 23.76 | 23.32 | 21.90 | 14.94 | 3.38 | 3.32 | 3.01 | 2.97 | 0.88 | 0.89 | 0.99 |
| `citm_catalog` | 29.22 | 26.87 | 26.05 | 21.17 | 4.93 | 4.81 | 4.67 | 3.76 | 0.76 | 0.78 | 0.81 |
| `canada` | 38.17 | 35.94 | 35.03 | 29.15 | 5.43 | 4.97 | 4.80 | 3.89 | 0.72 | 0.78 | 0.81 |
| `update-center` | 19.17 | 18.37 | 18.14 | 20.69 | 3.83 | 3.55 | 3.43 | 4.09 | 1.07 | 1.15 | 1.19 |
| `instruments` | 40.90 | 38.83 | 37.47 | 40.84 | 6.98 | 6.53 | 6.46 | 7.27 | 1.04 | 1.11 | 1.13 |
| `gsoc-2018` | 4.19 | 4.04 | 3.96 | 4.44 | 0.79 | 0.77 | 0.71 | 0.82 | 1.04 | 1.06 | 1.15 |
| `apache_builds` | 22.39 | 20.47 | 20.97 | 19.64 | 3.93 | 3.66 | 3.64 | 3.58 | 0.91 | 0.98 | 0.98 |
| `marine_ik` | 49.13 | 46.31 | 43.45 | 36.44 | 8.29 | 7.78 | 7.58 | 6.04 | 0.73 | 0.78 | 0.80 |

**Ends waived** (b747d9e, docs/counted.md). A reader takes a container's count from its
opening and reads that many items, and the lexer hands out no end token for it, counting on
as before. Worth 5% to 9% of the instructions on the documents of small containers, and by
cycles 0.72 to 0.78 on `canada`, 0.73 to 0.78 on `marine_ik`, 0.91 to 0.98 on
`apache_builds`, 0.76 to 0.78 on `citm_catalog`; nothing on arrays of plain numbers, which
have no ends to speak of. `scan`, which waives nothing, is within 0.7% in instructions. The
section above called the end as a token the one cause of every row below its control. It
was a part of it: about a third of the cycles `canada` was behind by.

**The reader emitted** (docs/reader.md). `parso-msgpack`'s cursor is the one `parser!` makes
of the grammar, with a hundred lines of MessagePack's own words on it where there were 348
by hand. It was meant to cost nothing and is ahead on every row but one: 3% to 8% fewer
instructions on the typed rows, `numbers` 1.34 to 1.54, `mesh` 0.89 to 0.99, `random` 0.89
to 0.94. The reason is one branch: the emitted `next_value` asks the grammar's choice of the
kind ahead and takes the token if it begins a value, where the one by hand tested for "no
token" first and then asked. `apache_builds` as a tree is 20.47 to 20.97 instructions a
byte, 2% more, and level in cycles; two builds of one source differed by more than that on
that row, 20.54 and 21.38, an inlining decision in `Value`'s reader that falls either way.

**Compile time**, the lab's library and `parso-msgpack` rebuilt, one run each on the loaded
machine: 1 min 44 s before and 1 min 46 s after. A first form of the emitted reader inlined
the token step at each of the several hundred places a recognizer advances, and that build
was stopped after ten minutes; `advance` is a call, and each recognizer is emitted once
with no type parameter.

**Where it stands.** Of twelve rows, nine are at 0.94 or above and five are ahead of their
control. Three are below 0.9: `citm_catalog` 0.81, `canada` 0.81, `marine_ik` 0.80, small
maps of small integers and arrays of two or three floats. On a performance core these reads
run at about seven instructions a cycle, so what is left there is instructions: 35.0 a byte
against 29.2 on `canada`. Not found yet: where in a token's path they are.

## One batch under JSON's and XML's readers (2026-11-14, M4 Max, parso-plan-lab)

JSON's reader and XML's event walk each had a cursor of its own over the document's tokens,
on a trait, `TokSource`, that nothing else was on. Both now stand on `parso_core::read::Batch`,
the whole input lexed at once under the cursor MessagePack's reader has (docs/reader.md).
Nothing here was done for a document: a token pushed back is an index where it was an
`Option` tested at every pull, and XML's walk has one regime where it had two with a test
between them at every token.

Instructions a byte, `LAB_INS=1 typed`, 9 passes, the less of two runs, b1c2184 and after.
Cycles on performance cores moved the same way and further; `scan` is the same code and the
same count on every row.

| document | stage | before | after | |
|---|---|---:|---:|---:|
| `rpm_primary.xml` | events | 43.17 | 37.94 | -12.1% |
| `rpm_other.xml` | events | 29.99 | 27.40 | -8.6% |
| `sample_rss.xml` | events | 17.04 | 14.82 | -13.0% |
| `large.plist` | events | 40.73 | 33.58 | -17.6% |
| `huge.xml` | events | 27.20 | 23.38 | -14.0% |
| `medium.svg` | events | 21.52 | 19.90 | -7.5% |
| `gigantic.svg` | events | 5.51 | 5.41 | -1.8% |
| `libreoffice_document.fodt` | events | 31.80 | 28.41 | -10.7% |
| `rpm_primary.xml` | typed | 44.59 | 39.39 | -11.7% |
| `large.plist` | typed | 58.64 | 51.03 | -13.0% |
| `twitter.json` | typed | 11.12 | 10.96 | -1.4% |
| `citm_catalog.json` | typed | 12.77 | 12.50 | -2.1% |
| `canada.json` | typed | 40.75 | 39.19 | -3.8% |
| `numbers.json` | typed | 28.50 | 27.83 | -2.4% |
| `mesh.json` | typed | 33.27 | 32.04 | -3.7% |
| `github_events.json` | typed | 9.57 | 9.35 | -2.3% |
| `random.json` | typed | 28.14 | 27.28 | -3.1% |
| `apache_builds.json` | dom | 17.88 | 17.36 | -2.9% |
| `gsoc-2018.json` | dom | 7.75 | 7.63 | -1.5% |
| `instruments.json` | dom | 23.79 | 23.04 | -3.2% |
| `marine_ik.json` | dom | 35.01 | 33.66 | -3.9% |
| `update-center.json` | dom | 22.95 | 22.30 | -2.8% |

Cycles for XML's events fell 13% to 24% on the seven documents that are not path data. No
row of the lab is more instructions than it was; MessagePack's are the same to a part in a
hundred, its reader being changed in name only.

## Where a MessagePack token's instructions are (2026-11-14, read off the disassembly)

The section before last left three rows near 0.8 of their control with the cause not found.
`read::<Vec<f64>>` in the lab's binary, the loop over an array of floats: about 78
instructions a float where `rmp-serde` has 63, and no one of them is the cause. By what they
do: the kind ahead looked up as a production and tested, 9; the cursor's place, its input,
what the container still owes and the token ahead read from memory and written back, about
15, the cursor being a struct in memory across the one call the loop has, to the token step
for what is rare; the token step itself, the row for the first byte, its header's length
against what is left, what follows it, about 20; the token's bytes sliced and their length
tested again by the float's reader, which the lexer had done, about 12; the float and the
push, 14; the rest the loop. A document of two-float arrays adds a frame pushed and popped
and an allocation an array, which the control has too.

One thing tried and not kept. A count written in the tag, `0x92` an array of two, is the same
for every token of that first byte, so the table's row can hold the count itself and no token
works it out, `CountFrom::Known`. Instructions fell on every row, 0.1% to 2.6%. Cycles fell
5% to 10% on the documents of strings and maps and rose 8% to 10% for `scan` and `walk` on
`canada`, `mesh` and `numbers`, which are floats and have no such count: one more arm in a
`match` every token goes through. A change is kept if no document is slower, so it is not in
the tree.

What would take the rest is not a change to a table: a reader for the grammar that keeps the
cursor's state in registers across the loop, which means no call in it, and a typed read
that takes a token's bytes as the lexer measured them. Neither is tried.

## Records: lines of fields into types (2026-11-14, M4 Max, parso-plan-lab)

`cargo run --release -p parso-plan-lab --bin records -- 200000 15`: 200,000 generated lines a
format, the best of 15 passes, instructions a byte, cycles a byte from passes wholly on
performance cores, and MB/s. Every reader of one format reads the same fields, converts the
same ones and is held to one sum before it is timed. The records are derived,
`parso-plan-lab/src/logs.rs`; the design is docs/record.md.

The access log, read five ways. The controls are in the bin, each written as one would
write it and none tuned; the one by hand takes one space where a record takes any run and
checks nothing it doesn't convert.

| reader | in/B | cy/B | MB/s |
|---|---|---|---|
| `#[derive(Scan)]` | 13.31 | 2.55 | 1,622 |
| `nom` 7 | 15.65 | 3.24 | 1,262 |
| `split_once` by hand | 16.80 | 3.48 | 1,168 |
| `combine` 4 | 18.04 | 3.98 | 1,015 |
| `regex` captures | 134.87 | 42.42 | 96 |

The other formats, against `regex` captures only:

| format | record in/B | cy/B | MB/s | regex in/B | MB/s |
|---|---|---|---|---|---|
| syslog | 13.95 | 3.09 | 1,372 | 149.55 | 93 |
| an enum of three shapes | 13.33 | 3.06 | 1,405 | 132.54 | 112 |
| a JSON payload a line | 34.05 | 6.06 | 683 | 148.04 | 106 |

**CSV.** 200,000 generated orders under a header, seven columns, a row about 45 bytes: two
numbers, a price, three of text and one that may be empty, one customer in six in quotes for
a comma and one note in forty with a quote written twice. Against the `csv` crate three
ways, all held to one sum: its rows as bytes with the cells converted by hand, `serde` into
a tuple by place, and `serde` into a struct by the header's names.

| reader | in/B | cy/B | MB/s |
|---|---|---|---|
| `#[derive(Scan)]`, `#[scan(csv)]`, the header in the fields' order | 28.90 | 6.04 | 670 |
| the same, the fields in another order and read by the header's names | 33.45 | 7.02 | 587 |
| `csv`, `ByteRecord` and by hand | 34.74 | 7.18 | 565 |
| `csv` and `serde`, by place | 39.02 | 7.60 | 531 |
| `csv` and `serde`, by name | 42.62 | 7.51 | 537 |

A row is dearer a byte than a log's line because it is seven fields in 45 bytes: about 180
instructions a cell, most of it the conversions. A number is passed over twice, once for
where its cell ends and once to read it, which is not looked into. Read by the header's
names a cell is some thirty instructions more, held in an `Option` until its row is whole.
The first row was 28.39 before `rows` could read by name, some 23 instructions a row less.
The mapped reader kept out of line and the iterator forced inline were each tried and gave
nothing back; where the 23 go is not found.

**A variant that isn't the line builds no error.** The enum's log was 20.09 instructions a
byte and 4.06 cycles when its variants were tried by the readers that say what is wrong, one
line in seventeen being no `Entry` and building an error for it that nobody read. Tried by
their twins that build none, 13.33 and 3.06.

**A reader a line, and its buffers.** The payload's row was 39.82 instructions a byte and
7.44 cycles. The payloads alone, each read as a document by `parso_json::read`, were 48.46
against `serde_json`'s 23.78: building the reader was 33.2 of it, and of that the two token
buffers allocated and freed were 12.3. A reader now leaves its buffers to the thread's next
one when they hold no more than 16,384 tokens, and the scan is emitted a second way,
`structural_into`, that fills buffers it is given:

| | before | after | `serde_json` |
|---|---|---|---|
| payloads alone, in/B | 48.46 | 40.97 | 23.78 |
| payloads alone, cy/B | 7.64 | 6.96 | 5.33 |
| the record's row, in/B | 39.82 | 35.26 | |
| the record's row, cy/B | 7.44 | 6.63 | |

How the scan takes its buffers mattered to documents that never use the spare ones. Filled
through two `&mut Vec`, or by value with nothing said of them, the loop was 10.69
instructions a byte on `canada.json` where it had been 10.35, and 1.7% more on `numbers`:
with the buffers made beside it the compiler knew their capacity, and without that a push
tests it. Two assertions at the head of the loop, that each buffer is empty and as large as
it was reserved, say it again, and every `scan` and `typed` row of the lab's JSON is what it
was to 0.2%. The loop inlined into both entry points was tried and not kept: `scan` the
same, every `typed` row 1% to 3% more.

**What a short document costs, looked into.** The paragraph that stood here said a short
document cost 88 instructions a token to scan against `canada.json`'s 30, and took the
document's length for the cause. It is not. Measured a kind of token at a time on documents
of one kind, the scan is 35 instructions for a token of one byte, about 54 for `true`, 80
for a string of five bytes and 87 for a number of four digits, at any length of document,
and beside them a cost a document that no token pays for: reading `true` was 527
instructions where `serde_json` takes 104, of them 201 the scan and 219 the reader made
around it and dropped. A payload of 42.5 bytes and thirteen tokens:

| instructions a payload | scan | the reader around it | the walk into the type | all | `serde_json` |
|---|---|---|---|---|---|
| before | 865 | 208 | 667 | 1,740 | 1,008 |
| after | 808 | 180 | 667 | 1,655 | 1,008 |

After is the scan taking its two buffers by reference from both entry points, where
`structural_into` took them out of the caller's, handed them over by value and put them
back, 85 instructions of moving: payloads alone 40.97 instructions a byte to 38.95 and 6.96
cycles to 5.80, the record's row 35.26 to 34.05 and 6.63 to 6.06, 0.85 of `serde_json` by
cycles where it was 0.77. The loop is the same code and `canada.json` scans at 10.35 as it
did. Of the lab's 216 rows one moved past what the controls move by, `github_events.json`
`typed`, 9.36 to 9.58: the function that walks it is byte for byte the same size in both
builds, and with `MallocNanoZone=0` both builds read it in 9.62, so it is where the
allocator puts things and not what runs.

Tried and not kept:

- tokens written by index into buffers filled to their size first, the count in a register,
  for a push's nine instructions: `canada.json` 10.35 to 10.92 and 1.40 cycles to 1.68, every
  other document more too. The loop has no register left to hold them in, and the filling is
  memory written twice;
- `Batch::new` inlined: payloads 38.95 to 38.08, and every `write` row of JSON 5% to 8% more
  instructions, `twitter` 9.79 to 10.52, by what else the compiler then chose in the crate;
- `Reader::new` and its drop inlined on top of that: 38.08 to 38.36.

What is left is the design and not a cost beside it. A document is read twice, once into
tokens and once from them, and each pass pays a token's overhead: the scan's 808 and the
walk's 667 are each most of what `serde_json` takes for both in one. On a large document the
scan's pass is the cheap one, a string's end looked for eight bytes at a time and then by
the vector; on thirteen tokens of five bytes there is nothing for that to run over. A reader
that pulls tokens as it walks would pay once, and is another reader design, which 016f773
took out of the tree.

## CBOR on the counted lexer, and what two arms cost MessagePack (2026-11-14, M4 Max, parso-plan-lab)

The first figures for `parso-cbor`, against `ciborium`. The documents are the JSON corpus
transcoded in memory (`cbor_of`: `serde_json`'s tree through `ciborium`, which is the
format's shortest form), the structs the JSON and MessagePack rows' own, deriving all three.
`typed`, 9 passes, performance cores, the less of two runs, cycles a byte:

| document | scan | walk | typed | cib-skip | cib-typed | cib / typed | cib-write / write |
|---|---:|---:|---:|---:|---:|---:|---:|
| `github_events` | 1.33 | 1.39 | 1.72 | 5.03 | 5.21 | 3.03 | 1.03 |
| `twitter` | 1.74 | 1.83 | 2.28 | 7.00 | 6.43 | 2.82 | 1.12 |
| `numbers` | 1.03 | 1.14 | 1.16 | 7.78 | 2.36 | 2.03 | 1.05 |
| `random` | 2.88 | 3.00 | 6.21 | 11.35 | 12.49 | 2.01 | 1.01 |
| `citm_catalog` | 4.09 | 4.49 | 4.76 | 17.16 | 8.77 | 1.84 | 1.13 |
| `canada` | 2.82 | 2.96 | 5.06 | 11.79 | | | 1.10 |
| `mesh` | 2.41 | 2.55 | 3.72 | 16.72 | | | 1.28 |

`ciborium` reads no integer where a struct has an `f64`, and a JSON document's whole numbers
are integers here, so it does not read `canada` or `mesh` into their structs and those two
have no control; `cboragree` says the same and holds the rest. Held out, no struct, `Value`
against `ciborium`'s, which owns every string where ours borrows the ones that are whole:

| document | scan | dom | cib-dom | cib / dom |
|---|---:|---:|---:|---:|
| `update-center` | 1.79 | 3.55 | 12.49 | 3.52 |
| `instruments` | 3.74 | 6.41 | 22.42 | 3.50 |
| `gsoc-2018` | 0.40 | 0.74 | 2.54 | 3.43 |
| `apache_builds` | 1.98 | 3.79 | 12.55 | 3.31 |
| `marine_ik` | 3.78 | 7.53 | 23.64 | 3.14 |

So a struct is read in a third to a half of `ciborium`'s cycles and a tree in under a third,
and written in a little less. None of it was tuned: the reader is MessagePack's on another
grammar, and a CBOR document reads within 2% to 4% of the same document as MessagePack
(`twitter` 2.28 against 2.24, `random` 6.21 against 6.04), `mesh` aside, 3.72 against 2.95,
which is not looked into: its floats are in two and four bytes here, the shortest that hold
them, where MessagePack's are all eight. What the control is slow by is its own: `ciborium` pulls a header at a time through
`Read` and builds an owned value for what it skips.

**What it nearly cost MessagePack.** A container that says no count and the break that closes
it were first two cases more of what follows a header, `Then::Open` and `Then::Close`, beside
nothing, bytes and items. A token is read by a `match` on that in line wherever one is taken,
and with five arms where there were three every MessagePack row was more instructions, a
format with neither case in it: `scan` 5% to 22% (`twitter` 5.56 a byte to 6.60), `walk` 5% to
8%, `typed` 2% to 5%, `dom` 1% to 5%, on all twelve documents. Taking the early return out of
the fast path gave back a tenth of it and the eight-byte count's arm another tenth; the rest
was the two arms being there. They are now two counts no form can have, ones multiplied by
zero, which read as a container of no items, and the branch that was already the rare one
looks for them. Against a build of b9ed07f, 216 rows, the less of two runs: `twitter` `scan`
5.56 and 5.58, and of every row of ours two move by more than half a percent the wrong way,
`citm_catalog.msgpack` `scan` and `walk`, 0.9% more instructions and 0.5% and 0.7% fewer
cycles, a document of many empty arrays, where the controls no change of ours touches move by
up to 2.4%.

Two things about the measuring. The first baseline was a binary of 0045ecd from another day
and the first comparison blamed the derive, which had changed; a build of the last commit in
its own target directory showed the lexer. And three `rmp-write` rows, `rmp-serde`'s own
code, are 22% to 92% more instructions in a lab binary that also has the CBOR rows and are
what they were in one that doesn't: what else is in the binary moved where its inlining
fell. Those rows are a control's and are not held.

## TOML: a reader on modes read from tables (2026-11-15, M4 Max, parso-plan-lab)

The first figures for `parso-toml`, against the `toml` crate 1.2. `Cargo.lock` is this
repository's own, its packages ten times over; the rest are the JSON corpus as TOML
(`toml_of`: `serde_json`'s tree through `toml`, nulls dropped). The structs are the other
formats' rows' own. Bin `toml`, 9 passes, performance cores, the less of two runs, cycles
a byte; `scan` is the tokens, `tree` the `ast;` tree over them, `parse` the document,
`typed` a struct read from it, `dom` a `Value`.

| document | scan | tree | parse | typed | toml-typed | dom | toml-dom | write | toml-write |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `Cargo.lock` | 7.94 | 16.67 | 21.05 | 23.90 | 17.23 | 23.50 | 19.93 | 8.00 | 5.78 |
| `twitter` | 7.65 | 14.67 | 19.58 | 20.05 | 17.68 | 22.87 | 22.74 | 5.89 | 7.08 |
| `citm_catalog` | 8.89 | 23.25 | 31.57 | 33.07 | 23.40 | 35.91 | 28.52 | 4.79 | 39.94 |
| `canada` | 7.78 | 18.39 | 26.55 | 28.43 | 23.61 | 29.03 | 25.80 | 12.50 | 10.62 |
| `mesh` | 8.01 | 20.67 | 27.58 | 28.62 | 25.08 | 29.93 | 27.59 | 11.14 | 9.40 |
| `random` | 8.82 | 21.16 | 28.59 | 31.38 | 23.25 | 32.79 | 28.60 | 8.38 | 7.25 |

A struct is read in 13% to 41% more cycles than `toml` takes, a `Value` in 1% to 26% more.
By instructions the two are about level: `typed` 78 to 140 a byte against 87 to 148, more
than `toml` on `Cargo.lock`, `citm_catalog` and `random` and fewer on the other three. So
the cycles are in how the instructions run and not in how many. Where they go, by stage:

- the scan, 8 to 9 cycles a byte where JSON's is 1 to 2. None of the four modes has a shape
  the baked scan takes, a string and a multi-line string both opening with a quote, a
  number, a date and a time all with a digit, so every token is a walk of its mode's
  automaton, a table load a byte;
- the tree, 7 to 14 more: an enum per rule, a `Vec` per list;
- the document over the tree, 4 to 8, and a struct over that, 0.5 to 3.

Writing is 17% to 38% behind on `Cargo.lock`, `canada`, `mesh` and `random`, 17% ahead on
`twitter`, and eight times ahead on `citm_catalog`, where `toml` is slow and we are not
fast. Nothing was tuned past two changes to the writer, strings in one arena and a key
with one part in no `Vec`.

Not done, in the order it would pay: a mode that the scan declines whole could be baked
for the first bytes that do tell its kinds apart and read from tables for the rest; the
document could be built off the tokens by `choose` and `steps` with no tree between.

## BSON on containers of bytes (2026-11-15, M4 Max, parso-plan-lab)

The first figures for `parso-bson`, against the `bson` crate, 3.1. The documents are the
JSON corpus's objects transcoded in memory (`bson_of`: `serde_json`'s tree through
`bson::serialize_to_vec`, so every whole number is in 64 bits), the structs the other
formats' rows' own. `typed`, 9 passes, performance cores, the less of two runs, cycles a
byte; `bson-typed` is `deserialize_from_slice`, that crate's reader over the bytes:

| document | scan | walk | typed | bson-skip | bson-typed | bson / typed | write | bson-write |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `twitter` | 2.22 | 2.26 | 2.98 | 3.54 | 3.85 | 1.29 | 1.15 | 1.14 |
| `citm_catalog` | 6.58 | 7.02 | 8.80 | 7.05 | 8.36 | 0.95 | 2.54 | 3.43 |
| `canada` | 6.66 | 7.01 | 8.40 | 6.59 | 8.73 | 1.04 | 2.97 | 4.59 |
| `mesh` | 2.93 | 3.05 | 3.32 | 4.46 | 4.80 | 1.45 | 4.34 | 3.69 |
| `random` | 3.93 | 3.96 | 6.64 | 4.65 | 6.89 | 1.04 | 2.32 | 2.29 |

A tree, on the documents nothing was tuned on, against `Document::from_reader`, which owns
its strings and keeps a map where ours borrows and keeps a list:

| document | scan | walk | dom | bson-dom | bson / dom |
|---|---:|---:|---:|---:|---:|
| `apache_builds` | 3.07 | 3.17 | 5.22 | 13.03 | 2.50 |
| `gsoc-2018` | 0.59 | 0.62 | 1.22 | 3.01 | 2.47 |
| `instruments` | 3.64 | 3.72 | 7.86 | 18.54 | 2.36 |
| `marine_ik` | 4.24 | 4.36 | 6.66 | 17.97 | 2.70 |
| `update-center` | 2.90 | 3.00 | 5.66 | 13.67 | 2.42 |

So a struct is read 5% behind on `citm_catalog`, 4% ahead on `canada` and `random`, and
29% and 45% ahead on `twitter` and `mesh`; a tree in two fifths of the cycles; written
level on `twitter` and `random`, a quarter and a third fewer cycles on `citm_catalog` and
`canada`, and 18% more on `mesh`, an array of numbers, where an element's name is the
number of its place written out each time; not looked into.

One thing was changed after the first run, and it is the grammar's and no reader's. A
value of a fixed width was first bytes of its header, `Double = 0x01 name any{8};`. BSON's
headers are found by their automaton, a first byte not settling where a name ends, so
those eight bytes were eight states walked a table load at a time. As a count,
`0x01 name bytes(8)`, they are one step:

| document | scan before | scan | typed before | typed |
|---|---:|---:|---:|---:|
| `citm_catalog` | 7.62 | 6.58 | 9.30 | 8.80 |
| `canada` | 8.02 | 6.66 | 9.82 | 8.40 |
| `mesh` | 5.76 | 2.93 | 6.16 | 3.32 |
| `marine_ik` | 6.67 | 4.24 | 8.87 (dom) | 6.66 (dom) |

Before it the struct was 10%, 12% and 27% behind on those three. No row was slower.

The scan is still most of a read, 6.58 of 8.80 on `citm_catalog`, and dear by the byte
beside MessagePack's 1 to 2: 38 instructions a byte on `citm_catalog` and `canada`. An
element is a small token there, a tag, a name of a few bytes and eight of a number, and
its name is walked by the automaton, whose state for `[^0x00]*` opens a search by the
word for a name that is three bytes long. Where those instructions are was not read off
the disassembly.

Against the measurements of 9ef01ab, 283 rows of the other formats: ours within 0.7%
by instructions either way but for the trees of MessagePack and CBOR, `dom` on
`instruments`, `apache_builds` and `gsoc-2018`, 1.0% to 1.6% more with cycles within
1.6%, no code of theirs changed; rows no change of ours touches moved from 18% fewer
(`cib-write`) to 5% more (`rmpv-dom`).

## DER: certificates into structs (2026-11-15, M4 Max, parso-plan-lab)

The first figures for `parso-der`, bin `der`. The document is this machine's root
certificates, the 123 of `/etc/ssl/cert.pem`, as DER one after another and ten times
over, 1,371,030 bytes. Before anything is timed each is read into a derived
`Certificate`, into a tree and by `x509-cert`, written back three ways to the bytes it
was, and the serial numbers compared. 9 passes, performance cores, the less of two runs:

| stage | instructions a byte | cycles a byte |
|---|---:|---:|
| `scan` | 17.64 | 3.54 |
| `walk` | 20.22 | 3.80 |
| `dom` | 37.18 | 6.44 |
| `der-dom` | 29.74 | 6.42 |
| `typed` | 28.98 | 5.45 |
| `x509-typed` | 35.19 | 8.52 |
| `write` | 24.60 | 4.47 |
| `x509-write` | 29.62 | 5.09 |

`typed` is the derived struct, every field a type, the names' strings and an algorithm's
parameters kept whole; `x509-typed` is `x509_cert::Certificate::from_der`, which owns what
it reads, at 56% more cycles. Written, 14% more. `dom` is a tree of every value, and
`der-dom` the same shape built from `der`'s `AnyRef`, a value at a time: level.

Nothing was tuned. The scan is two thirds of a struct's read. A value's header is found
by the automaton, the second byte and not the first saying how long it is, and a
certificate's values are small, eleven and a half bytes a token with the ends counted.

## Protobuf on bytes a reader enters, and a header walked by a table of bytes (2026-11-15, M4 Max, parso-plan-lab)

The first figures for `parso-protobuf`, bin `protobuf`. There is no corpus of the format
as there is of JSON, so the documents are made by a generator with a fixed seed: `events`,
records of a log, numbers, strings, a message in each, a list of strings, numbers packed,
a map, 1,456,018 bytes; `series`, numbers packed, varints and doubles, two thousand a
list, 1,197,569; `tree`, messages in messages, a few fields each, eight deep, 191,231.
Each is one message read into structs both crates derive, `prost` by its attributes and
ours by the fields' types; before anything is timed each is read both ways to the same
value and written both ways to the same bytes. 9 passes, performance cores, the less of
two runs:

| document | stage | instructions a byte | cycles a byte |
|---|---|---:|---:|
| `events.pb` | `typed` | 55.84 | 12.11 |
| | `prost-typed` | 52.48 | 11.86 |
| | `write` | 9.85 | 2.84 |
| | `prost-write` | 15.74 | 4.24 |
| `series.pb` | `typed` | 9.87 | 1.31 |
| | `prost-typed` | 9.09 | 1.85 |
| | `write` | 6.59 | 0.94 |
| | `prost-write` | 9.92 | 1.52 |
| `tree.pb` | `typed` | 68.18 | 15.16 |
| | `prost-typed` | 53.10 | 11.76 |
| | `write` | 15.28 | 3.43 |
| | `prost-write` | 41.11 | 7.48 |

Read: 2% behind on `events`, 29% ahead on `series`, 29% behind on `tree`. Written: a
third to a half of `prost`'s cycles less on every document, which measures a message
before it writes it, where ours keeps a byte for a length and moves what follows if it
needs more.

`tree` is the format at its worst for a lexer. A message in a message is a string to the
tokens, which bytes are fields being the struct's to say, so the reader enters it:
the token's bytes become the input, a frame is pushed, and a field is two and a half
bytes. Sampled, the tokens are most of the read and `from_utf8` on the names 18%. Two
things were tuned, both generic and both below. Before them `tree` read at 18.16 cycles
a byte, its tokens 26.87 instructions a byte and 21.41 after.

**A header walked by a table of bytes.** A scanner a first byte doesn't settle walked
the headers' automaton by the code a char lexer's fallback is, classes of bytes, a table
of `u16`, the last accepting state remembered. Where no header has a run in it and no
accepting state goes anywhere, a prefix code, which the checks already require of forms
that count, the walk is now a table of one byte a state and a byte, the first entry that
is a form ends it, and the old walk is beside it, cold, for the error. BSON's headers
have a run, a name up to its zero byte, and are walked as they were. DER, the same
document as above, was to now:

| stage | instructions a byte | cycles a byte |
|---|---:|---:|
| `scan` | 17.64 → 13.08 | 3.54 → 2.70 |
| `walk` | 20.22 → 15.66 | 3.80 → 3.05 |
| `dom` | 37.18 → 32.80 | 6.44 → 5.68 |
| `typed` | 28.98 → 24.60 | 5.45 → 4.68 |
| `write` | 24.60 → 23.61 | 4.47 → 4.31 |

so a certificate reads in 58% of `x509-cert`'s cycles where it was 64%.

**What an error cost.** `stuck_error`, what a lexer says where no token is, asked of
every byte whether a token could still be reached from the state it leads to, a search
each; some 290 µs an error on protobuf's 112 states, found by a test of damaged input
that took minutes. The states that reach a token are now one fixpoint, `productive`, and
an error is tens of microseconds. Nothing but an error runs it.

Against 267740a's measurements, 338 rows of the other formats, by instructions: within
noise but BSON's `walk`, 0.5% to 0.9% more; `apache_builds.cbor` `dom` is one of two
figures, 21.21 or 22.12, in the base too; rows nothing of ours touches move by 4.4%.

## Nix: a language's grammar, and tables past the direct tier (2026-11-15, M4 Max, parso-plan-lab)

The first figures for `parso-nix`, bin `nix`. The documents are the 34,232 `.nix` files of
nixpkgs 24.05, 96,648,643 bytes, each parsed by itself, one after another; `rnix` 0.15 is
the control and the oracle. Both take every file. 5 passes, performance cores, the less
of two runs:

| stage | instructions a byte | cycles a byte | MB/s |
|---|---:|---:|---:|
| `scan` | 24.67 | 6.68 | 598 |
| `tape` | 30.60 | 17.10 | 235 |
| `tree` | 105.52 | 34.23 | 117 |
| `rnix` | 267.75 | 56.43 | 71 |

`scan` is the tokens, `tape` the LR tables alone over tokens lexed before, `tree` the
whole of `parse`, tokens, tables and the fold into `Expr`; `rnix` is `Root::parse`, a
tree that keeps every space and comment where ours keeps neither, so the 61% of its
cycles is not like for like and is there as the size of the thing.

Half of a parse is the tables: 13,157,330 tokens the rules see, 7.35 bytes a token, and
53,578,203 reductions, 4.07 a token, most of them a tier's production to the next tier,
an operand passing through as many as sixteen. 17.10 cycles a byte is 126 a token. The
states are canonical LR(1), 3,324 of them, 2,551 rows of actions and 1,067 of gotos,
876,464 bytes, which no first-level cache holds.

One thing was changed after the first run. The tables were first a state's number, a
row of actions looked up by it, the rule's length and left side looked up by the rule,
the row of gotos by the state under: five or six loads one after another a step. As two
rows a state and no number, the rule's length and left side in the action's own word,
a step is two: on the first 9,242 files `tape` 21.55 cycles a byte to 16.31, `tree`
39.56 to 34.36.

What the direct tier costs past its limit, found the wrong way: with the limit raised
from 2,048 states to take these 3,324 as a `match` a state, rustc ran past ten minutes
and 150 GB and was killed by the system. The limit stays, and what is past it is data.

Damage, a character taken out, put in or changed, three times a file, 102,691 inputs:
102,542 alike, 147 we refuse alone, 2 `rnix` refuses alone. Those read of the 147: a
function with no parentheses as an operand or an argument, `a ? b` applied, a bracket
closed by another kind, all of which the language's grammar refuses and `rnix` takes.
The 2: `lib .1 x`, a float after a name, and `a/"b"`, a division by a string, which
are Nix and which `rnix` lexes otherwise. One more was ours and is fixed: a path that
ends in a slash was the path and a division.

TOML, the other reader on the fold these changes touch: `Cargo.lock` `typed` 23.79 cycles
a byte against 23.90 before.

## Nix: fewer states, and a tier's step in no reduction (2026-11-15, M4 Max, parso-plan-lab)

The same documents and binary, after three things done to the tables `Lr::try_compile`
builds (docs/languages.md): states of one core merged where no conflict comes of it,
3,324 to 719; a tier's production to the next tier taken in no reduction; and those 719,
under the direct tier's limit again, a `match` a state. 5 passes, performance cores, the
less of two runs:

| stage | instructions a byte | cycles a byte | MB/s | cycles before |
|---|---:|---:|---:|---:|
| `scan` | 24.68 | 6.70 | 604 | 6.68 |
| `tape` | 14.91 | 2.75 | 1,474 | 17.10 |
| `tree` | 84.43 | 19.12 | 211 | 34.23 |
| `rnix` | 267.75 | 55.97 | 72 | 56.43 |

21,474,870 reductions where there were 53,578,203, 1.63 a token for 4.07. The tables
are 20 cycles a token where they were 126, and a parse is now a third its tokens and
the rest the fold.

The two forms of the same 719 states, the fold and the tokens being the same code:

| | `tape` | `tree` | the crate built in |
|---|---:|---:|---:|
| walked from tables (`tables;`) | 7.84 | 23.76 | 4.6 s |
| a `match` a state | 2.75 | 19.12 | 22.4 s |

The same instructions, 14.7 a byte against 14.9: the walk's cycles are its loads, each
waiting on the one before, and one branch for every state where the `match` has one a
state. Walked, 164,920 bytes of tables, where the canonical ones were 876,464.

What the build cost, and where. As first emitted these 719 states took rustc 4 minutes
52 seconds, all of it in LLVM: an arm a token, and in each arm that reduces the goto's
`match` over the states, inline. With one arm for each thing a state does and a goto a
function where the states are more than 256, 17 seconds, and `tape` 3.42 cycles a byte
to 2.75. The other 19 seconds of the build were ours, in the macro: canonical LR(1) by
sets of items, an item a lookahead. With a state its kernel and an item its lookaheads
as bits, the same states in the same order, expansion is 4.2 seconds, what is left of
it the lexer's checks.

An error costs more than it did: its expected set is no longer a row but the tokens
before it walked again and each terminal tried. Damage, the same 102,691 inputs:
102,542 alike, 147 we refuse alone, 2 `rnix` refuses alone, as before, and every pinned
error is what it was.

Against 7fab3c4 by `ab.py`, bin `tree`, the JSON grammar's rows, whose states went from
50 to 28: `tape` between -1.6% and +3.4% in MB/s, `fold` -2.6% to +1.9%, where `serde`,
which nothing here touches, moved -1.5% to +1.4%. TOML `Cargo.lock` `typed` 23.78
cycles a byte against 23.79.


## A state that leads to itself is passed in a loop of its own (2026-11-15, M4 Max, parso-plan-lab)

Where a Nix parse went after the tables, sampled: the tokens 35%, the tree's allocation
and its drop 19%, the fold 18%, the tables 17%. The tokens are a mode's merged automaton
walked from its tables, a load a byte, each waiting on the one before: by the program
counter (`dtrace`, the scanner's 9,113 samples), half of them in that loop, on the load
and on the branch that leaves it, and a tenth in the whitespace before a token. Of
nixpkgs' bytes 31% are names, 3,789,402 of them, 8 bytes each, 36% the text of strings,
which run states pass eight bytes at a time, and 19% whitespace.

A step that leads a state to itself, the body of a name, now goes on in a loop of its
own: each byte looked up in that state's one row, nothing waiting on the load before.
5 passes (Nix) and 9 (TOML), performance cores, the less of two runs, cycles a byte:

| document | stage | before | after |
|---|---|---:|---:|
| nixpkgs | `scan` | 6.70 | 5.47 |
| nixpkgs | `tree` | 19.12 | 17.89 |
| `Cargo.lock` | `scan` | 7.94 | 4.07 |
| `Cargo.lock` | `typed` | 23.78 | 19.94 |

Nix is 226 MB/s where it was 211. TOML `typed` against the `toml` crate's, which had
been 13% to 41% behind:

| document | `typed` | `toml-typed` | |
|---|---:|---:|---:|
| `Cargo.lock` | 19.94 | 17.84 | 12% behind |
| `twitter` | 17.23 | 17.94 | 4% ahead |
| `citm_catalog` | 30.05 | 24.62 | 22% behind |
| `canada` | 25.30 | 24.71 | 2% behind |
| `mesh` | 26.57 | 26.37 | 1% behind |
| `random` | 29.36 | 23.66 | 24% behind |

What was tried first and is not kept, each on the theory that the table, 439 KB for
Nix's 429 states, was missed in the cache: bytes in classes with the accept in the
transition's word, `scan` 6.70 to 7.00; classes and a state in sixteen bits with the
accept beside it as before, 55 KB, 7.19; a first byte that is a whole token read off a
table of its own, 6.76. The rows walked are few and the big table holds; a class is a
load more a byte.

It costs a compare a step. Against a743ef8 by `ab.py`, bin `typed`, 338 rows, four
layouts a side, with the loop in every walk: BSON's rows 2% to 5% slower, `scan`,
`walk`, `typed` and `dom` alike, its headers being a few steps each with no state that
leads to itself; no other format's rows past what rows of other crates moved. So the
loop is emitted only for an automaton that has such a state, and BSON's 55 rows are then
level, median +0.2% where the `bson` crate's own moved +0.5%. Bin `tree`, 49 rows, none
past spread either way.

## Values off a buffer, and HTTP heads beside `httparse` (2026-11-15, M4 Max, parso-plan-lab)

`read_prefix`, a value off the front of a buffer or word that it is short
(docs/streaming.md), adds a field to the reader every format has and nothing to a read
that succeeds; against 1f3b155 by `ab.py` the rows are in the commit.

`parso-http` is a head read that way, a line a token. Bin `http`, three documents made
from a fixed seed, heads one after another: `browser`, 2,000 requests of a dozen
headers, 879 bytes each; `api`, 10,000 short requests, 142 bytes; `responses`, 5,000,
311 bytes. `httparse` reads into sixty-four headers on the stack. 9 passes,
performance cores, the less of two runs, cycles a byte:

| document | `scan` | `head` | `httparse` | |
|---|---:|---:|---:|---:|
| `browser` | 5.32 | 7.38 | 1.16 | 6.4 times its cycles |
| `api` | 5.21 | 8.07 | 2.58 | 3.1 times |
| `responses` | 3.90 | 7.33 | 2.01 | 3.6 times |

So 500 MB/s where `httparse` is 1,500 to 3,400. Nothing was tuned. Sampled on
`browser`: the tokens are 5.3 of the 7.4, a header's value and a target passed a byte
at a time by the loop of 1f3b155, a load and a compare each, where `httparse` passes
sixteen under NEON; a run state, which passes eight, is for a class that leaves out
three bytes or fewer, and a value's leaves out thirty-one, the controls. `from_utf8`
of each header's name, bytes the lexer already knows for ASCII, is 19%, there being
no `&str` from bytes without it or `unsafe`; the list of headers on the heap is 4%.
What would close it is the walk's: a state that leads to itself on bytes that are a
few ranges passed sixteen at a time, which every name and number of every text format
would then be tried against.

## A parser built while a program runs: what it costs to build, and what it reads at (2026-11-15, M4 Max, parso-plan-lab)

`parso::dsl::handle::Handle` is built from a description, here the `DSL` text each
expansion carries; it lexes by the automata a `stepper()` walks and parses by the LR
tables, to a tree of nodes known by their names. Bin `handle`, the least of 5 passes
of each stage, milliseconds, release:

| | read | checks | automata | grammar | certify | tables | the handle |
|---|---:|---:|---:|---:|---:|---:|---:|
| JSON | 0.03 | 1.12 | 1.18 | 0.01 | 0.03 | 0.03 | 2.46 |
| TOML | 0.10 | 53.75 | 18.74 | 0.04 | 0.11 | 0.10 | 73.34 |
| Nix | 0.16 | 151.91 | 14.07 | 0.08 | 13.74 | 17.94 | 200.16 |

`read` is the text to the model, `checks` the lexer lowered and held to the six
construction checks, `automata` its automata over bytes, `grammar` the tiers and sugar
lowered and the grammar built, `certify` the certificate, `tables` the LR tables with a
tier's step taken out; the handle is all of them. Nix is 4.2 s inside the macro and
0.20 s here: the difference is the macro crate built without optimisation and the code
it emits. What is left is the lexer's: `checks` is three quarters of Nix and of TOML,
and a grammar's part is 32 ms of Nix and nothing of the others. So an extension that
adds no token need not pay 166 of Nix's 200 ms, and one that adds a token pays the
pairs of the new token alone if the checks are asked of those.

Extended (`Handle::extend`), Nix: by a production over the tokens there are, 34 ms,
the lexer kept and the grammar built; by one that says new text, `"|"`, 210 ms, all of
it again. The checks of the new token alone would be the next 150 ms, and were not
done.

MB/s, the handle beside what the macro emits of the same description, the same tokens
and the same reductions (parso-plan-lab tests/handle.rs). JSON's grammar asks for no
tree, so its emitted parse is the scanner and `parse_kinds`, a tape and no tree; Nix's
is `ast::parse`, the tree in its types:

| document | `lex` | emitted | | `parse` | emitted | |
|---|---:|---:|---:|---:|---:|---:|
| `canada.json` | 392 | 2,812 | 7.2 times | 175 | 1,263 | 7.2 times |
| `citm_catalog.json` | 562 | 2,739 | 4.9 times | 320 | 1,774 | 5.5 times |
| `twitter.json` | 656 | 3,327 | 5.1 times | 341 | 1,956 | 5.7 times |
| `gsoc-2018.json` | 2,248 | 7,134 | 3.2 times | 1,250 | 5,037 | 4.0 times |
| `mesh.json` | 350 | 1,973 | 5.6 times | 162 | 873 | 5.4 times |
| nixpkgs, 34,232 files | 359 | 725 | 2.0 times | 148 | 224 | 1.5 times |

Wall clock on a machine with other work, so a figure is to one digit. The emitted
scanner takes a token by its shape, a literal by a compare, a string by a search for
its end; the handle walks a state a byte and passes a state that leads to itself by
words. Its parse is the lexing, a column for each kind, the walk of the tables and a
fold to nodes with their spans, each a pass with a vector of its own. A handle that
ran the shapes the planner already decides is arc A of the plan, and these are the
numbers it is entered on.

## A lexer built while a program runs, each state saying how it is passed: a probe (2026-11-16, M4 Max, parso-plan-lab)

Rung J1 of the IR plan, before any IR: what the merged automaton of a description reads
at when a state carries the way past it, found in its own row, and nothing else is
known of the tokens. `parso-plan-lab/src/accel.rs`, bin `accel`; a probe in the lab and
no code a reader runs. The states are numbered dead, plain, passed, final, so one
compare tells a plain state from the rest. Every variant is held to the engine's tokens
on every document, 34,255 of them.

Cycles a byte on a performance core, the least of 5 passes (`LAB_CYC=1`), less being
better; `lex` is `Handle::lex` as it is, the probe has everything on, emitted is the
macro's scanner of the same description:

| document | `lex` | probe | emitted | probe over `lex` | probe of emitted |
|---|---:|---:|---:|---:|---:|
| `canada.json` | 10.21 | 2.92 | 1.44 | 3.5 times | 0.49 |
| `citm_catalog.json` | 7.20 | 1.91 | 1.39 | 3.8 times | 0.73 |
| `twitter.json` | 6.27 | 1.95 | 1.22 | 3.2 times | 0.63 |
| `github_events.json` | 4.07 | 1.66 | 1.12 | 2.5 times | 0.67 |
| `gsoc-2018.json` | 1.76 | 0.83 | 0.57 | 2.1 times | 0.69 |
| `mesh.json` | 11.33 | 3.25 | 1.97 | 3.5 times | 0.61 |
| `random.json` | 7.95 | 2.75 | 1.71 | 2.9 times | 0.62 |
| `twitterescaped.json` | 6.20 | 3.38 | 1.40 | 1.8 times | 0.41 |
| `Cargo.lock` (TOML) | 9.54 | 4.01 | 4.20 | 2.4 times | 1.05 |
| `huge.xml` | 7.52 | 3.32 | 2.31 | 2.3 times | 0.70 |
| `rpm_primary.xml` | 8.83 | 4.20 | 2.94 | 2.1 times | 0.70 |
| `gigantic.svg` | 2.28 | 1.08 | 0.42 | 2.1 times | 0.39 |
| nixpkgs, 34,232 files | 11.05 | 5.27 | 5.28 | 2.1 times | 1.00 |

By instructions a byte the order is the same: nixpkgs 52.1, 20.6 and 20.8, `Cargo.lock`
46.0, 21.5 and 20.9, `twitter.json` 29.8, 11.4 and 7.0, `canada.json` 39.0, 19.3 and
10.4.

What each way is worth, added one after another, cycles a byte:

| | bare | needles | loops | final | UTF-8 | kernel | lead | range | paths |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `canada.json` | 4.50 | 4.50 | 3.13 | 2.85 | 2.85 | 2.85 | 2.85 | 2.89 | 2.92 |
| `twitter.json` | 4.90 | 3.22 | 3.25 | 3.02 | 2.08 | 1.84 | 1.87 | 1.88 | 1.95 |
| `twitterescaped.json` | 6.19 | 4.12 | 4.15 | 3.97 | 3.97 | 4.06 | 3.85 | 3.85 | 3.38 |
| `gsoc-2018.json` | 5.67 | 1.18 | 1.18 | 1.12 | 1.11 | 0.82 | 0.83 | 0.82 | 0.83 |
| `Cargo.lock` | 7.85 | 7.84 | 4.28 | 4.02 | 4.01 | 4.00 | 4.02 | 4.02 | 4.01 |
| `huge.xml` | 6.73 | 5.46 | 3.27 | 3.19 | 3.17 | 3.29 | 3.32 | 3.32 | 3.32 |
| nixpkgs | 8.69 | 6.78 | 5.80 | 5.68 | 5.68 | 5.29 | 5.26 | 5.30 | 5.27 |

- bare: the table walk, 16-bit states, whitespace by a table, the tokens written
  straight to kinds and spans. Already past the engine on most documents, which writes
  a vector of spans and filters it after.
- needles: a state every byte but three stays in, by words. A string's body.
- loops: a state some bytes stay in, by a table of its row. Digits, a name's body.
  The largest single step on TOML, XML and numbers.
- final: a state that accepts and leads nowhere ends the token with no byte read after.
- UTF-8: a needle state's high bytes stay where every character read from it comes
  back to it, which holds of a `str`. A third off `twitter.json` and `random.json`.
- kernel: needles by `parso_core::scan::find_any_of`.
- lead, range, paths: a byte looked at before the kernel, a loop that is one range as a
  compare, a chain of states with one way on as its sets. Inside the spread everywhere
  but `twitterescaped.json`, where paths take an escape's hex digits.

So the IR's ways are needles, loops and final states, with the UTF-8 closure and the
kernel; paths are kept out until a document asks for them. What is left on JSON, 1.4 to
2.4 times, is a token's fixed cost where tokens are short, which is what emitted code
or a JIT has to take; on TOML and Nix, which the macro also scans by the automaton,
nothing is left.

A handle's `parse` by its parts, cycles a byte: the tokens, the walk of the LR tables,
and the fold to the tree; beside the emitted scanner and the emitted scanner with its
walk (Nix's emitted figure is `ast::parse`, to typed nodes):

| document | lex | walk | fold | parse | emitted lex | emitted all |
|---|---:|---:|---:|---:|---:|---:|
| `canada.json` | 10.20 | 9.73 | 2.62 | 22.55 | 1.41 | 3.19 |
| `citm_catalog.json` | 7.19 | 4.09 | 1.20 | 12.47 | 1.40 | 2.23 |
| `twitter.json` | 6.19 | 4.27 | 1.34 | 11.80 | 1.20 | 2.12 |
| `mesh.json` | 11.43 | 8.84 | 4.22 | 24.48 | 1.95 | 4.43 |
| nixpkgs | 11.03 | 10.99 | 4.95 | 26.97 | 5.33 | 17.58 |

The walk is as much as the lexing, 4 to 10 cycles a byte where the emitted walk is 1 to
2, at 9 to 28 instructions a byte: it waits on its loads and its branches, an `Action`
matched a token. With the probe's lexer the walk is the larger half of a parse, so the
parser's IR is not second in what it is worth. The passes between them, the ignored
tokens taken out and a column found for each kind, are inside `lex` and `walk` and are
not what costs; they are fused when the handle scans through the interpreter (J4), not
before.

Not done: a counted byte lexer (MessagePack) has its own engine and is not probed; the
edge of a buffer is not answered, the probe reading whole inputs; an error is where no
token starts and not its words.

## JSON's scanner written from the rows of its automaton, beside the one emitted from shapes (2026-11-16, M4 Max, parso-plan-lab)

Rung J2 of the IR plan, the gate before the emitter is rewritten to print the IR: can
Rust said from the automaton's rows alone be what the planner's shapes emit today?
`parso-plan-lab/src/derived.rs`, written by hand as a printer would have it: the start
row a `match` on the first byte; the punctuation, final states on that byte, by one
table; the string's body `find_any_of`, an escape after an escape taken without going
back to it; a number's states one block after another, a fraction's and an exponent's
digits by `range_run_end::<4>` and the integer's a byte a step, which is the planner's
`RunWalk` as it stands; the literals one compare each; a token written where its state
ends it. Held to `jsontoken::structural` by kinds and spans on the 14 documents and by
the byte it is refused at on 5,600 of them cut short. `accel 9 derived`:

| document | instructions a byte | emitted | | cycles a byte, three runs | emitted |
|---|---:|---:|---:|---:|---:|
| `apache_builds.json` | 7.04 | 7.29 | −3.5% | 1.31–1.37 | 1.31 |
| `canada.json` | 10.64 | 10.35 | +2.8% | 1.32–1.38 | 1.39–1.42 |
| `citm_catalog.json` | 8.37 | 8.46 | −1.0% | 1.45–1.53 | 1.41–1.47 |
| `github_events.json` | 5.76 | 5.98 | −3.7% | 1.13–1.18 | 1.11–1.14 |
| `gsoc-2018.json` | 2.83 | 2.94 | −3.6% | 0.55–0.57 | 0.55–0.56 |
| `instruments.json` | 9.41 | 9.67 | −2.7% | 1.66–1.73 | 1.60–1.71 |
| `marine_ik.json` | 14.91 | 14.99 | −0.5% | 2.33–2.43 | 2.33–2.46 |
| `mesh.json` | 14.13 | 14.18 | −0.3% | 1.94–2.03 | 1.93–2.11 |
| `mesh.pretty.json` | 9.49 | 9.48 | +0.2% | 1.57–1.69 | 1.50–1.76 |
| `numbers.json` | 9.90 | 9.87 | +0.3% | 1.34–1.37 | 1.69–1.74 |
| `random.json` | 9.68 | 10.14 | −4.6% | 1.69–1.83 | 1.70–1.80 |
| `twitter.json` | 6.65 | 6.95 | −4.3% | 1.25–1.29 | 1.23–1.30 |
| `twitterescaped.json` | 7.48 | 9.19 | −18.6% | 1.25–1.31 | 1.41–1.52 |
| `update-center.json` | 6.82 | 7.16 | −4.8% | 1.42–1.49 | 1.42–1.50 |

By instructions no document is more than 0.3 percent over but `canada.json`, 2.8, whose
cycles are under the emitted scanner's in each run. The cycles of one document move 8
percent between runs on this machine, the emitted scanner's own as much, and inside
that the two are one, but for `numbers.json`, a fifth fewer, and `twitterescaped.json`,
a tenth. The gate is passed: the emitter can print the IR, and the shapes need not be
kept beside it.

What the first writing lost, and what the rows had to carry for it: digits a byte a
step were 23 percent more instructions on `canada.json` and 27 on `numbers.json`, so a
loop state says how it is walked, bytes or four bytes and then words, as `RunWalk`
decides now; one branch a punctuation mark was the table's 3 percent; an escape that
went back to the kernel each time was 31 percent more cycles on `twitterescaped.json`.
All three are a state's own facts, a lead and a first-byte table, and the IR has a
place for each.

Not shown: that a printer derives this. The number's blocks in a row are the automaton
having no way back, which a printer has to find, and where a join is not so plain it
copies a block or walks the table. One grammar, and the one the shapes were tuned on.

## A handle lexes by the lexer's IR (2026-11-16, M4 Max, parso-plan-lab)

Rungs J3 and J4 of the IR plan: `parso_core::ir::LexIr`, each mode's merged automaton
trimmed, with the way past a state where its row has one, needles, a loop, a range, or
a final state; made of a lexer that was built, held to its rows by `verify`, run by the
interpreter in the same file. `Handle::lex` scans through it, the kinds and the spans
written as they are read. Bin `accel`, cycles a byte on a performance core, the least
of 7 passes; before is the handle at 9e9e9ec, the probe is `accel.rs` with all on:

| document | before | by the IR | probe | emitted | of emitted |
|---|---:|---:|---:|---:|---:|
| `canada.json` | 10.21 | 2.96 | 2.70 | 1.42 | 0.48 |
| `citm_catalog.json` | 7.20 | 2.06 | 1.86 | 1.42 | 0.69 |
| `twitter.json` | 6.27 | 1.99 | 1.96 | 1.23 | 0.62 |
| `github_events.json` | 4.07 | 1.69 | 1.67 | 1.12 | 0.66 |
| `gsoc-2018.json` | 1.76 | 0.83 | 0.82 | 0.57 | 0.69 |
| `mesh.json` | 11.33 | 3.62 | 3.16 | 1.94 | 0.54 |
| `twitterescaped.json` | 6.20 | 3.90 | 3.39 | 1.48 | 0.38 |
| `Cargo.lock` (TOML) | 9.54 | 4.55 | 4.01 | 4.15 | 0.91 |
| `huge.xml` | 7.52 | 3.62 | 3.36 | 2.21 | 0.61 |
| `gigantic.svg` | 2.28 | 1.34 | 1.09 | 0.42 | 0.31 |
| nixpkgs, 34,232 files | 11.05 | 5.68 | 5.28 | 5.30 | 0.93 |

Two to three and a half times the handle before on JSON, twice on TOML, XML and Nix.
What the IR has past the probe's tenth is `ignore` asked a token and a loop's set as
bits and no table.

The trimmed automata, states of all modes, with a way, final: JSON 38, 4, 10 (141
states before the ones that lead to no token are out, most of them a character of
UTF-8 half read on the way to nothing); XML 243, 28, 28; TOML 339, 32, 34; Nix 169,
19, 39.

A handle's `parse`, cycles a byte, by its parts, and the emitted scanner with its walk
(Nix's emitted figure is `ast::parse`, to typed nodes):

| document | lex | walk | fold | parse | before | emitted |
|---|---:|---:|---:|---:|---:|---:|
| `canada.json` | 3.05 | 9.52 | 2.83 | 15.39 | 22.55 | 3.08 |
| `citm_catalog.json` | 2.06 | 4.05 | 1.18 | 7.29 | 12.47 | 2.29 |
| `twitter.json` | 1.97 | 4.38 | 1.15 | 7.51 | 11.80 | 2.08 |
| `mesh.json` | 3.71 | 8.58 | 4.54 | 16.83 | 24.48 | 4.52 |
| nixpkgs | 5.65 | 10.81 | 4.72 | 21.18 | 26.97 | 17.49 |

The walk of the tables is now more than half of a parse, and is the parser IR's.

Not done: a lexer over bytes that counts and one whose whitespace is no set of ASCII
have no IR and are run as before; a mode over the cap of states has none and a handle
of it is refused, as it was; the edge of a buffer is `ByteLexer::scan_step`'s still.

## A handle walks the tables by cells that say a whole step (2026-11-16, M4 Max, parso-plan-lab)

The interpreter's half of rung J7: `parso_core::ir_walk::ParseIr`, the tables a handle
walks. The walk of `Lr::parse_cols` ran as many instructions as the emitted one and
four to five times its cycles: it waits on loads, the state read from a cell and the
cell from the state, a rule's length and nonterminal from the rule, the state under it
from the stack. A cell is now a word that says all of its step, a row is a power of
two wide, and a state left by one rule of one symbol, whatever comes next, is gone
through with no load, the rule written with the shift or the goto before it. Bin
`accel`, cycles a byte on a performance core, the least of 5 passes; instructions a
byte of the walk beside, which are as they were:

| document | walk before | walk | ins before | ins | parse before | parse | emitted |
|---|---:|---:|---:|---:|---:|---:|---:|
| `canada.json` | 9.52 | 4.80 | 16.22 | 14.65 | 15.39 | 10.56 | 3.08 |
| `citm_catalog.json` | 4.05 | 2.32 | 7.00 | 6.57 | 7.29 | 5.61 | 2.28 |
| `twitter.json` | 4.38 | 2.33 | 7.51 | 6.86 | 7.51 | 5.51 | 2.17 |
| `mesh.json` | 8.58 | 5.19 | 23.29 | 20.37 | 16.83 | 13.11 | 4.51 |
| `random.json` | 7.53 | 4.72 | 15.11 | 13.81 | 13.38 | 10.00 | 3.36 |
| nixpkgs | 10.81 | 5.45 | 17.89 | 15.91 | 21.18 | 15.89 | 17.53 |

The emitted walk alone, its figure less the emitted scanner's, is 1.7 cycles a byte on
`canada.json` and 0.9 on `twitter.json`: a state that is code is predicted, a state
that is a number is waited for, and the walk of cells is at two and a half times it. A
handle of Nix parses to its tree in fewer cycles than the emitted parser to typed
nodes, which are not the same work. Of the shifts and gotos, those that go on through
a rule: JSON 20 of 51, XML 84 of 178, TOML 114 of 140, MessagePack 57 of 133, Nix
1,376 of 9,202; `dsl::report` says it of a grammar.

Not done: the emitted walk does not read this IR, `lr_arms.rs` being as it was; the
fold, a quarter to a third of a parse, is untouched; a state left by one rule of two
symbols or more reads the stack.

## The engines built while a program runs scan by the IR's automaton (2026-11-16, M4 Max, parso-plan-lab)

Rung J5 of the IR plan: `ByteLexer` keeps its merged automaton as the IR has it,
trimmed, each state with its way, and every scan of it is `ir::Automaton::token`: the
loops of `MergedByteDfa` are gone. `ModedByteLexer` is a `ByteLexer` a mode and the
counted engine reads its headers by one, so they scan by it too. Whitespace is a table
of 256 where it was a search of the set a byte. Bin `accel`, cycles a byte on a
performance core, the least of 5 passes, `ByteLexer::lex_str` or
`ModedByteLexer::lex_str_open` to a vector of spans, and a handle's `lex` beside:

| document | engine before | engine | handle |
|---|---:|---:|---:|
| `canada.json` | 9.44 | 2.81 | 2.81 |
| `citm_catalog.json` | 6.77 | 1.96 | 1.97 |
| `twitter.json` | 5.66 | 1.98 | 1.96 |
| `gsoc-2018.json` | 1.66 | 0.85 | 0.84 |
| `twitterescaped.json` | 5.72 | 3.89 | 3.94 |
| `Cargo.lock` | 8.76 | 5.32 | 4.66 |
| `huge.xml` | 6.87 | 4.70 | 3.52 |
| `gigantic.svg` | 2.22 | 1.29 | 1.33 |
| `large.plist` | 7.55 | 6.57 | 5.21 |
| nixpkgs | 9.73 | 6.91 | 5.72 |

The whitespace table alone took `citm_catalog.json` from 6.07 to 1.96. A lexer with
modes is behind the handle by its pull of one token a call.

Bytes that are not known to be text, `lex_bytes`, `next_span_at` and the streaming
`scan_step`, are scanned with the ways that are true of whole characters alone left
out: a string's body stops at a byte past ASCII and the table takes it. The automaton
being trimmed, a streaming read has its token where the tables that are not trimmed
would have asked for more input to find none; where it has no token the error is
asked of those tables, and they may ask for more, so an error is at the bytes it was.

## A lexer and a grammar's tables compiled while a program runs, a spike (2026-11-16, M4 Max, parso-jit-lab)

(The crate is removed: its tables' reader was of the IR's Rust as it was then, and the
walk it compiled is `parso-jit-cranelift`'s now, "A handle's walk compiled by
Cranelift" below. The lexer it compiled is at 87042af.)

Rung J8 of the IR plan. `parso-jit-lab` is a package of its own and no member of the
workspace, the one place with `unsafe`: Cranelift 0.137.1 compiles JSON's lexer, 38
states, a state a block, its row a chain of compares or a jump table, its way a loop
in line, a string's body by words of eight bytes; and JSON's LR(1) tables, 28 states,
a state a block that branches on the token it is shown. The code calls nothing. It is
held to the interpreter's tokens and the emitted scanner's on 14 documents and 5,600
of them cut short, and to `ParseIr::walk`'s tape on 5,600 damaged streams of kinds.
The least of 9 passes, a machine with other work; `jit/em` is the compiled code over
the Rust the macros emit.

The lexer, to a vector of kinds and a vector of spans:

| document | ins interp | ins jit | ins emitted | jit/em | cycles interp | cycles jit | cycles emitted | jit/em |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `apache_builds.json` | 13.01 | 8.24 | 7.29 | 1.13 | 1.94 | 2.28 | 1.38 | 1.65 |
| `canada.json` | 20.91 | 13.10 | 10.35 | 1.27 | 2.85 | 2.80 | 1.42 | 1.97 |
| `citm_catalog.json` | 11.91 | 10.99 | 8.46 | 1.30 | 2.05 | 4.48 | 1.50 | 2.99 |
| `github_events.json` | 10.47 | 6.98 | 5.98 | 1.17 | 1.75 | 1.88 | 1.11 | 1.69 |
| `gsoc-2018.json` | 4.94 | 4.16 | 2.94 | 1.41 | 0.81 | 0.99 | 0.55 | 1.81 |
| `instruments.json` | 15.47 | 11.10 | 9.67 | 1.15 | 2.59 | 3.86 | 1.70 | 2.27 |
| `marine_ik.json` | 24.49 | 15.63 | 14.99 | 1.04 | 3.69 | 4.52 | 2.34 | 1.93 |
| `mesh.json` | 25.02 | 15.43 | 14.18 | 1.09 | 3.48 | 3.63 | 2.22 | 1.64 |
| `mesh.pretty.json` | 14.86 | 12.36 | 9.48 | 1.30 | 2.46 | 4.11 | 1.65 | 2.50 |
| `numbers.json` | 19.92 | 12.86 | 9.87 | 1.30 | 2.71 | 3.04 | 1.74 | 1.75 |
| `random.json` | 19.70 | 9.89 | 10.14 | 0.97 | 2.90 | 2.29 | 1.68 | 1.37 |
| `twitter.json` | 12.16 | 8.05 | 6.95 | 1.16 | 1.99 | 2.66 | 1.23 | 2.17 |
| `twitterescaped.json` | 21.39 | 11.35 | 9.19 | 1.24 | 3.98 | 2.16 | 1.42 | 1.52 |
| `update-center.json` | 14.32 | 7.11 | 7.16 | 0.99 | 2.44 | 1.56 | 1.41 | 1.11 |

The threshold was 1.15 of the emitted scanner by instructions. Six documents of
fourteen are within it and eight are not, and by cycles none but `update-center.json`
is: the compiled lexer is slower than the interpreter on eight. Where a string's body
is most of the bytes it is at the emitted scanner's cost; where tokens are short or
whitespace is long it waits, one jump by a table for every token's first byte and
whitespace and digits a byte at a time. The first figures, before a token's first byte
was read once, whitespace's table handed in a register and an accepting state left
with no look at what was remembered, were 1.05 to 1.50 by instructions.

The walk of the tables over a document's kinds, a byte of the document:

| document | ins interp | ins jit | ins emitted | jit/em | cycles interp | cycles jit | cycles emitted | jit/em |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `apache_builds.json` | 8.03 | 3.67 | 6.96 | 0.53 | 2.53 | 0.38 | 0.99 | 0.39 |
| `canada.json` | 14.58 | 6.79 | 13.01 | 0.52 | 4.81 | 0.69 | 1.66 | 0.42 |
| `citm_catalog.json` | 6.64 | 3.05 | 5.60 | 0.54 | 2.33 | 0.35 | 0.80 | 0.43 |
| `github_events.json` | 5.99 | 2.68 | 5.29 | 0.51 | 2.01 | 0.33 | 0.81 | 0.40 |
| `gsoc-2018.json` | 1.77 | 0.81 | 1.53 | 0.53 | 0.60 | 0.08 | 0.22 | 0.38 |
| `instruments.json` | 9.72 | 4.50 | 8.52 | 0.53 | 3.21 | 0.48 | 1.27 | 0.38 |
| `marine_ik.json` | 20.08 | 9.21 | 18.92 | 0.49 | 6.29 | 0.95 | 2.93 | 0.32 |
| `mesh.json` | 20.10 | 9.47 | 18.66 | 0.51 | 5.05 | 0.95 | 2.55 | 0.37 |
| `mesh.pretty.json` | 9.29 | 4.35 | 8.70 | 0.50 | 2.34 | 0.43 | 1.15 | 0.38 |
| `numbers.json` | 12.94 | 6.00 | 12.05 | 0.50 | 3.08 | 0.60 | 1.60 | 0.38 |
| `random.json` | 13.64 | 6.29 | 11.86 | 0.53 | 4.58 | 0.67 | 1.62 | 0.41 |
| `twitter.json` | 6.82 | 3.15 | 6.00 | 0.52 | 2.33 | 0.37 | 0.89 | 0.41 |
| `twitterescaped.json` | 7.66 | 3.53 | 6.74 | 0.52 | 2.61 | 0.41 | 1.00 | 0.41 |
| `update-center.json` | 9.40 | 4.32 | 8.17 | 0.53 | 3.23 | 0.49 | 1.21 | 0.41 |

The compiled walk is at a half of the emitted walk's instructions and four tenths of
its cycles, and a seventh of the interpreter's cycles. It writes a tape of its own
form into room made before it runs, where the emitted walk pushes to a vector, so
part of that is the tape and not the walk.

What compiling costs, Nix, the least of 9: the lexer's 4 modes of 169 states in 14.2
ms to 128,256 bytes of code, 19.0 with Cranelift's verifier on; the walk of 719 states
in 226 ms to 1,006,864 bytes, 267 with the verifier; beside them a handle of Nix, its
checks, automata and tables, is built in 207 ms. JSON's lexer is 6 to 10 ms and 14,804
bytes, its walk 3 ms and 4,104. Nix's compiled code is held on 34,232 files of nixpkgs,
every one lexed as the interpreter lexes it and walked to the handle's tape; its walk
is 2.15 cycles a byte of the files where the interpreter's is 5.49, 10.38 instructions
for 15.95; its lexer, a call a token with the stack of modes kept in Rust, is 4.74
cycles for 5.15 and 20.24 instructions for 20.13, which is nothing gained.

Threads: 16 of them, 3,000 rounds each, half compiling a lexer, running it and freeing
its module, half running one compiled before, 24,000 modules made and freed beside
code that runs: held, 9.0 s. `cranelift-jit` maps its memory writable and then
executable by `mprotect`, with no `MAP_JIT`, which a process under the hardened
runtime is refused.

## A handle's walk compiled by Cranelift (2026-11-16, M4 Max, parso-plan-lab)

Rung J9 of the IR plan, for the walk: `parso-jit-cranelift`, a back end of
`parso_core::ir_walk` and a member of the workspace, the spike's walk compiled from
`ParseIr` with a compare before every store and load. `Handle::build_with(&parser,
Arc::new(Cranelift::new()))`. Bin `accel`, the walk of a document's kinds to a new
tape, a byte of the document, the least of 7 passes for cycles on a performance core
and of 5 for instructions; `emitted` is the emitted scanner and walk less the emitted
scanner. All three write a tape of the same reductions into a vector made for the
call: the interpreter and the emitted walk grow theirs, the compiled walk asks for two
reductions a token before it starts.

| document | cycles interp | cycles jit | cycles emitted | ins interp | ins jit | ins emitted | parse interp | parse jit |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `apache_builds.json` | 2.53 | 0.40 | 0.97 | 8.03 | 3.80 | 6.91 | 6.32 | 4.22 |
| `canada.json` | 4.73 | 0.73 | 1.67 | 14.56 | 7.11 | 13.00 | 11.00 | 6.95 |
| `citm_catalog.json` | 2.34 | 0.36 | 0.81 | 6.63 | 3.16 | 5.58 | 5.88 | 3.89 |
| `github_events.json` | 2.00 | 0.33 | 0.83 | 6.00 | 2.77 | 5.19 | 5.40 | 3.72 |
| `gsoc-2018.json` | 0.58 | 0.08 | 0.22 | 1.76 | 0.84 | 1.52 | 1.85 | 1.34 |
| `instruments.json` | 3.22 | 0.49 | 1.24 | 9.72 | 4.66 | 8.50 | 7.89 | 5.17 |
| `marine_ik.json` | 6.14 | 0.99 | 2.84 | 19.98 | 9.68 | 18.46 | 14.54 | 9.23 |
| `mesh.json` | 5.16 | 1.00 | 2.54 | 20.31 | 9.99 | 18.58 | 13.44 | 9.55 |
| `mesh.pretty.json` | 2.37 | 0.46 | 1.17 | 9.23 | 4.58 | 8.53 | 7.17 | 5.25 |
| `numbers.json` | 3.08 | 0.64 | 1.66 | 12.94 | 6.33 | 12.01 | 9.10 | 6.63 |
| `random.json` | 4.64 | 0.69 | 1.78 | 13.59 | 6.52 | 11.83 | 10.98 | 6.98 |
| `twitter.json` | 2.30 | 0.37 | 0.92 | 6.78 | 3.26 | 5.94 | 5.90 | 3.99 |
| `twitterescaped.json` | 2.58 | 0.42 | 1.03 | 7.62 | 3.66 | 6.68 | 8.08 | 5.97 |
| `update-center.json` | 3.20 | 0.51 | 1.21 | 9.35 | 4.47 | 8.11 | 7.49 | 4.83 |
| nixpkgs, 34,232 files | 5.45 | 1.90 | | 15.91 | 9.27 | | 16.25 | 12.41 |

The compiled walk is at 0.14 to 0.21 of the interpreter's cycles on JSON and 0.35 on
Nix, and at 0.35 to 0.44 of the emitted walk's cycles and a half of its instructions,
as the spike had it. `parse` is a handle's whole parse to its tree, cycles a byte: 0.63
to 0.74 of what it was on JSON, 0.76 on Nix, the lexer and the fold being the rest and
as they were. Nix's emitted parser builds typed nodes and is not set beside it.

To compile: JSON's tables, 28 states, 1.6 to 2.4 ms; Nix's, 719 states, 211 to 217 ms,
a megabyte of code by the spike's count, a handle of Nix being built in about 0.2 s
before it.

The first figures were a half again worse on the documents of long lists,
`canada.json` 11.97 instructions for 7.11: the stack began at 1,024 states, JSON's
lists nest to the right in its grammar, and a walk that filled it was run again from
the start with four times the room. The stack now begins at a state a token.

Not done: a refused input is walked twice, by the code and then by the tables for what
could have stood there; a walk that fills a buffer starts over where it could go on;
the jump by a table keeps Cranelift's guard against speculation, `csdb`, which no flag
of 0.137 takes off; a lexer is not compiled; only aarch64 macOS.

## The emitted walk asks for its tape's room before it starts (2026-11-16, M4 Max, parso-plan-lab)

`parse_kinds` of a grammar's expansion pushed to the vector it was handed and let it
grow. It now asks for two reductions a token first, as the compiled walk does; the
tables, the decisions and the tape are as they were. Bin `accel`, the emitted walk
alone, its figure less the emitted scanner's, a byte of the document; instructions of
3 passes, and cycles on a performance core of 7 passes, each side run twice on a
machine with other work:

| document | instructions before | after | cycles before | after |
|---|---|---|---|---|
| `canada.json` | 13.00 | 12.81 | 1.75, 1.72 | 1.71, 1.69 |
| `marine_ik.json` | 18.34 | 17.64 | 2.84, 2.73 | 2.57, 2.62 |
| `mesh.json` | 18.79 | 18.46 | 2.58, 2.59 | 2.59, 2.50 |
| `github_events.json` | 5.19 | 4.85 | 0.81, 0.82 | 0.74, 0.76 |
| `citm_catalog.json` | 5.58 | 5.44 | 0.80, 0.83 | 0.83, 0.79 |
| `twitter.json` | 5.94 | 5.90 | 0.88, 0.95 | 0.92, 0.91 |
| `random.json` | 11.90 | 11.76 | 1.62, 1.63 | 1.78, 1.72 |
| `twitterescaped.json` | 6.68 | 6.63 | 0.97, 0.94 | 1.01, 1.04 |
| `update-center.json` | 8.11 | 8.07 | 1.18, 1.19 | 1.22, 1.25 |

Instructions are down on each of the fourteen documents, by 0.5% to 7%. Cycles
are down on most and up by 0.03 to 0.1 on three, `random.json`, `twitterescaped.json`
and `update-center.json`, each figure being the difference of two measured apart.
nixpkgs, 34,232 files, scanner and walk together: 80.02 instructions to 77.98, 17.4
cycles to 16.8.

`ab.py 46d81a1 . --bin tree`, the stage `tape`, MB/s: `github_events.json` 2,250 to
2,335, +3.8% where the base's layouts stand 1.9% apart; `numbers.json` +2.0%,
`random.json` +1.7%, `canada.json` +1.3%, `citm_catalog.json` +0.7%, `mesh.json` +0.5%
and `twitter.json` 0.0%, each inside its spread, none slower. `--bin typed`, which
reads by the one pass and calls no `parse_kinds`: no row of JSON, TOML or XML past its
spread. One row is slower past it in both of two runs and is not explained:
`apache_builds.bson` `dom`, 772 to 760, -1.5% and -2.0%, in a reader that never calls
the walk, its code moved by the two lines only as the linker lays it out; rows of
`serde_json`, `rmp` and `ciborium`, which no line here touches, moved past their
spreads by as much in the same runs.

## The emitted walk is printed from the IR (2026-11-16, M4 Max, parso-plan-lab)

The direct-coded `parse_kinds` of a grammar's expansion, a `match` a state, is printed
from `ParseIr`, the cells a handle walks and the Cranelift back end compiles, where it
was printed from the LR plan: a shift and a goto write the rules of one symbol that
follow of themselves and land past them, so such a rule is a store and no step. The
tape is the walk's own while it walks, taken from the vector it is handed and put
back, so its length and room are not read back through the caller's reference at each
push. The tapes of what is taken and the errors of what is refused are as they were;
what a refused walk leaves in the tape is not held to be what it was, a folded rule
being written before the token after it is asked; no caller reads it.
Bin `accel`, the emitted walk alone, its figure less the emitted scanner's, a byte of
the document; instructions the least of 3 passes, cycles on a performance core of 5,
on a machine with other work; the compiled walk beside:

| document | instructions before | folded | and the tape its own | compiled | cycles before | after | compiled |
|---|---|---|---|---|---|---|---|
| `apache_builds.json` | 6.73 | 6.12 | 5.82 | 3.80 | 0.95 | 0.82 | 0.40 |
| `canada.json` | 12.81 | 11.42 | 10.86 | 7.11 | 1.67 | 1.34 | 0.73 |
| `citm_catalog.json` | 5.45 | 5.23 | 4.98 | 3.16 | 0.76 | 0.72 | 0.36 |
| `github_events.json` | 4.85 | 4.42 | 4.21 | 2.77 | 0.71 | 0.65 | 0.33 |
| `marine_ik.json` | 17.64 | 15.37 | 14.57 | 9.68 | 2.49 | 1.96 | 0.99 |
| `mesh.json` | 18.46 | 15.64 | 14.81 | 9.99 | 2.51 | 1.89 | 1.00 |
| `numbers.json` | 11.75 | 9.89 | 9.35 | 6.33 | 1.62 | 1.19 | 0.64 |
| `random.json` | 11.75 | 10.70 | 10.17 | 6.52 | 1.66 | 1.40 | 0.68 |
| `twitter.json` | 5.90 | 5.39 | 5.13 | 3.26 | 0.88 | 0.75 | 0.37 |
| `twitterescaped.json` | 6.63 | 6.06 | 5.77 | 3.66 | 0.99 | 0.85 | 0.42 |
| `update-center.json` | 8.07 | 7.38 | 7.02 | 4.47 | 1.20 | 1.04 | 0.51 |
| nixpkgs, 34,232 files | 8.14 | | 7.12 | 9.27 | 2.30 | 2.14 | 1.89 |

Instructions are down by 9% to 20% on the fourteen JSON documents and 12.5% on Nix,
whose column in `accel` is now the emitted scanner and walk as JSON's is, where it was
the whole parse to a tree. The compiled walk is still at 0.65 of the emitted walk's
instructions on JSON and about a half of its cycles; on Nix the emitted walk is under
the compiled one's instructions and over its cycles.

`ab.py 66b3aa5 . --bin tree`, MB/s, median and best of four layouts beside the base's
spread: the stage `tape` `mesh.json` 1,009 to 1,147, +13.7%, `numbers.json` +12.8%,
`canada.json` +11.9%, `github_events.json` +6.0%, `random.json` +5.7%, `twitter.json`
+5.2%, `citm_catalog.json` +1.5% inside its 3.5%; the stage `fold`, which walks and
then folds, +3.6% to +8.8% on six and +0.4% on `citm_catalog.json`; no row slower past
its spread. `--bin typed`: one row was slower past its spread, `rpm_primary.xml`
`grammar`, 108 to 105, -3.2% where the layouts stand 1.9% apart; its instructions a
byte are 216.77 to 215.17, and run again it is -1.8% inside a spread of 6.8%, with
`events` of the same document, which no line here touches, moving as much, so it is
taken for the machine's other work.

Two things were tried and are not kept. One `match` of the state and the column
together, a state being where its row starts, for one jump a step where there were
two: 11.97 instructions on `canada.json` for the 11.42 of the fold alone, and
the lab's `accel` built in 61 s for 34. The token read only as one is taken, kept in a
variable: the same instructions to the hundredth, the compiler having done it.

What it costs: parso-nix builds in 30.1 s where it built in 26.6, the least of two
each, its library 12,061,344 bytes for 11,993,736, and its expansion 3,426,680 bytes
for 3,264,629, a goto's arm having the rules after it. `MAX_DIRECT_STATES` is as it
was. Not done: the tabled form, which no grammar of the repository takes, walks its
own rows as before and folds nothing; the errors are said from those rows by both.

## A handle's lexer compiled by Cranelift (2026-11-16, M4 Max, parso-plan-lab)

The lexer of the IR plan's back end: `parso-jit-cranelift` compiles a `LexIr` as it
compiles a `ParseIr`, `Backend::scan`, and a handle built with `Cranelift` lexes by
the code. One function of all the modes: a state a block; a token's first byte and
the whitespace before it asked by one jump by a table, and each kind's code ending in
its own, where the lexer has 48 kinds or fewer; a string's body, a number's digits, a
set that is ASCII but six bytes or fewer and a run of one byte of whitespace passed by
words of eight bytes, the lowest mark exact; a row with four runs of bytes or fewer
off its most common state a chain of compares, the bytes its way has passed asked
nothing; what a kind does to the stack of modes and whether the grammar ignores it
known as it is compiled; a compare before every load and store, and where the tokens
or the stack have no more room the code stops and is gone on with from that token.
Bin `accel`, a byte of the document, instructions the least of 5 passes and cycles on
a performance core the least of 7, on a machine with other work: the interpreter
(`LexIr::lex_str` under `Handle::lex`), the compiled scan, and the emitted scanner.

| document | ins interp | ins jit | ins emitted | jit / emitted | cycles interp | cycles jit | cycles emitted | jit / interp |
|---|---|---|---|---|---|---|---|---|
| `apache_builds.json` | 14.81 | 5.87 | 7.29 | 0.81 | 2.46 | 1.44 | 1.36 | 0.59 |
| `canada.json` | 23.04 | 7.63 | 10.35 | 0.74 | 3.19 | 1.90 | 1.40 | 0.60 |
| `citm_catalog.json` | 13.24 | 4.41 | 8.46 | 0.52 | 2.27 | 0.94 | 1.49 | 0.41 |
| `github_events.json` | 11.74 | 4.73 | 5.98 | 0.79 | 2.05 | 1.13 | 1.16 | 0.55 |
| `gsoc-2018.json` | 5.35 | 2.91 | 2.94 | 0.99 | 0.93 | 0.63 | 0.57 | 0.68 |
| `instruments.json` | 17.54 | 6.94 | 9.67 | 0.72 | 2.90 | 1.45 | 1.73 | 0.50 |
| `marine_ik.json` | 27.76 | 9.40 | 14.99 | 0.63 | 4.31 | 2.34 | 2.36 | 0.54 |
| `mesh.json` | 28.20 | 10.55 | 14.18 | 0.74 | 4.26 | 1.84 | 2.23 | 0.43 |
| `mesh.pretty.json` | 16.23 | 7.05 | 9.48 | 0.74 | 2.73 | 1.36 | 1.73 | 0.50 |
| `numbers.json` | 21.99 | 7.27 | 9.87 | 0.74 | 3.12 | 1.44 | 1.72 | 0.46 |
| `random.json` | 23.11 | 7.53 | 10.14 | 0.74 | 3.54 | 1.63 | 1.77 | 0.46 |
| `twitter.json` | 13.67 | 5.06 | 6.95 | 0.73 | 2.27 | 1.11 | 1.29 | 0.49 |
| `twitterescaped.json` | 21.85 | 7.85 | 9.19 | 0.85 | 4.02 | 2.24 | 1.48 | 0.56 |
| `update-center.json` | 16.52 | 5.05 | 7.16 | 0.71 | 2.54 | 1.34 | 1.50 | 0.53 |
| `Cargo.lock` | 27.53 | 13.40 | 20.58 | 0.65 | 5.28 | 3.97 | 4.10 | 0.75 |
| `gigantic.svg` | 9.53 | 3.84 | 3.08 | 1.25 | 2.11 | 0.48 | 0.42 | 0.23 |
| `huge.xml` | 21.42 | 10.23 | 13.63 | 0.75 | 4.26 | 2.43 | 2.14 | 0.57 |
| `large.plist` | 31.06 | 10.84 | 18.64 | 0.58 | 6.08 | 2.44 | 3.03 | 0.40 |
| `libreoffice_document.fodt` | 22.61 | 11.34 | 14.91 | 0.76 | 4.20 | 2.79 | 2.36 | 0.66 |
| `medium.svg` | 16.68 | 7.90 | 10.40 | 0.76 | 3.37 | 1.85 | 1.58 | 0.55 |
| `rpm_other.xml` | 19.06 | 8.50 | 12.95 | 0.66 | 3.59 | 1.78 | 1.98 | 0.50 |
| `rpm_primary.xml` | 29.75 | 12.42 | 18.51 | 0.67 | 5.39 | 3.03 | 2.84 | 0.56 |
| `sample_rss.xml` | 13.57 | 6.35 | 8.56 | 0.74 | 2.68 | 1.35 | 1.30 | 0.50 |
| nixpkgs, 34,232 files | 25.27 | 13.10 | 20.75 | 0.63 | 6.33 | 4.85 | 5.30 | 0.77 |

The threshold the spike's lexer missed was 1.15 of the emitted scanner's instructions,
and no slower than the interpreter by cycles: on the fourteen JSON documents the
compiled scan is at 0.52 to 0.99 of the emitted scanner's instructions and at
0.41 to 0.68 of the interpreter's cycles; of the emitted scanner's cycles at 0.63 to
1.51, over it where numbers or escapes are most of the bytes. `Cargo.lock` is
TOML's, the eight after it XML's, six modes of 35 kinds, and nixpkgs Nix's, four modes of 74
kinds, so with a jump for a mode and none for a kind.

A handle's whole parse to its tree by the compiled scan and walk, cycles a byte, the
interpreter's beside it: `canada.json` 5.42 for 10.87, `twitter.json` 2.73 for
5.81, `citm_catalog.json` 2.46 for 5.82, nixpkgs 11.40 for 16.49; the fold to
the tree, which no back end has, is now a third to a half of it.

To compile the scan and the walk of a handle, and the code of each, `PARSO_JIT_DUMP`'s
count: JSON 12.6 to 15.5 ms, 42,684 bytes of scan and 4,188 of walk; TOML 89 to 101 ms,
390,068 and 24,932; XML 61 to 73 ms, 274,888 and 17,176; Nix 279 to 326 ms, 234,816 and
929,288, the walk alone having been 211 to 217.

The first figures had XML's `gigantic.svg` at 13.08 instructions for the interpreter's
9.53: an attribute's value ends at any of four bytes, which the IR has as a set and
the code passed a byte at a time by a table. A set that is ASCII but six bytes or
fewer is now passed as a string's body is, 3.84.

Not done: a lexer whose whitespace is no set of bytes and one with a mode past the cap
of merged states are declined, the handle lexing by the interpreter; a refused input
is lexed twice, by the code and then by the IR for its error; a state entered at the
byte that ends its way reads a word first, which is what `twitterescaped.json` pays;
a set of more than six bytes off ASCII is passed a byte at a time; no profile was
taken, the threshold being met by the first build; only aarch64 macOS.

## XML's, TOML's and Nix's scanners printed from their IR (2026-11-16, M4 Max, parso-plan-lab)

The scanner `lexer!` emits for a lexer with modes is each mode's merged automaton as it
stands in the lexer's IR, printed as Rust by `parso-macros/src/ir_arms.rs`: a state a
block of code, its way and then a `match` of the next byte by its row, a state one
other leads to written inside that one's arm, a state several lead to a labelled place,
the places nested so that every jump is a `break` or a `continue`. It was the
planner's shapes, a literal, a run, a delimited body or a family a token, and where a
mode had a token of no shape, a number or a date beside another, the merged automaton
walked from its tables a byte at a time, which is what TOML and Nix had in every mode.
A lexer of one mode, JSON's, kept the shapes for a commit; see below.

Bin `accel`, the emitted scanner, a byte of the document; instructions the least of 3
passes, cycles on a performance core of 7, the base in two runs, on a machine with
other work:

| document | instructions before | after | cycles before | after |
|---|---|---|---|---|
| `gigantic.svg` | 3.08 | 3.12 | 0.42, 0.42 | 0.42 |
| `huge.xml` | 13.63 | 11.77 | 2.16, 2.14 | 2.07 |
| `large.plist` | 18.64 | 16.26 | 3.14, 3.10 | 3.18 |
| `libreoffice_document.fodt` | 14.91 | 12.53 | 2.39, 2.36 | 2.20 |
| `medium.svg` | 10.40 | 8.51 | 1.61, 1.55 | 1.57 |
| `rpm_other.xml` | 12.95 | 10.70 | 2.04, 1.98 | 1.87 |
| `rpm_primary.xml` | 18.51 | 15.50 | 2.98, 2.81 | 2.87 |
| `sample_rss.xml` | 8.56 | 7.37 | 1.32, 1.34 | 1.35 |
| `Cargo.lock` | 20.57 | 13.33 | 4.02, 4.09 | 2.09 |
| nixpkgs, 34,232 files | 20.77 | 15.28 | 5.28, 5.28 | 3.89 |

Nix's scanner and emitted walk together, 27.90 instructions to 22.42 and 7.50 cycles to
6.14. The lab's `counters` bin, under root, the user-mode cycles a token of
`structural` in two runs each: `libreoffice_document.fodt` 21.2 and 20.8 to 19.2 and
19.1, `huge.xml` 20.6 and 20.4 to 19.2 and 18.8, `medium.svg` level, 24.3 and 24.0
to 24.7 and 24.2, its branches missed going from 0.057 a token to 0.105 and paid for by
a fifth fewer instructions. `ab.py 0742226 . --bin typed`, MB/s, median of four
layouts beside the base's spread: `scan-struct` +1.9% to +19.1% on the eight XML
documents, `rpm_other.xml` +19.1%, `huge.xml` +12.8%, `sample_rss.xml` +10.2%,
`libreoffice_document.fodt` +9.8%; `events` +0.9% to +7.2%; no XML row slower. The rows
past their spread are of code this does not touch: `marine_ik.json` `dom` -0.7% with its
best +2.2%, MessagePack's and CBOR's rows, `numbers.cbor` `typed` -4.4% past 3.5.

What it costs: TOML's lexer expansion 2,513,365 bytes to 600,342, XML's 532,734 to
385,522; the dumps, TOML 2,573,386 to 728,169, Nix 1,576,080 to 696,295; parso-nix's
library 12,062,632 bytes to 9,516,704; built, the least of two after its grammar is
touched, parso-nix 30.6 s to 33.7, parso-toml 12.3 to 13.3, parso-xml 2.1 and 2.1.

The first build had XML slower than the shapes: `libreoffice_document.fodt` 2.80 cycles
for 2.39, `medium.svg` 1.75 for 1.61, and in the screen `scan-struct` -15.2% and -9.9%.
A name, `[^'<' '>' '/' …]+`, is all of ASCII but thirteen bytes, so it was read by words
of eight while every byte is in 48..=127 and no hole, the words stopping at each byte
outside that, and `style:font-name` stops at its dash; the shapes read it a byte at a
time by a table. A run within two bytes of a token's start now asks `SPAN_HEAD`,
sixteen, bytes singly before words. Eight left `libreoffice_document.fodt` at 2.67 and
2.69; sixty-four put it at 2.31 and 2.24 and gave back `huge.xml`, 2.08 and 2.04, and
`rpm_primary.xml`, 2.79 and 2.81; sixteen is the one with no XML document over the
shapes. That was chosen on the eight XML documents it is judged on here, all of them
seen while choosing, so for XML it is not a held-out figure. `Cargo.lock`, whose
expansion it changes too, was not looked at while choosing: at none, eight, sixteen and
sixty-four it is at 2.10 and 2.05, 2.10 and 2.02, 2.07 and 2.08, 2.11 and 2.12 cycles,
unmoved. Nix's expansion has no such run near a token's start and is the same at
each.

The lexer of one mode, first an anti-result. Printed the same way, JSON's scanner took
1% to 10% fewer instructions, `numbers.json` `scan` +28% and `canada.json` +7% to +11%
in the screens, and the `counters` bin had its user-mode cycles a token level or under
the shapes' on all fourteen documents, `github_events.json` 17.1 and 16.6 to 16.7 and
16.7, `twitter.json` 14.6 and 14.7 to 14.8 and 14.7. But `ab.py 0742226 . --bin tree`
had the stage `scan` slower past its spread in three runs: `github_events.json` -4.8%,
-6.8% and -5.1%, `twitter.json` -4.0% to -7.1%, `citm_catalog.json` -4.3% in one, and
the stages after it by as much; with the two binaries held to a performance core,
`taskpolicy -t 0 -l 0`, `github_events.json` 3,918 MB/s to 3,644 and `twitter.json`
3,521 to 3,276, again; with every function aligned to 64 bytes, still 5% under. The
`typed` bin times the same call, `jsontoken::structural`, and had `twitter.json` +1.5%.
The wrappers that allocate the buffers are the same text; the token pushed before its
span, as the shapes do, changed nothing. So JSON kept the shapes for a commit.

## JSON's scanner printed from its IR too, and `arms.rs` gone (2026-11-16, M4 Max, parso-plan-lab)

What the `tree` rows were. The `tree` bin has its own copy of JSON's lexer and calls only
`structural`, never `structural_into`, so the compiler inlined the scanner's loop,
`structural_from`, into `structural` there, where in parso-json, with two callers, it is
a function of its own. The shapes' scanner inlined in the `tree` bin is faster than the
same scanner anywhere else: `scan` MB/s by the median of 31 passes, `twitter.json` 3,246
to 3,469 in `tree` and 2,964 to 3,053 in a probe bin with the same lexer inlined into a
closure, `github_events.json` 3,740 to 3,898 and 3,458 to 3,585; the `typed` bin, the
loop out of line, 3,216 and 3,648 in its screen. The printed scanner is 3,196 to 3,291
and 3,513 to 3,713 in `tree`, 3,238 to 3,245 and 3,319 to 3,481 in the probe, 3,217 and
3,665 in `typed`: the same in each. Instructions in `tree`, a byte, the shapes and the
printed: `github_events.json` 5.80 and 5.86, `twitter.json` 6.79 and 6.73,
`citm_catalog.json` 8.44 and 8.31, `canada.json` 10.59 and 10.37; cycles on a
performance core 1.06 and 1.12 to 1.14, 1.19 and 1.22, 1.37 and 1.43, 1.40 and 1.27.
So the shapes had one placement in one binary that the printed code does not reach, with
fewer instructions, and that the shapes reach nowhere else. Not explained further: the
two codes' blocks differ throughout, and no single difference was found that moves it.

What is done: `structural_from` is `#[inline(never)]` in every expansion, so a lexer's
scanner is one code whichever wrappers a crate calls; JSON is printed by
`parso-macros/src/ir_arms.rs` as the lexers with modes are; `arms.rs`, 1,347 lines, is
deleted, and with it `report`'s `Scan` and the shapes' gate (`ModeReport::emitted` says
whether a scanner is emitted, `LexerReport::printed` is gone); `#[plan(states = N)]` is
what `#[plan]` forces. The planner stays in `parso-core`, read by the macro only for a
delimited token's `ESCAPE_NEEDLES`.

`ab.py 66efffe . --bin typed`, the JSON rows and the binary formats beside them: none
slower past its spread; `numbers.json` `scan` +27.7% and `typed` +9.0%, `canada.json`
`scan` +7.6%, `twitterescaped.json` `scan` +6.9% and `typed` +4.2%, `twitter.json` and
`github_events.json` level, `citm_catalog.json` -2.9% inside a spread of 6.4%. `--bin
tree`, which stays the anti-result above: `numbers.json` `scan` +28.1%, `canada.json`
+9.9%, `mesh.json` +6.2%, and `twitter.json` -7.7%, `github_events.json` -5.2%,
`citm_catalog.json` -4.4%, past spreads of 1.4% to 2.7%, the stage `typed` -3.7%, -2.0%
and -1.7%.

Tried and not kept: the kinds of a row's punctuation as an arm each with its constant,
`FINALS_BY_TABLE` past any row, `twitter.json` 1.29 cycles a byte for 1.22; tokens
gathered sixty-four at a time in arrays on the stack and appended, `twitter.json` `scan`
3,000 MB/s for 3,200, every document slower.

## The counted lexers' headers printed from their IR (2026-11-16, M4 Max, parso-plan-lab)

A counted byte lexer's headers, where a first byte doesn't settle them, were found by
their automaton's tables written out by `fallback_code`, the walk of the old emitter
that no text lexer used any more, or by a table a byte where the headers are a prefix
code with no run (`brisk`). Now they are an IR, `CountedLexer::headers_ir`, whose
whitespace is none (an IR may have whitespace that is no byte at all, where it was
made with the byte zero as a stand-in), printed by `ir_arms.rs` as a text lexer's
scanner is, the IR baked as a constant inside the function for the error and the
states past the budget; a prefix code with no way in it is walked by a table a byte
made of the IR's automaton, as it was. Which tier each format is in: MessagePack and
CBOR a table by first byte, as they were; DER and protobuf the table a byte; HTTP and
BSON printed.

The measure: the lab bins, instructions a byte the least of the passes and cycles on
a performance core, base and printed. HTTP, whose lines are runs the IR passes by its
ways where the old walk read a byte a load: `browser` `scan` 9.36 to 5.43 instructions
and 5.52 to 0.94 cycles, `head` 7.25 to 2.20 cycles; `api` `scan` 5.21 to 1.78 cycles,
`head` 7.99 to 4.15; `responses` `scan` 3.92 to 1.48, `head` 7.22 to 3.58; httparse
2.60, 1.17 and 2.01 beside them. BSON, whose names up to their zero byte are a run of the
IR's way where the old walk had its own run states: `ab.py 2aafd4b . --bin typed --docs
bson`, `scan` +62% to +132% on the eleven documents, `walk` +58% to +126%, `typed` +29%
to +48%, `dom` +13% to +32%, the `bson` crate's rows and the writers inside their spreads
but `update-center.bson` `bson-dom` +6.1%, which nothing here touches.

What it costs, the expansions in bytes: BSON's grammar 696,875 to 646,986, HTTP's
219,223 to 124,479, DER's 234,809 to 199,193, protobuf's 686,335 to 605,929, the IR's
tables being of `u16` where the old ones were of `u32`. `fallback_code`, 258 lines of
parso-macros, is deleted, and `CountedLexer::automaton` and `top_automaton` with it;
`lex::stuck_error` is no longer public, no emitted code calling it.

Tried and not kept: DER's and protobuf's headers printed as code. DER's certificates
`scan` 2.73 to 2.55 cycles, `walk` 3.06 to 2.69, `typed` 4.67 to 4.45, with more
instructions, 13.08 to 15.38; but `ab.py 2aafd4b . --bin protobuf --column -1`:
`events.pb` `typed` -2.6% past a spread of 2.2% and `series.pb` `typed` -2.3% past
1.3%, `prost`'s rows inside theirs; instructions of `events.pb` 55.8 to 58.0, of
`tree.pb` 68.2 to 71.8. The table made of the IR reads both as before to the hundredth
of an instruction, so such headers are walked by it and DER's gain is given up.

After it, the planner: `lexer!` read `parso_core::planner` only for a delimited token's
`ESCAPE_NEEDLES`, and now reads them off the IR, the needles of the state a token's
first byte leads to where no other kind is come to from there; every expansion is the
same to the byte, so nothing is measured. `planner.rs`, 781 lines, is deleted with
`tests/plan.rs`, `tests/d5.rs` and the plan goldens.

## A refused input, lexed once (2026-11-16, M4 Max, parso-plan-lab)

A handle's scan said only that an input was refused, and the handle lexed it again by
the IR for its error; its walk said which token, and the handle walked the tables to
that token twice, `Lr::parse_cols` to find it and its error's replay to say what could
have stood there. Now `CompiledScan::scan` gives the error, the compiled scan saying it
from where it stopped, the token it found none for and the mode on top
(`LexIr::refusal`), or a mode left at the base; and the handle asks the tables only
for the error at the token the walk refused, `Lr::refused_at`, one replay, as the
emitted parser does. Bin `accel PASSES refused`: each document whole, then with a byte
no token is, `\u{1}`, put before the `,` (JSON) or `;` (Nix) nearest 90% of it, then
with that token doubled, which the grammar refuses there; `Handle::parse`, a byte of
the document, by the interpreter and by the Cranelift back end. Instructions the least
of 3 passes, cycles on a performance core of 7, before and after:

| document | ins jit taken | jit lex refused | jit walk refused | cycles jit taken | jit lex refused | jit walk refused |
|---|---|---|---|---|---|---|
| `canada.json` | 35.77 | 24.56 to 7.43 | 44.73 to 28.34 | 5.36 | 4.33 to 1.86 | 20.26 to 11.80 |
| `citm_catalog.json` | 15.95 | 14.02 to 3.99 | 20.19 to 13.30 | 2.49 | 2.59 to 0.87 | 8.63 to 5.11 |
| `github_events.json` | 15.04 | 13.31 to 4.63 | 18.55 to 12.60 | 2.59 | 2.61 to 1.08 | 7.78 to 4.76 |
| `mesh.json` | 51.29 | 28.60 to 9.10 | 51.73 to 33.39 | 7.01 | 4.58 to 1.64 | 14.75 to 9.02 |
| `twitter.json` | 17.28 | 14.67 to 4.58 | 21.68 to 14.43 | 2.75 | 2.67 to 1.01 | 9.15 to 5.46 |
| `twitterescaped.json` | 21.48 | 25.06 to 7.14 | 26.38 to 18.30 | 4.07 | 5.43 to 2.03 | 11.19 to 7.07 |
| nixpkgs, 34,168 files | 47.27 | 36.15 to 17.46 | 59.33 to 43.65 | 11.38 | 10.26 to 5.41 | 26.78 to 18.21 |

The interpreter's handle gains the same way, its scan having dropped its error too:
`twitter.json` lex refused 22.39 instructions to 12.38, walk refused 33.53 to 26.37.
What is left of a refused walk is the replay: by cycles it is still twice a parse
taken, the tables' walk a token at a time being several times the compiled walk's;
see the next section.

## A refused walk said from its stack, and a full buffer gone on with (2026-11-16, M4 Max, parso-plan-lab)

After the section above the error of a refused walk was the tables' replay, a token
at a time. Now the compiled walk is run again to the token before the one it refused,
with no end said to follow: it stops where the kinds run out and gives its stack
(`CompiledWalk::stack`), and the error is said from that stack (`ir_walk::refused`):
its top is the state the walk folded to, put back as the shift the tables take there,
and `Walk::expected_over` asks the tables what could have stood after it. The
interpreter's walk does the same; a handle with no walk asks the tables as before
(`Handle::parse_kinds_by_tables`, kept to hold the two to each other). And where the
stack or the tape is full the compiled walk stops at the state it has come to,
nothing of the step done, and is gone on with from its frame, its stack and where it
was, as the scan is; it began again from the start. The room is asked by a step
(a shift, a rule of no symbols) and by a goto, the frame read once into values; a
stop stores only what is read of it, a refusal its token, which kept Nix's walk from
compiling at six times the base, the stores at the thousands of refusals each a merge.

Bin `accel PASSES refused` as above, before and after, cycles on a performance core
of 7 and instructions the least of 3:

| document | cycles jit walk refused | ins jit walk refused | cycles jit taken |
|---|---|---|---|
| `canada.json` | 11.93 to 3.49 | 28.35 to 20.98 | 5.52 |
| `citm_catalog.json` | 5.17 to 1.69 | 13.29 to 9.82 | 2.58 to 2.65 |
| `mesh.json` | 9.17 to 3.41 | 33.39 to 24.19 | 7.05 to 7.12 |
| `twitter.json` | 5.53 to 1.85 | 14.43 to 10.63 | 2.81 to 2.77 |
| nixpkgs, 34,168 files | 18.26 to 9.91 | 43.70 to 35.32 | 11.46 to 11.29 |

A refused walk is now under a parse taken. The walk alone, bin `accel PASSES jit`,
the compiled walk a byte: instructions fewer on every JSON document but
`numbers.json` (6.33 to 6.39), `twitter.json` 3.26 to 3.12, `canada.json` 7.11 to
6.95, nixpkgs 9.28 to 7.62; cycles 0.73 to 0.75 on `canada.json`, 0.37 to 0.40 on
`twitter.json`, 0.64 to 0.76 on `numbers.json`, 1.00 to 1.10 on `mesh.json`, the
worst, and nixpkgs 1.89 to 1.82; a few hundredths of a cycle a byte of a parse of
five and more. Compiled, Nix's scan and walk 274 ms to 242, its walk 929,288 bytes
to 783,556; JSON 12.3 ms to 12.7.

Tried and not kept: the room asked once as a state is come to, for all its next step
could want, compiled smallest (229 ms) but its walk 25% to 50% more cycles on JSON,
the tape's room read from the frame at each use; the frame read at its uses, fewer
spills and 17% more instructions on JSON; and the walk resumed by a table of states
with the state passed to it, the jump by table to a thousand blocks with arguments
costing Nix 0.9 s to compile, where it now jumps to where a state reads its token.

## Whitespace of comments, and a mode past the cap, compiled (2026-11-17, M4 Max, parso-plan-lab)

The Cranelift back end declined a lexer whose whitespace is an automaton (`ModeIr::gap`,
a comment or a space past ASCII) and one with a mode past the cap of merged states
(`Tables::Apart`, an automaton a token); the handle lexed such by the interpreter. Now
both are compiled. Whitespace is a unit of its own, its states blocks as a token's: a
byte that may begin it goes there before a token is asked, its longest match is
skipped and the next byte asked again, and where it has none the token is lexed from
where it began, as `LexIr::lex_str` does. A mode of tokens apart has each token's
automaton as blocks, run in turn from the token's start, the end each reaches kept by
a `select` and the later kind of two as long taken. What is still declined: a token or
whitespace of no bytes, which no lexer's checks let through, and more than 32,768
states in all. A throwaway lab bin, `CompiledScan::scan` a byte, instructions the least
of 7 and cycles on a performance core, interpreter and compiled: whitespace of spaces,
a no-break space, `/* */` and `//` comments, over a text of comments, names, numbers and
operators, 23.99 to 6.79 instructions and 3.58 to 1.21 cycles; a mode past the cap,
the five tokens of parso-core's `a_mode_past_the_cap_is_an_automaton_a_token`, 63.53 to
18.06 and 19.15 to 3.38. The lexers of the corpora, whose whitespace is a set of bytes,
are as they were, `accel PASSES jit` lex instructions level to the hundredth on JSON
and nixpkgs and within 0.04 on XML; compile times level.
