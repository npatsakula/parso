# Codegen revision — where the runtime cost is, and what to build

Review of the `parso-macros` approach against current techniques,
2026-11-04. Measured on an Apple M4 Max with rustc 1.99.1 (LLVM 23.1),
load average about 1.5–2. Everything here comes from throwaway probes,
not from shipped code, except the results below.

**The JIT figures are unverified (marked 2026-11-16).** Every row and
sentence about a JIT below comes from one hand-written AArch64 template
probe that was never in this repository and can't be re-run. Don't read
them as a result for or against one. The lines are kept as written and
tagged *[unverified]*. Since then a JIT has been built and measured,
`parso-jit-cranelift`, a back end of the IR for parsers built at run
time (docs/ir.md, docs/runtime.md, BENCHMARKS.md "A handle's walk
compiled by Cranelift" and "A handle's lexer compiled by Cranelift");
its figures replace these. The planner and arm emitter this note
reviews are gone too: the emitted code is printed from the IR.

## Outcome (implemented the same day; receipts in `BENCHMARKS.md`)

- **Done:** the link fix, random corpora, the scalar-gap fix, the
  direct-coded LR tier, the reduce tape and `Tree`, with `parso-xml`'s
  `parse_ast` on them.
- **Failed its gate, not integrated:** NEON through `fearless_simd` needs
  no `unsafe`, and with raw-pointer extraction it matches hand-written
  intrinsics (1.6–1.9× in two-pass). With safe extraction the best shapes
  reach 1.36× on dense and 1.45× on irregular JSON, under the 1.5× bar. A
  later safe edge flatten reaches 1.9–2.5× on irregular, random and shuffled
  input, and still fails on dense in original order (1.08–1.24×), so the cost
  was the per-token walk more than safety. On twitter, citm_catalog and canada
  it clears 1.5× only on pretty-printed citm_catalog and loses to scalar on
  canada, so it stays out.
- **Corrections to this review:** the 27% gap wasn't `unsafe`, it was
  `find_any_of`'s per-call dispatch. `become` stays out, since its numbers
  are unchecked-only and the repo forbids `unsafe`. The 1.7 ms estimate was
  optimistic: scan to tree is 2.2 ms with no typed values. A tree doesn't
  help callers who then box it, so JSON's `parse_ast` stays on `Lr::parse`.
  Every `grammar!` alternative names a production, so emitted grammars have
  no links; only the runtime `Grammar` does.
- **Added after this review:** `structural` single-byte literals share one
  match arm, after PMU counters showed branch misses are most of the cost of
  unpredictable order. Next scalar gap: digit loops in number tokens.
- **Scope of the direct tier:** LR(1) grammars with declared terminals,
  up to 2,048 states.

The rest of this document is the review as written.

## Verdict

The macro isn't the limit. A macro is only an emitter, and LLVM output
beat or matched my JIT in most comparisons below *[unverified]*. The limit is that
**only tokens have a middle-end.** Tokens go through
`facts → planner → arms`; grammars go through nothing. `grammar!` proves
the grammar, then emits rows that are rebuilt and interpreted at run
time, producing a boxed AST. On JSON that path costs about 10.7 ms against
0.72 ms for the scan, so the biggest cost sits where no codegen exists.

Order of work:

1. Fix the AST quadratic (lr.rs:469).
2. Add unpredictable corpora, because they change verdicts.
3. Build a parser middle-end: direct-coded LR plus a reduce tape.
4. Emit a NEON/AVX2 block classifier for lexers.
5. Offer `become` as an opt-in nightly tier.
6. Build a JIT only if runtime grammars become a product need, and then
   only for LR. *[unverified; superseded: runtime grammars are a product
   need, and the lexer is not ruled out]*

## Finding 1: a quadratic in `Lr::parse`

`parso-core/src/lr.rs:469` clones the whole subtree at every transparent
link rule (`only.clone()`). Periodic `a+a*a` hides it, because those
subtrees are tiny. Random parenthesized input exposes it:

| doc grammar, 40k random tokens | Mtok/s |
|---|---|
| today | 0.65 |
| `children.pop()` instead of the clone | 28.9 |

That is 44× from one line.

## Finding 2: the corpora flatter direct-coded branches

`doc()` is one 74-byte line repeated and `big_doc` has a fixed rhythm, so
the branch predictor can learn them. The JIT lexer below falls about 4×
between periodic and random input *[unverified]*. The cause is inferred from the shape of
the code; I didn't read PMU counters. Every earlier "closed" branch-avoidance
verdict in `BENCHMARKS.md` should be treated as measured on predictable
input only.

## Parser tiers

Each row produces the same reductions (checked against the table tier).
The tape is the reduction sequence: with the token array it encodes the
whole tree losslessly. Tiers take dense `u8` kinds, so tokenizing is
excluded. Only the AST tier builds a boxed tree, and it includes the
link fix.

| Mtok/s | json periodic | json random | doc periodic | doc random |
|---|---:|---:|---:|---:|
| `Lr::parse`, AST | 30 | 26 | 34 | 29 |
| table, tape (unchecked) | 98 | 95 | 91 | 83 |
| direct Rust, safe, tape | 481 | 264 | 801 | 416 |
| direct Rust, unchecked, tape | 650 | 306 | 1285 | 748 |
| `become` (nightly), unchecked, tape | 1273 | 400–475 | 1127 | 594–667 |
| JIT AArch64, tape *[unverified]* | 690–750 | 280 | 644–694 | 337–351 |
| direct unchecked + fold to SoA tree | 220 | 134 | 255 | 137 |

JIT compile took 20–64 µs (1–4 KB of code), excluding table construction
*[unverified]*.
The fold is a naive separate pass and hasn't been tuned.

Safe direct-coded Rust is about 2.8× the unchecked table on random JSON,
and about 10× the AST tier, though that AST tier also builds a tree. The
fair comparison is the SoA row: about 5× with a tree you can walk.

## Lexer tiers

MB/s, merged DFA, same spans and kinds. "+ sentinel" tiers read a padded
copy of the input and do no bounds checks.

| | bench periodic | bench random | strs periodic | strs random | nums periodic | nums random |
|---|---:|---:|---:|---:|---:|---:|
| emitted `lexer!` | 813 | **1025** | **3220** | **2241** | 922 | 953 |
| `ByteLexer` tables | 617 | 463–521 | 1443 | 617 | 718 | 538 |
| plain table + sentinel | 629 | 607–645 | 694 | 692 | 644 | 673 |
| direct Rust loop + sentinel | 674–691 | 484–491 | 1360 | 714 | 765 | 652 |
| `become` + sentinel | 1240–1417 | **1298–1308** | 2904 | 939 | 1649 | **991** |
| JIT AArch64 + sentinel *[unverified]* | **1620–1753** | 440 | 3295 | 709 | **1771** | 398 |

*[Unverified paragraph.]* On random input the JIT loses to today's emitted code in all three, and to
plain tables in two of three and roughly ties on strs. `become` uses the
same per-state shape and is 2.5–3× faster on bench and nums, so my template
is not a JIT's ceiling: LLVM lowers each `match` better than my compare
chains and jump tables. A better template could close that gap, but it would
only be catching up with `become`.

## NEON block classifier

Hand-written for JSON, in a shape a generator could emit: shufti tables
built by a const fn, 4 classes in 7 bits, exact on all 256 bytes.
Differentially tested on 539,296 documents with six injected bugs caught.
µs (GiB/s), fresh Vecs, real `scan_structural` in the same run:

| | dense 955 KB | irregular 865 KB | strings 455 KB |
|---|---:|---:|---:|
| parso `structural` | 698 (1.27) | 1098 (0.73) | 146 (2.91) |
| scalar control | 508 (1.75) | 888 (0.91) | 104 (4.07) |
| NEON two-pass, per-token walk | **317 (2.81)** | 510 (1.58) | 72 (5.90) |
| NEON two-pass, edge flatten | 365 (2.44) | **361 (2.23)** | 85 (5.02) |
| NEON windowed, per-token walk | 376 (2.36) | 571 (1.41) | **52.5 (8.08)** |

- This is the door `BENCHMARKS.md` closed: the 2–3× is real, and the earlier
  rejections were x86 scalar classify and per-token vector skip, neither of
  which tests this design.
- Classification plus parity is only 22% of the winning variant on dense
  input; extraction and validation are the rest.
- The scalar control already beats parso by 27%, so about 190 µs of the
  gap needs no SIMD. Why is unexplained and worth a look first.
- Not equivalent yet: errors carry an offset only, without `expected` and
  `found`. An anomaly rewinds to the last good token and hands the rest of
  the document to the scalar pass, so `01` or `1true` lose the fast path.
  Two-pass needs the whole document, so it can't stream as is. The probe
  uses `unsafe`.
- Why two-pass beats windowed on dense input is unexplained.

## Each idea, decided

| idea | verdict | why |
|---|---|---|
| Parser middle-end (direct-coded LR, tape) | **build first** | biggest measured gain; stable, safe Rust |
| SIMD classification | **build** (later rejected, see Outcome) | 2–3× on JSON lexing; needs a generator and a gate |
| Tail calls (`become`) | opt-in nightly feature | about 1.5–2× over unchecked direct on JSON LR (none on the doc grammar), up to 2.7× on DFA loops; RFC not accepted, unsafe in this form |
| Shift-DFA for small DFAs | probe next | published 4–5× over tables at ≤10 states, Zen 3 and not comparable; unmeasured here |
| Fusion | don't build; re-measure once | `fused-native` 2.04 ms vs batch 1.56 ms today, on a periodic doc. flap's 1.2–4.2× needs LL(1)-like grammars and starts from materialized OCaml tokens. A kind array is already one load |
| JIT, grammar known at build time *[unverified]* | **no** | no measured advantage; .NET's source generators report the same |
| JIT, runtime grammar, LR *[unverified]* | only on demand | 3× over the table, pays off near 13 KB of input (arithmetic), but tables stay as a fallback for iOS and wasm, and a codegen bug becomes memory corruption |
| JIT, runtime grammar, lexer *[unverified]* | no | loses to tables on unpredictable input with this template |
| PGO, BOLT | size once with `cargo-pgo` | the final build owns the flags, so a macro can't apply them |
| Parallel lexing, GPU | no | grammar restrictions; single documents rarely pay |

## Rungs

Each gets the usual same-session A/B, on periodic **and** random corpora.

1. **The link fix** (lr.rs:469), pinned by a nested-paren scaling test.
2. **Corpora.** Random bench, strs, nums and JSON documents in the benches,
   plus a working profiler route: `cpuprofiler` needs libprofiler, which
   isn't installed here, so `cargo bench` doesn't link without a stub.
3. **Why scalar parso loses 27%** to the control, before adding SIMD.
4. **Parser IR.** Move LR construction into `grammar!`'s expansion and
   render a plan like `PARSO_DUMP=plan`. Emit direct-coded states over dense
   kinds with a heap stack, in safe Rust. Gate: differential against
   `Lr::parse` on proptest grammars, and at least 1.5× on random JSON.
   `Grammar` and the forest stay as the reference tier.
5. **Reduce tape and a visitor.** Tape, tree view and typed fold, generated
   from the grammar. Gate: within reach of `ReadJson`'s 1.3–1.6 ms on the
   same document. Arithmetic from the numbers above suggests about 1.7 ms
   against 10.7 ms today (NEON scan, safe direct, fold), but that sum has not
   been run end to end and carries no typed values.
6. **Classifier emission.** Generalize the shufti table builder. The planner
   checks that boundaries are byte classes, with at most one quote/escape
   pair. Errors must keep `expected` and `found` via the existing cold path.
   Fall back to scalar otherwise.
7. **`become` tier** behind a nightly feature, counting indirect jumps in CI:
   CPython's tail-call gain turned out to be largely an LLVM 19 regression in
   its baseline. Pin the compiler when comparing.

## Caveats

- One machine. Nothing here is measured on x86, and predictor behaviour
  differs there.
- Probe builds use fat LTO; the repo's benches don't. Emitted `dsl/bench`
  ran 41.6 µs in the bench and about 55 µs in the probe, so compare only
  within a table.
- The tape tiers run no semantic actions, so real consumers give some back.
- The JIT is a naive hand-written template, without bounds checks beyond the
  sentinel. A padded copy of the input has a cost these numbers exclude.
- The random corpora are my own uniform generators, likely less predictable
  than real files. Real documents should fall between the two columns.
- Differences under about 10% are noise here (`become` on random JSON ran
  400–475).

## Sources

Direct-coded LR: [flap](https://arxiv.org/html/2304.05276v3),
[Menhir manual](https://gallium.inria.fr/~fpottier/menhir/manual.html).
Tail calls: [Haberman](https://blog.reverberate.org/2021/04/21/musttail-efficient-interpreters.html),
[CPython correction](https://blog.nelhage.com/post/cpython-tail-call/),
[Rust tracking issue](https://github.com/rust-lang/rust/issues/112788).
SIMD: [Lemire, HTML scanning](https://onlinelibrary.wiley.com/doi/full/10.1002/spe.3420),
[simdzone](https://onlinelibrary.wiley.com/doi/full/10.1002/spe.3396),
[simdlex](https://docs.rs/crate/simdlex/latest/source/README.md),
[shift DFA](https://gist.github.com/pervognsen/218ea17743e1442e59bb60d29b1aa725).
JIT: [.NET source generators](https://devblogs.microsoft.com/dotnet/regular-expression-improvements-in-dotnet-7/),
[regex#325](https://github.com/rust-lang/regex/issues/325),
[V8 tier-up](https://v8.dev/blog/regexp-tier-up),
[copy-and-patch](https://arxiv.org/abs/2011.13127).
