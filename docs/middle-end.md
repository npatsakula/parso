# The middle-end — design note

> **As the code stands (November 2026).** The raw alphabet below was
> expected to need MessagePack's reserved `0xC1` as its free separator.
> The byte lexer that was built has no separator: its tokens are a prefix
> code, checked at construction, and `0xC1` simply starts no token. See
> docs/counted.md. The `TokSource` trait below is gone too: JSON's and
XML's readers stand on `parso_core::read::Batch`, one lexed input under
the cursor every format has; see docs/reader.md. And the arm emitter is
gone: since November 2026 `lexer!` prints a scanner from the lexer's IR,
its merged automaton a state a block (`parso-macros/src/ir_arms.rs`,
docs/runtime.md), and reads a delimited token's `ESCAPE_NEEDLES` off the
same IR, the needles of the state its first byte leads to. The planner
below, `planner.rs`, is deleted with its golden tests, nothing reading
it; the shapes, `simd_bridge`, the mask source and the `simd` feature
went after it, a literal token's text being `Re::literal`.
What replaced the planner and the arms is docs/ir.md. The rest is as it
was written.

The scanner/detector redesign round (2026-10-30/31), replacing three
parallel scanner architectures and their hand-maintained semantic
copies with one analysis, one planner, one arm emitter. Anchored by
the plan's rungs; every rung landed green with the differentials as
the acceptance bar.

## The division of labor: recognizers propose, the DFA disposes

The malady this round cured was not recognition-by-spelling (the `Re`
tree is more informative than any determinized table) — it was
**unchecked recognition**: shape recognizers whose soundness lived in
prose, gating emission directly. Now:

- `shape`'s recognizers (literal/run/delimited/staged/family) are
  **proposers** — they stay, spelling and all.
- `facts` (parso-core/src/facts.rs) is the canonical analysis: per-token
  byte DFAs (the same compilation `compile_bytes` performs), the merged
  product, **exact productive firsts** (the start row filtered by
  acceptance-reachability — the same live-row computation the error
  paths report), and per-token run detection through the one run
  concept (`detect_run` over the token's own rows).
- `planner` (planner.rs) is the single entry: `plan(regexes, ws, mode)`
  over the syntactic view, `plan_verified(lexer, …)` with exact firsts
  from facts — the route the macro takes, with a syntactic fallback
  for state-cap overflow. `PARSO_DUMP=plan` prints the decisions;
  golden tests pin the rendering byte-for-byte (json/xml/sql), and a
  fourth test pins the two routes **equal** over the real grammars —
  the no-move gate, made structural.
- **D5** (tests/d5.rs): every planned arm's reference walk
  (`shape::scan_arm`) must equal its token's own language matcher
  (`Re::longest_prefix`, byte-normalized) over proptest inputs and the
  trap corpus. This is what turned the prose into a test — and it paid
  for itself on its first run:
  1. `Run::table()` initialized all 256 entries to `high_continues` —
     every low byte "continued" a negated class. Invisible to every
     emitted-code differential because the emitted tables are built
     correctly; the buggy table fed only reference walks.
  2. `scan_delimited` lacked the `esc₀ == close₀` EOF backtrack the
     emitted arm has — a greedy `''` escape ate the close and the
     reference said `None` where the language says the shorter token.
  3. The old sql unit test had pinned bug (2) as the expected answer.

## The emission: one algorithm, one emitter

R2 moved every walk emitter into `parso-macros/src/arms.rs`; `lib.rs`
holds thin loops over the planner output. The acceptance bar was the
dump oracle: **raw** `PARSO_DUMP` output byte-identical before/after
for xml, json, the eight macros.rs grammars, grammar.rs, and the dsl
bench suite (whitespace-normalized token equality is necessary, not
sufficient). Deliberately left un-unified: the two run heads (inline
`matches!` vs baked `[bool;256]` class table — different algorithms,
the planner owns the choice), the merged-fallback run SWAR, and the
`k{kind}` table dedup (the tags name the tables; naming is pinned by
byte-identity).

`structural` carries its kinds with its spans (struct-of-arrays: the
span pairs stay eight bytes, `kinds` one byte per token — the gate's
254-token cap makes `u8` exact). `kind_at`, `STRUCTURAL_KIND`, and the
family trie re-walk with its duplicate DFA tables are deleted; the
acceptance differential **strengthened**: kinds ≡ `lex`'s kinds at
every span, not a second walker agreeing with itself. The kinds vec
reserves full input length — the spans heuristic (`len/3`) reallocs
mid-scan on token-dense grammars (json: a token every ~1.6 bytes paid
+9.4% until the exact reserve).

## The pull emission: one plan, two tails (rung (b), 2026-11-01)

`lexer!` emits a one-token pull form from the SAME plan the batch
emission walks — a `Tail::{Batch, Pull}` seam through the three
token-completion sites (group tail, merged-tables tail, OnceLock
tail; the only `'outer` couplings were two `continue` sites, both
becoming `return`s). Per grammar: `__parso_scan_at` (dispatch + group
arms + fallback, one token returned), `next_token` (inline ws skip +
the core — the direct-cursor API), and the emitted
`Scanner::scan_one` IS the compiled core, with the engine's own
`LexError` riding the trait (`Result<(u8, usize), LexError>`). The
batch emission stayed byte-identical through the parameterization
(dump diff empty across all 20 workspace grammars) and the additive
step removed exactly the 20 old table-walk `scan_one` bodies. The
expansion-time analysis consolidated first (one `TokenFacts` feeds
both plans, the fallback tables, and `FIRST_KIND` — the grammar
compiles once at expansion, ~25% faster touch-rebuilds). The
differential: `pull_matches_lex_*` over the macro grammars plus a
deliberately tier-2 `Big` grammar (the OnceLock pull tail was dead in
the whole tree), full `LexError` equality. Structural mode stays
batch-only by recorded decision — the lex plan is total via fallback,
the structural arms have no completion seam worth parameterizing.

## Engines: byte is the execution tier

The char-level DFA engines (per-token lockstep, merged char product,
the DFA ws walk) are deleted — no consumer existed (the facades lex
through `ByteLexer` or emitted modules), and `Lexer::new` had been
paying char-DFA compilation at every construct for engines nobody
scanned with (xml construct 6.04 → 5.46 ms). Matching on the char
side is Brzozowski derivatives — the oracle that was always there;
`new_reference` survives as the suites' pinned constructor. One merged
builder remains (the byte one). D1 (char-vs-byte) collapsed to
reference-vs-byte exactly as planned.

The **raw alphabet** (`Re<u8>`): symbols are bytes, no UTF-8 decoder,
high bytes ordinary citizens — `compile_raw_dfa` is the DFA verbatim,
`Lexer<u8>::compile_bytes` compiles, `ByteLexer::lex_bytes` scans, and
the six construction checks apply unchanged (Probe for u8 already
existed; MessagePack's reserved `0xC1` is exactly the free separator
byte they demand — now proven by the check-5 pin). The structural
gate stays char-only until msgpack forces the raw-aware spelling.

## The calibration bar (regex-automata, bench-only dev-dep)

The same 13 XML token languages hand-translated to regex-automata
patterns (longest-first order = maximal munch under disjointness),
span-parity asserted against the emitted scanner before any number
was trusted:

| engine | throughput | vs our emitted lex (1.09 GiB/s) |
|---|---|---|
| `dfa::regex` dense, anchored per token | 278–324 MiB/s | 3.5–4.1× slower |
| `hybrid` lazy, anchored | 310–319 MiB/s | 3.5–3.6× slower |
| dense, unanchored next-token | 123 MiB/s | 9.2× slower |

The unanchored configuration — the only one where a prefilter layer
could engage — was the *slowest*: unanchored searches restart the DFA
at every byte, and this token set has no common literal to prefilter.
Word's 11 exits admit no DFA acceleration on their side either — the
needle-cap lesson is symmetric. Engine adoption is closed with
receipts; the SIMD budget stands.

## The SIMD ladder (R7): landed, gated, parked off by default

The calibration's verdict points the lever: the headroom is the
negated-class run (the per-byte `matches!` walk), and the technique is
the Teddy-8 nibble-bitmask shape, not a generic engine. Plan: an
optional `simd` feature (`dep:fearless_simd`, v1.0: stable, safe,
Rust ≥ 1.89, workspace at 1.99) with a kernel for run walks and
multi-needle body skips; selection via a `pub const SIMD: bool =
cfg!(feature = "simd")` on parso-core that emitted code branches on
(features of dependencies are invisible to proc macros; a runtime
const folds). Landed as the pre-registered gates demanded, and the gates decided:

- **Microbench (idle machine)**: the compare-OR kernel reads
  **15.2 GiB/s against the table walk's 4.0** on the ideal single-run
  input — 3.8×, far past the 25% bar. The autovec candidate
  (`chunks_exact` + `contains` per exit) parked itself at
  1.44 GiB/s, 2.8× *slower* than the scalar table — the needle-cap
  lesson's receipt, as predicted.
- **The real document fails the 8% bar**: xml lex-emitted −1.8%
  (p = 0.00, a small real win), structural within noise, events
  neutral against its own drifting control. The mechanism is the runs
  anti-result at a new scale: real-document words are 5–8 bytes —
  shorter than one vector chunk — so the kernel never engages its
  vector path and pays a 10-needle linear tail where the table walk
  paid one load. **No compile-time signal separates short-run from
  long-run grammars** now has two receipts.
- **Verdict**: the `simd` feature exists, works (all differentials
  green with the kernel live), and stays OFF by default; emission
  without it is byte-identical (dump-verified). Enable it for
  long-run grammars — logs, base64, minified identifiers. The level
  is detected once (a `OnceLock` — `Level::new()` is a cpuid query
  and the call shape is once per token).

## Anti-results recorded this round (BENCHMARKS.md has the numbers)

- The shared `#[inline] fn skip_ws` — **+23.4%** on xml lex on an idle
  machine: the hot loop's codegen is layout-sensitive enough that a
  one-match extraction costs. Two earlier contaminated A/Bs (run
  against a concurrently benching session) are recorded as garbage;
  only the idle pairs counted.
- The `len/3` capacity heuristic for kinds on token-dense grammars
  (fixed by exact reserve, not by removing the kinds).
- The pre-sizing lesson generalizes: measure every "obvious" cleanup
  on this codebase; the hot paths punish even trivial refactors.


## The scanner↔parser bridge (C1 closure, 2026-11-02)

The two derived artifacts — the scanner (kinds, u8) and the grammar
(terminals, `Sym::Exact`/`Payload`) — were bridged by HAND: six
copies of the kind↔terminal↔spelling fact, one ending in
`_ => Tok::Exact('n')` (a lexer-grown kind would parse as null),
and the bench's copy had already drifted (`"str"/"num"` vs the
grammar's `"Str"/"Num"` — it silently parsed nothing). The bridge
cannot be INFERRED (kinds are bare indices; terminal chars are free
vocabulary — `'t'` for the `true` rule), so it is DECLARED once and
PROVED:

- **DSL**: `terminal '<char>' = <Variant>;` in `grammar!` — the
  exact-terminal side (payloads always linked via marker types);
  presence-gated discipline (zero declarations keep the old
  linkage — formats migrate by adding declarations and inheriting
  the checks).
- **Three proof layers**: macro-time is syntactic (declarations vs
  used vocabulary, distinctness, dead vocabulary); host-compile
  time is existence (marker types + the named `K_*` ABI from
  `lexer!`); runtime is values — `compat::Bridge::new` proves the
  bijection (count + distinct + in-range ⇒ permutation — the check
  the catch-all arms silently defeated) and derives the print
  spellings from the rules themselves (`shape::literal`; an exact
  terminal over a non-literal rule errors — the section law cannot
  drift through a hand spelling table).
- **The grammar path** (`JsonGrammar::new`) runs the proof at every handle
  construction; `map_tokens` and the reference printer read the
  proved data. All six hand copies are gone; the plan fixture
  became a checked mirror and its first run caught the goldens
  gating a grammar that was never the scanner's (structural
  declined vs planned — the golden now pins the real plan).

**Semantic actions in `grammar!` are a recorded non-goal** (the
lalrpop question, 2026-11-02): actions are one-way — the `Ast` is
the two-way proof object (`print(parse(s))` is pinned byte-equal to
every writer off the same tree). The action tier already exists as
the derives, the *checked* version: a declarative shape lowered to
a walk with a derived write-inverse and acceptance gates, where a
lalrpop action is unchecked code that would bypass every gate. And
performance runs the other way — the fast tiers skip the tree
entirely (the register-protocol walks); actions would upgrade the
oracle tier, which is the slowest path in the stack.

Out of scope, recorded for the next rungs: C2 (lexical totality —
`L(G) ∩ ¬dom(S) = ∅` over the product CFG + `language_is_empty`),
C3 (adjacency round-trip — the maximal-munch proof over the LR
terminal graph × merged automaton; a wrong-but-existing pairing
like `terminal 't' = False` is C2/C3 land), the ReadJson derive's
baked kind literals (behavior-neutral const swap), and parso-xml's
migration (same four hand copies there).

## The source protocol to core (2026-11-02)

The pull protocol — `next_tok` → 12-byte `Tok`, `TK_END` + sticky
error, the register contract — moved from parso-json to
`parso_core::source`, with the ONE error touchpoint (`take_sticky`)
as a type parameter: json binds it as a local alias trait
blanket-implemented over `TokSource<'i, Error>` (`type` aliases cannot
serve in bound/impl position — e0404, the plan's named fallback), xml
binds its own at the same trait. The generic sources followed:
`ScanSource<Sc>` (the fused cursor's core — ws skip, one `scan_one`
per pull) ungated, `MaskSource<Sc>` (the lazy mask tier) under `simd`,
each format contributing only a binding: the facts cache, the error
mapping at the sticky boundary, the maintained path. The receipt for
the move: `mask-tokens` **−19.1%** — the json binding had been reading
its `OnceLock<Option<BridgeFacts>>` on EVERY pull; the core stores the
`&'static` facts it was built with. `fused-native` −6.1%, nothing
regressed.

The mask license became DATA — and the data had been unsound:
`quote_pairs` took `d.open[0]` whatever the opener's length (xml's
Comment/Cdata/PI would all register `<` as a quote byte) and never
looked at the body. `mask_pairs()` now licenses a delimited token iff
the span the masks would draw IS the span the DFA draws: single-byte
same-byte open/close, a real escape mark (the kernel's `0`
none-sentinel forbids escapeless pairs), the PLAIN body with needles
exactly `{quote, escape}` (every other byte munches — xml's AttrDq
also excludes `<`, `>`, `&`, so a mask span would cross bytes the
scanner rejects AT SCAN, unseen by any read path), and quote-byte
exclusivity (no maximal-munch competitor). Seven license tests pin the
acceptance and the rejections. Consequence, by proof not hope: xml
holds NO license — its mask tier is honestly degenerate (the
pure-structural marks `=`/`>` over the compiled core).

xml gained the token tier the protocol exists for: `EventCursor`
walks any `TokSource` instead of owning a batch producer — `peek`/
`consume` over a pushback buffer replaced the two lookahead sites
(the `text_run` verbatim probe's peeked-but-unconsumed violations
become the build loop's first pull), `BatchSource` keeps the receipts'
winner as the default, `new_scan` exposes the early-exit tier (a
batch lexes the whole document even when the consumer stops at the
first match; pulls stop when the walk stops), and the token-tier
differential races every source against the emitted scanner itself —
kinds, spans, verdicts — over DOCS + TRAPS + the deser-xml fixtures.
The events receipt, landed after the idle re-runs: the walk pays
+14.5% (diag's per-phase decomposition — lex flat, ≈4 cycles/token,
cursor-state codegen; two raw fast-path shapes did not recover it,
re-specializing the batch walk was declined — BENCHMARKS.md has the
numbers and the criterion-vs-diag disagreement).

Recorded non-goals: the streaming tier keeps `scan_step` (window
carry is orthogonal to the source trait), and `PathFrames` stays
json-side (xml's errors carry offsets, not paths; a format that wants
maintained paths moves it with a consumer).

## Emitted-and-hoped → proved: vocabulary + one engine (2026-11-03)

Two seams closed after `Scanner`/`TokSource`:

- **The vocabulary, typed.** `grammar!` emits `Node`/`Prod` enums
  (node and nonterminal namespaces coincide — every row's node IS its
  nt); the runtime was already generic, the macro now instantiates
  with types. The renamed production that would have SILENTLY
  disabled xml's end-tag check (checks.rs's string matches fell into
  a recursing catch-all) is now a compile error. `Pn` (payload
  names) stays `&'static str` — that seam was already the markers' +
  the bridge's; core's string instantiation stays the floor for
  hand-built grammars. The vocabulary mirrors compare through a
  Display projection (sorted — the typed `Ord` is declaration order
  where strings sort alphabetically). Declined, named: lalrpop-style
  typed terminals (the asymptote — retyping `Pn` buys no new proof).
- **One engine in the handles.** The stateless-resumability of
  `scan_step` (`NeedInput { carry_from }` + re-scan — maximal munch
  is a pure function of (bytes, start)) let streaming move OFF the
  handle: `lexer!` emits `stepper()`, the runtime engine behind a
  OnceLock built on first streaming use, and `StreamEvents`/
  `ReaderEvents` lost their lifetime parameters (the cursor owns its
  whole state). The handles dropped `byte_lexer` — receipts:
  **construct json −98.5% (1.53 ms → 22 µs), xml −98.8% (3.48 ms →
  42 µs)** — the byte-DFA compile was the entire construct cost,
  proven by removal. Declined, named: a const-backed stepper over
  the baked `__PARSO_M_*` tables — `scan_step`'s exact expected-set
  errors need the per-token tables the emission doesn't carry, and a
  second walker to serve consts would be a twin. (2026-11-16: there is
  no `stepper()` now. A lexer's expansion has `IR`, its
  `parso::ir::LexIr` as a constant, and streaming is `IR.scan_step`,
  the errors the whole input's; `lexer()` builds its lexer on the
  call, behind no lock, and a handle is proved against `LITERALS`.)
  Also declined: the
  escape-spec seam (pinned twice already — machinery, not proof).
