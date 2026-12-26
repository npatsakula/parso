# The IR

What a lexer and a grammar mean, as data, and what every way of running
them reads. For someone changing a back end or adding one. What it costs
is in BENCHMARKS.md.

```
  lexer! / grammar! / parser!          text::parser, Handle::extend
              │                                    │
              └──────────── the six checks, LR(1) ─┘
                               │
              ┌────────────────┴────────────────┐
              ▼                                 ▼
   LexIr  (parso_core::ir)            ParseIr  (parso_core::ir_walk)
   a mode: its automaton's rows,      the LR tables in cells of a word,
   a way for some states, whitespace  a rule of one symbol folded into
   as a set or an automaton           the shift or goto before it
              │                                 │
     ┌────────┼──────────┐            ┌─────────┼──────────┐
     ▼        ▼          ▼            ▼         ▼          ▼
  emitted  interpreter  Cranelift   emitted  interpreter  Cranelift
  ir_arms  LexIr::lex_  jit-        lr_arms  ParseIr::    jit-
  .rs      str          cranelift   .rs      walk         cranelift
     └────────┴──────────┴────────────┴─────────┴──────────┘
                               │
            refused: the IR and the tables say why, cold
```

## `LexIr`

Made only of a lexer that was built, so held to the six construction
checks: `LexIr::of_text`, `of_raw`, `of_modes`. A mode past the cap of
merged states still has one; `NoIr::States` is for a token's own
automaton past what a table numbers.

A mode (`ModeIr`) is:

- its tokens as automata, `Tables::Merged`, one automaton of them all,
  or past the cap `Tables::Apart`, each token's own, the longest token
  of them the mode's and the later of two equal;
- its whitespace, a set of bytes (`whitespace()`), or where it is a
  comment or a space past ASCII an automaton of one kind (`gap()`),
  never both; a counted lexer's headers have none;
- `first_kind`, so a mode's kinds are flat across the lexer when modes do
  not share tokens; or `kind_map` (`flat_kind`/`local_kind`) when modes
  share token kinds;
- what is printed between two tokens, for `LexIr::print`.

`LexIr::then_in(mode, kind)` says what a flat kind does to the stack of
modes in `mode`: stay, push, pop, go to (falling back to `LexIr::then`
when `ModeIr::then` is empty on non-shared lexers). Calling `LexIr::then`
directly is only valid when modes do not share token kinds.

An `Automaton` is trimmed, state 0 dead, its rows `[state * 256 + byte]`
of `u16`. States are numbered so one compare sorts them: plain states,
walked a byte a step; then states with a `Way`; then final states,
which accept and lead nowhere, so a token ends there with no byte read
after it. A way is how a state is passed without its row: `Needles`, a
string's body until one of up to three bytes; `Loop`, a set of bytes;
`Range`, a number's digits.

One rule runs every mode: from the start, remember the last state that
accepted, and where no state follows give that token, or say the lexer
is stuck there. Longest match, a keyword that is a name's prefix and a
token that ends early are that rule.

`LexIr::verify` holds each way to its own state's row, each final state
to accepting and leading nowhere, every table to its size, every kind
to a mode and every push to a mode that exists. Every rule is local to
one row. An IR the constructors give passes; `verify` is for one made
another way, and a back end may hold an IR to it before compiling.

A macro's expansion has the IR as a constant, `pub static IR: LexIr`
beside `DSL`, written out by `LexIr::bake` over `ir::baked`. The macro
verified it as it expanded; it is not checked again when a program
starts, and nothing is built then.

A counted byte lexer's headers are an IR too, `CountedLexer::headers_ir`
and `top_ir`, of one mode, raw, with no whitespace. The frames around
them, a count of bytes or items and an extent, stay `CountedLexer`'s
(docs/counted.md).

## `ParseIr`

`ParseIr::of(&lr)` takes the LR(1) tables. A row is a power of two wide;
a cell (`ParseIr::cell`) says a whole step: `Refuse`, `Shift(Landing)`,
`Reduce { rule, len, nt }`, `Accept`. `ParseIr::goto` gives a `Landing`
too.

A `Landing` is the state a shift or a goto ends in and the rules
written on the way. If a state always reduces by the same one-symbol
rule, whatever the next token, the walk writes that rule and moves to the
goto target immediately, without looking at the token. That is the fold, and why a walk may write rules
before it has looked at the next token. On an accepted input the tape
is the tables' to the rule. On a refused one it has rules more, and is
the caller's to drop.

`ParseIr::verify` holds every state, rule and nonterminal a cell or a
landing names to the IR.

`ParseIr` is the one walk that parses. The tables, `Lr`, keep a walk of
their own, one loop with no fold: the reference every other walk is
held to (`Lr::parse` to a tree built as it goes, `parse_tape` and
`parse_cols` to a tape), and what the cold errors are said from. A
grammar whose tables are past what a cell has bits for has no
`ParseIr`, and `Handle::build` refuses it.

## `WalkIr`

`parso_core::walk_ir::WalkIr` lowers a grammar's `Lr` tables and predictive
`ParsePlan` into strongly connected components classified as `Acyclic`,
`TailLoop`, `CollectLoop`, `Cyclic`, or `LrSubwalk`. Non-cyclic components
run directly with typed locals or iterative loops, cyclic components use
explicit continuation frames with bounded chaining, and non-predictive
sub-components delegate to embedded `ParseIr` LR subwalks. `verify_walk_ir`
validates every shape, rank, SCC, and frame-slot bound in Verus;
`WalkIr::interp` runs it directly and the Cranelift back end compiles it via
`core/jit-cranelift/src/walk_ir.rs`.

## Back ends

`parso_core::ir_walk::Backend` is a way of running the IRs:

```rust
fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined>;
fn wants_walk_ir(&self) -> bool { false }
fn walk_structured(
    &self,
    walk_ir: &WalkIr,
    ir: &ParseIr,
    col_of: &[u32],
) -> Result<Arc<dyn CompiledWalk>, Declined> {
    let _ = walk_ir;
    self.walk(ir, col_of)
}
fn scan(&self, ir: &Arc<LexIr>, ignored: &[bool]) -> Result<Arc<dyn CompiledScan>, Declined>; // default: the interpreter's
```

- `CompiledScan::scan(input, kinds, spans)` appends the kinds and spans
  of the tokens the grammar sees, and gives how many modes the input
  ends inside and whether its last token was ignored, or the error
  `LexIr::lex_str` gives, said from where the scan stopped.
- `CompiledWalk::walk(kinds, tape)` appends the reductions, or the
  token refused, `kinds.len()` for the end.
- `CompiledWalk::stack(kinds)` is the stack of states once every token
  is taken with no end after them. `ir_walk::refused` says the error
  from it.

A handle is given a back end (`Handle::with_backend`) and
keeps what it makes. A back end that declines leaves the handle with
the interpreter, and `Handle::declined` says why, of the walk and of the scan.

| | lexer | walk | where |
|---|---|---|---|
| emitted Rust | `core/macros/src/ir_arms.rs` | `lr_arms.rs`, `semantics/walk.rs` | at compile time, every macro |
| interpreter | `LexIr::lex_str`, `scan_step`, `next_moded_span` | `ParseIr::walk`, `Interp`, `WalkIr::run` | everywhere, safe |
| Cranelift | `core/jit-cranelift/src/scan.rs` | `lib.rs`, `walk_ir.rs` | `aarch64`/`x86_64` Linux & macOS, the one crate with `unsafe` |

**Emitted.** A mode's automaton printed as Rust, a state a block: a
state one other leads to inside that one's arm, a state several lead to
a labelled place laid out so every jump is a `break` or a `continue`.
The first `CODED_STATES` (256) states of a mode are code; past them,
the walk goes on by `LexIr::resume` over `IR`. `#[plan(states = N)]`
lowers that budget, for tests. A lexer with `gap` whitespace or a mode
past the cap has no printed scanner and lexes by `IR`. Errors are
`LexIr::refusal`, cold. The walk is printed from `ParseIr`'s cells, a
state a `match` of the token, under `MAX_DIRECT_STATES`; past it, or
where a grammar says `tables;`, the IR is baked, `ParseIr::bake`, and
walked by `ParseIr::walk`. A counted lexer's headers: a table by first
byte where that settles each header; a table a byte for a prefix code
with no way in it; else printed as a text lexer's is.

**Interpreter.** The rule above over the rows, a way taken where a state
has one; the walk over the cells. It costs nothing to make.

**Cranelift.** One function of all of a lexer's modes, a state a block;
the walk a block a state, a shift a jump, a reduction a jump by the
state under it. The code is a leaf: no calls, no traps, a compare
before every load and store, so the tables are trusted for what is
parsed and never for what memory is touched. At a full buffer it stops,
says which, and is gone on with from its frame: the scan from the
token it stopped at, the walk from its stack, a step taking all its
room before it does any of it. `Cranelift::checked()` adds Cranelift's
verifier, guard words past each buffer and every result held to the
interpreter's.

## Errors

No back end builds an error on its hot path. The scan stops where no
token starts and the IR says why (`Tables::stuck`, behind `refusal`):
what any token could have gone on by there. The walk says which token
it refused; the walk is run again to the token before it, `stack` gives
its states, and the tables say what could have stood there, the state
the fold went on through put back as the tables have it. Every back end
gives the same error at the same byte, in the same words, as the
emitted parser.

## Streaming

`LexIr::scan_step(mode, chunk, base, pos, last)` gives one token, or
`NeedInput { carry_from }` where the automaton is alive at the end of a
chunk that is not the last. The automaton is trimmed, so no token is
waited for that cannot come, and an error is the whole input's. The
caller keeps the stack of modes by `then`. docs/streaming.md.

## Declined

- By the Cranelift back end: machines other than `aarch64`/`x86_64` Linux and macOS; a token
  or whitespace that may be no bytes, which no lexer of parso's checks
  lets through; more than 32,768 states in all, where the compile costs
  more than the lexing saves; a process of the hardened runtime, which
  wants `MAP_JIT`.
- By the emitted scanner: `gap` whitespace and a mode past the cap,
  lexed by `IR` instead.
- A counted lexer's frames are not compiled by Cranelift. A handle of
  one lexes by `CountedLexer`'s engine under any back end.

## Where to look

- `PARSO_DUMP=ir` prints a lexer's IR as the macro builds it, and
  `LexIr::dump` at run time. `PARSO_DUMP=1` prints what was emitted
  and a census of the printed states (`scanner:`, `headers:`).
  `PARSO_DUMP=explain` prints `parso::dsl::report`'s account.
- `PARSO_JIT_DUMP=<file>` lists what Cranelift compiled, with sizes.
- `tools/plan-lab/src/bin/accel.rs`: instructions a byte of each back
  end, the emitted scanner beside them; `accel N jit` the handles' parts
  alone, `accel N refused` what a refused input costs, `LAB_CYC=1`
  cycles on a performance core, `LAB_COMPILE=1` compile times.
- `python3 tools/plan-lab/ab.py BASE HEAD --bin typed|tree` screens a
  change to emitted code against its base.
- BENCHMARKS.md, "Parsers built at run time": the current figures; the
  measurements behind each part of the IR are in its git history.
