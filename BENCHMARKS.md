# parso benchmarks — settled record

Quiet machine (load < 1), `--sample-size 50`, criterion, mimalloc.
Commands: `cargo bench --bench lex`, `--bench parse`,
`--bench dsl --features macros`, `--bench json --features serde`.
Recorded 2026-10-29. Numbers are ±3% unless noted; treat any rerun
with bounds >5% off the mean as machine noise and discard it.

## Lexer (`lex`, 60 KB doc, 15 token regexes)

| engine | throughput |
|---|---|
| `lexer!` delimited strings (`dsl/strs/emitted`) | **4.06 GiB/s** |
| `lexer!` emitted codegen (`dsl/emitted`) | **991 MiB/s** |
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
| typed parse | 4.08 ms / **223 MiB/s** | 1.76 ms / 510 MiB/s | **2.3×** |
| typed to_string | 1.55 ms / **~600 MiB/s** | 0.81 ms / 1.10 GiB/s | **1.85×** |
| `Value` parse | 5.69 ms / 160 MiB/s | 3.38 ms / 270 MiB/s | 1.68× |
| small doc | 353 ns | ~220 ns | 1.6× |

`Value` adds ~+5 ms over typed for both engines (BTreeMap-per-object
tree) — benchmarking through `Value` mostly benchmarks `Value`.

## Where the gaps live (profiled, perf)

- **Parse 2.3×**: ~1.8 ms lexer interpretation tax (tables vs compiled
  dispatch — the `lexer!` codegen closes it where grammars are known at
  compile time) + ~0.6 ms walk dispatch. String allocation for the
  target (~1.7 ms) is shared floor; `&'de str` fields parse zero-copy.
- **Serialize 1.85×**: fmt formatting vs hand-rolled emission.
- Structural cure for both: the proc-macro front end, specializing
  grammars the way serde_json's authors specialized JSON by hand.

## Negative results worth remembering

| experiment | measured | verdict |
|---|---|---|
| staged number emission (code) | 508 vs 640 MiB/s tables | gated out of planning: the automaton's compact walk beats branchy trial-and-commit on the short runs numbers are made of; recognition + reference scan kept dormant for a smarter emission (SWAR contiguous-range runs) |
| number-heavy grammars through `lexer!` | 505 emitted vs 686 pure tables | known gap: numbers pay the per-token fallback; mixed grammars unaffected (identifiers/strings dominate and emit) |

| experiment | measured | verdict |
|---|---|---|
| arena AST | — | avoided: streaming removed its materialization case, depth limits cover drop safety |
| lazy span cursor | 4.0 → 5.9 ms | reverted: batched scanning beats interleaved |
| exact size hints | +8% slower | reverted: geometric Vec growth already amortizes |
| packed accept-in-transition | −11% / −40% | reverted: mask on the load→address critical path |
| runtime group interpreter | 515 → 235 MiB/s | reverted: in front of SWAR |
