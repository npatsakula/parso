---
name: parso-format
description: Implement a format facade (XML, MessagePack, …) on the parso engine — token design under the six construction checks, the lexer!/grammar! DSLs, streaming walkers, differential testing discipline, svod-style commits. Use when adding or changing a `parso-<format>` workspace crate.
---

# Building a format on parso

Read the nearer reference first: `parso-xml` for a text format
(`grammar.rs` the tokens in modes and the rules, `syntax.rs` and
`events.rs` the event walk, `typed.rs` `ReadXml`), `parso-msgpack` for a
binary one (`grammar.rs` one `parser!`, `reader.rs` the format's words
over the emitted `Reader`, `read.rs`/`write.rs` the std types). Docs:
`docs/dsl.md` (`lexer!`, `grammar!`, `parser!`, modes, byte lexers),
`docs/derive.md` (every `#[parso]` attribute), `docs/readers.md`
(`skip`, `choose`, `steps`, `ast`, lossless, the `Reader`),
`docs/counted.md`, `docs/streaming.md`, `docs/errors.md`, `docs/ir.md`,
`docs/runtime.md`; `BENCHMARKS.md` for measuring.

**The traits are not the format's.** A type is read and written by
`parso_core::format::{Read<'i, F>, Write<F>}`, `F` the format's marker,
a unit struct named as the derives are (`Json`, `Msgpack`, `Cbor`,
`Bson`, `Toml`, `Der`, `Proto`). Its `impl Format` gives the cursor
(`type Reader<'i>`), what is written into (`type Writer`), what a write
is refused with (`type WriteError`, `Infallible` where every value can
be written) and the default `LIMITS`; a read is refused with
`parso::Error`. The format crate `pub use`s `Format`, `Read` and
`Write`; `Box`, `&T` and `Cow` are core's for every format. What a
format has beside them is a trait of its own over `Read` (DER's
`At<'i>: Read<'i, Der>`, protobuf's `Merge<'i>`), never a method added
to the shared one. In a hand-written impl, call a std type's read as
`<f64 as Read<'_, Json>>::read(cur)` or `cur.value::<f64>()`:
`f64::read(cur)` is ambiguous once two formats are linked. XML stays
apart, `ReadXml`, a head and a body over any event source.

A format's crates live under `parsers/<format>/`: the format crate
`parso-<format>` in `parser/`, a `README.md` beside it. Its derives
are a proc-macro crate in `derive/`, `parso-<format>-derive`
(MessagePack's, CBOR's, BSON's and TOML's are the one `parso-keyed-derive`
in `core/keyed-derive`, shared by the four), re-exported by the format
crate. `parso-macros` has `lexer!`, `grammar!` and `parser!` and nothing
of any format. A derive crate uses the library `parso-derive`: `model`
for fields, variants and attributes, `names` for `rename_all`, `emit`
and `fields` for the emission a format's derive and the keyed family
share, `untagged` for the untagged order check, `with_stand_in` so a
refused derive is one error. It emits absolute paths into its format
crate, `<T as ::parso_json::Read<'i, ::parso_json::Json>>::read(cur)`.

## Work in this order

Land in layers, each green (a walker hides DSL errors behind its own):

1. **Tokens alone**: the `lexer!` block until the six checks pass, and
   the emitted-vs-runtime differential, before any consumer code.
2. **Walker or reader** (and DOM, and an example binary).
3. **grammar!** and the post-parse context checks.
4. **Verdict parity** last, when every path is stable.

## Architecture

A format crate depends on **`parso-core` and `parso-macros` directly,
never the facade `parso`** (cycles; inside the workspace the macros'
runtime paths resolve to `parso-core`). Emitted code names every
runtime module by one hidden path, `#runtime::__private::<module>`, so a
module emitted code needs goes in core's `__private` list, not the
facade's exports. The facade re-exports a format under a feature (`pub
use parso_json as json;` behind `json = ["dep:parso-json", "macros"]`).

Nothing is built at run time: the macros check and emit everything as
the crate compiles. A handle such as `parso_xml::Xml` is a `const fn
new()` holding options (a nesting limit); the free functions
(`parso_xml::events(input)`) are the handle with its defaults. A grammar
run as a parser at run time (`grammar::XmlGrammar::new()`) is the
reference the walks are held to in tests.

1. **Tokens**: `lexer! { pub XmlLex { … } }` emits `pub mod xmllex`
   (the lexer's name lowercased; `XmlLex` or `JsonToken` leaves
   `XmlTok` free for a payload enum of your own). It has
   `structural(&str)`, returning `Structural { spans, kinds }` (byte
   spans, one kind byte a token) or a `LexError`, and `lex`, the same
   pass; a lexer with modes has `structural` and `structural_open`,
   refused with a `ModedLexError`. Beside them: `K_*` kind constants,
   `DSL` (the description as text), `IR` (the lexer's
   `parso::ir::LexIr`, verified at expansion, built at no start-up),
   `LITERALS` and `lexer()` (the reference lexer, built on the call).
   **Declaration order is ABI**: walkers match kinds against `K_*`; add
   tokens at the end and let the differential catch drift.

   The scanner is each mode's automaton printed as code, a state a
   block (`core/macros/src/ir_arms.rs`), the same for every token
   form. Past `CODED_STATES` (256) the rest is walked by the IR's
   tables; a lexer whose whitespace is past ASCII, or a mode past the
   cap of merged states, lexes by `IR`. `#[plan(states = N)]` before a
   lexer is the only override, for tests and measurement.
   `PARSO_DUMP=1` prints what was emitted and `scanner: …` (`headers:
   …` for a byte lexer), `PARSO_DUMP=ir` the IR, `PARSO_DUMP=explain`
   the cost report.
2. **Grammar**: `grammar!` gives `grammar()` and `START`;
   `compile(&START)` gives LR(1) tables, or the forest engine for an
   unambiguous grammar past LR(1).
3. **Streaming walker**: a pull walk over `IR.next_span(&input, &mut
   pos)` (or `IR.scan_step` for chunks) with its own stack, asking the
   grammar's `choose_*`/`steps` what each token begins (parso-xml
   `syntax.rs`).

**Errors**: one type, `parso_core::error::Error` (`parso::Error`),
re-exported with `Context, ErrorKind, Expected, Found, LineCol, Open,
Result, Segment`. An error is data: each `ErrorKind` holds its evidence
and `Display` is computed from it; only `Custom` has free text. Give
each refusal its kind: `Error::syntax(at, expected, found)` for bytes
not in the format, `Error::unexpected(at, names, found)` for a grammar's
refusal, `Error::unclosed(end, what, Some(opener))`, `Error::mismatch`
for a value of another kind, `Error::range(at, value, "u8")`,
`Error::missing`, `Error::duplicate`, `Error::unknown_among(at, what,
name, &names)` (it finds the nearest name), `Error::limit(at, "nesting",
max)`; `Error::custom` for a hand-written read only. Wrap a field's or
an item's read in `.map_err(|e| e.in_field("name"))` / `.in_index(i)`.
Lex failures go through `parso_core::syntax::Lexing::into_syntax`,
which keeps the expected byte set and the found byte as data. Every
crate is `#![forbid(unsafe_code)]` with no runtime dependencies (serde
only for JSON's serde support).

## Token design under the six checks

`Lexer::new` (`core/core/src/lex.rs`, `Lexer::check`) runs six
decidable checks and **refuses construction** on failure: a token set
that can't round-trip print∘lex cannot be built. In `lexer!` they run at
compile time. The `LexCtorError` variants, in the order they are tried
(pin rejections by it):

1. `Nullable`: nothing matches ε.
2. `OverlappingTokens`: tokens are pairwise disjoint, so the longest
   match is unique.
3. `TokenWhitespaceOverlap`: no token may *start* with whitespace.
   `Text = [^<]+` dies here, before check 5; text with whitespace only
   inside is what check 5 rejects. Pin both.
4. `WhitespaceIsNotSeparator`: whitespace matches the one separator.
5. `AdjacentTokensConflict`: `short·sep·Σ* ∩ long = ∅` for every pair.
   The *text trap*: a token whose language continues after a separator
   cannot exist (`"ab" + " "` is a prefix of `"ab c"`). In a mode with
   whitespace, text tokens exclude it and the consumer rejoins words;
   text that keeps its bytes goes in a raw mode (no `ws` line), as
   XML's `content` mode (`Text = [^'<' '&']+`). A separator inside a
   delimited token passes when its open bytes are unique (comment,
   CDATA and PI bodies hold spaces).
6. `WhitespaceTooLong`: whitespace is the separator and nothing longer.

**Modes**, for what one token set can't follow (nesting, interpolation,
text that keeps its whitespace): `mode x { … }`, `=> push x`, `=> pop`,
`=> goto x`. The checks run per mode, then adjacency across
transitions, refused with a `ModedCtorError`; every mode is printed as
code. **Context-dependent lexemes** (same chars, different role) are one
token placed by the grammar, or a mode per role (XML's `Name` in `tag`,
`EndName` in `close`).

**The maximal-munch trap no check sees**: check 2 makes the longest
match unique *between* tokens, but a run token may still eat a shorter
token's first char. A `Name` admitting `/` is disjoint from `/>`, all
six checks pass, and `<a/>` lexes as `Name("a/")` and `>`. Rule: a run
token may not admit inside it the first char of a multi-char token that
can follow it (XML's `Name` excludes `/ = > ! ?`). Put `<a/>` in every
trap corpus.

**Unterminated delimited tokens degrade**: maximal munch falls back to
shorter tokens and the failure moves past the open bytes. In XML `<!--
abc` is stuck at offset 1 on `!`: `<` opened a tag and a name can't
hold `!`. A delimited token owns its failure only when its open bytes
start no other token (a quote, `&`).

## Delimited shapes (multi-char closes need derived bodies)

The textbook body `([^N] | N [^N])*` is **wrong twice** for a
multi-char close `NNC`, and check 5 catches it:

- **Unsound**: a class after the needle that still admits it (`[^>]`
  admits `]`) lets the body spell the close (`]]]>` holds `]]>`). The
  class after a needle run must exclude the needle char and the close's
  next char.
- **Incomplete**: without a trailing run the body can't end in the
  needle char: `<![CDATA[arr[1]]]>` holds `arr[1]`, `<!--a--->` holds
  `a-`, `<?a???>` holds `a?`.

Derive the body from the run DFA (states = trailing needle-run length,
capped at close length − 1). XML's, from `grammar.rs`:

```
Comment = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-'? '-' '-' '>';
Cdata   = '<' '!' '[' "CDATA" '[' ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* ']' ']' '>';
PI      = '<' '?' ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* '?' '>';
```

It generalizes to every multi-char close (SQL block comments,
heredocs). An escape mark equal to the close mark (SQL `''`) works, the
scan backtracking to the longest accepting close; write a differential
if you use one.

## The DSLs in one screen

```rust
parso_macros::lexer! {                // parso::lexer! outside the workspace
    pub XmlLex {
        ws    = [' ' '\t' '\n' '\r'];
        Open  = '<' => push tag;
        mode tag {
            ws    = [' ' '\t' '\n' '\r'];
            Name  = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r' '!' '?']+;
            Eq    = '=';
            Enter = '>' => goto content;
            Empty = "/>" => pop;
        }
        // …
    }
}
```

- A failed check is a compile error at the DSL span. Let it teach.
- Tokens sharing a first byte cost nothing: the scanner is the merged
  automaton, and tokens part where they differ. Don't contort tokens.
- `grammar!` accepts only what it proves unambiguous: LR(1), else the
  noncanonical test (`parso_core::nu`), served by the forest engine.
  Anything else is a compile error, with a witness when the search
  finds one.
- `grammar!`: `tokens <module>; start <rule>; label X = "…";`, then
  `rule name { seq = "prod", … }`. Items: `'c'`, token and rule names,
  `[ x ]`, `( x )*`, `( x )+`, `( a | b )`, postfix `x*`/`x+`/`x?` on a
  bare symbol, `sep(x, ',')`/`sep1(x, ',')` (no trailing separator).
- **Multi-char punctuation is a one-char terminal tied to its token**,
  `terminal '\\' = Closing;` (XML's `</`), proved closed at
  construction, **with a `label`** (`label '\\' = "</";`) so messages
  say `</`. Give same-shape tokens distinct labels ("a double-quoted
  value", "a single-quoted value").
- For readers (docs/readers.md): `skip <rule>;` emits `skip_<rule>`, a
  recognizer for values nobody reads; `choose a, b;` emits
  `choose_<rule>(kind)`, the production one kind selects, so a reader
  never decides syntax itself; a rule's `label` is what it says it
  expected. `steps;` emits a type per place in a production whose one
  method reads what stands there, so a reader that skips a token or
  reads one twice doesn't compile: write new readers on it, not on kind
  compares (`pull`/`accept`; a walk that fetches fallibly hands tokens
  over as parso-xml's `syntax::held` does; one that must be `Clone`
  says `resumed()`). `ast;` emits `ast::parse_tokens` and an enum per
  rule; `ast spans;` (always on in `parser!`) makes each type generic
  over its span, `parse_as::<()>` keeping none. Use it before writing a
  walk from `Tree` to types of your own.
- A dialect that adds trivia or optional punctuation (JSONC) is a second
  `lexer!` with the base tokens first, at the same kinds (asserted in a
  `const _`), and a pass that drops what the base grammar lacks before
  a `Reader` is made, so every reader is shared and the base path never
  asks (parso-json `jsonc.rs`). A comment is `comment "//";` or
  `comment "/*" "*/";`, not a token.
- Spelling: a quote in a class is `[^'\'']`; `[^'"']` silently holds a
  `"`. Char literals are single chars; ranges `'a'..='z'`. Production
  names are unique per rule.

## Testing discipline (non-negotiable)

- **Differentials**: the emitted `structural` against
  `LexIr::of_text(&lexer())` (or `of_modes`) and its `spans`: same spans
  and kinds, and on failure the whole `LexError` (offset, expected set,
  found byte). The reference lexer (`lexer().lex_spans`, counting chars)
  against the byte tables: kinds, counts and error offsets everywhere,
  spans on ASCII inputs only. Model: parso-xml `tests/xml.rs`.
- **Oracles**: each format is held, in its own `tests/`, to an existing
  crate both ways: `serde_json`, `quick-xml`, `rmp-serde`/`rmpv`,
  `ciborium`, `bson`, `toml` and `toml-test`, `der`/`x509-cert`,
  `prost`, `httparse`, `rnix`. Read every verdict that differs: the
  oracle may be the lenient one. A disagreement is explained by the
  test's own reading of the spec (parso-http's `strict_refuses`), never
  waived.
- **Damage**: cut a written value at every byte and change bytes; the
  verdict is a refusal or the oracle's value. It finds what nothing else
  does (a token decoded before its kind was known).
- **Trap corpus**: every failure site, near-misses, EOF cases, non-ASCII
  at boundaries, the maximal-munch traps; pin exact expected sets and
  found bytes (parso-xml's `lex_traps_pin_exact_expectations`).
- **Rejection pins**: each rejected draft built by the runtime `Re` API,
  its `LexCtorError` asserted (root `tests/lexer.rs`).
- **Round-trip**: compare `(kind, len)`, not spans (the separator shifts
  starts), and assert print is a fixpoint.
- **Verdict parity**: every malformed input gets one verdict from every
  path. Context rules (end-tag names, unique attributes) are not CFG;
  put them in one module the walks and a post-parse AST walk share
  (XML's `checks.rs`).
- Every commit green: `cargo test --release --workspace --all-features`
  and `cargo bench --no-run --workspace --all-features`.

## Measuring

BENCHMARKS.md, "How to measure". Compare instructions retired a byte,
not wall clock: `LAB_INS=1 ./target/release/typed tools/plan-lab/corpora
9`. Compare two revisions with `LAB_INS=1 python3
tools/plan-lab/ab.py BASE . --bin typed --docs REGEX --stages a,b`,
which builds each side over several link layouts and runs them in
rounds. **A positive percentage is more instructions: slower.** A
difference counts only past the base's spread. Keep a speed change only
if no row is slower past it, the held-out documents (`*_held_out_rows`
in `tools/plan-lab/src/bin/typed.rs`) included: the engine serves any
grammar, not the lab's corpus. Screen on a few documents first.

## Commits

svod style, one logical arc per commit, tree green at every commit. The
prefix says what happens to behaviour: `[+]` adds, `[-]` removes, `[=]`
keeps it (rewritten, refactored, fixed in place, reworded). One
paragraph: the claim; `— before, …` (what was there, what was wrong);
`in <where> …` (what changed, by file); `what breaks: …` (API changes,
or nothing); `the measure: …` (how it was checked: a planted fault
caught, a figure); `receipts: …` (suites run); `lines: code ±N, test
±N, doc ±N`. Finding ids go in parentheses. End with the attribution
lines the session gives. Commit only your files: `git commit -F msg --
<paths>`.

## Lessons by format (the designs are in each crate's doc and docs/)

**parso-xml**: both event walks ask the grammar what a token begins,
through one module (`syntax.rs` over `choose_*` and `steps`); what a
CFG can't say is `checks.rs`, shared with `validate`. Start a new walk
that way, with no match on token kinds in it. `#[derive(ReadXml)]`
reads children by name in any order (`Vec`, `Option`, `#[xml(attr)]`,
`#[xml(text)]`, enums by tag, `#[xml(ns = "…")]` by namespace URI): try
it on a real document before writing a reader by hand.

**parso-msgpack** (docs/counted.md): a byte lexer, `pub bytes Name { …
}`: no `ws`, and a token is a header and optionally `bytes(n)` or
`items(n)`, `n` read from the header. **The lexer counts**: a
container's token opens a frame and a zero-length `end` token closes
it, so the grammar is an ordinary one (`Array value* End`); never send a
length to a hand-written walker. In place of a separator the checks
want a prefix code. **Don't write a cursor**: with `choose value; skip
value;` the `parser!` module has `Reader<'i>` (`next_value`,
`peek_value`, `skip_value`, errors from the `label`s), and the format's
reader is an inherent `impl` on it with its own words. A typed read
takes a container's count with `open()`, no end token. Never mark the
lexer's `advance` inline: a recognizer calls it in hundreds of places.

**parso-cbor**: brackets as well as counts. A container that says no
count is `items(..)`, closed by the end token's bytes (`end End =
0xFF;`), a kind of its own beside the counted one. One kind may have
many widths (`Uint = [0x00..=0x17] | 0x18 any | …`), decoded by one
function: fewer kinds, fewer arms in every reader. Keep a header a tag
then `any` bytes, so a first byte settles it and the scanner is a
table. Never decode a token before knowing its kind.

**parso-toml**: name the parts of long tokens with `let`. A token with
several spellings (`\n`, `\r\n`) can't be an exact terminal. What
follows `=` is a raw mode, every token `=> pop`, so `1979-05-27
07:32:00` is one token there; the array mode, which has whitespace,
lexes a date and a time and the builder joins them. A list with an
optional trailing separator is not LL(1) as `( x ',' )* x?`; say `( x
[','] )*` and check the commas in the builder (`document.rs`), which
also holds what no CFG says (a table defined twice). The derive writes
into a tree builder, since a table's plain values come before its
sub-tables.

**parso-bson**: lengths in bytes (`extent(u32le - 4)`) and a top form
(`top Doc = extent(…);`). One token is an element (`Double = 0x01 name
bytes(8);`). A fixed payload is `bytes(8)`, never `any{8}`, eight
automaton states walked a byte at a time. With no count, `more` looks
for an element and else takes the end, and the derive calls
`end_array_of`/`end_variant`, no-ops where a count closed them. The
`Writer` holds the open containers to patch their lengths.

**parso-der**: two kinds, `Prim` and `Cons` (an `extent`); which value
it is, is the tag's number, data and no kind. Put the encoding's "one
way to write it" in the tokens (`bytes(last)`): a long form of a short
length is no token. A reader needing state the emitted `Reader` lacks
(an `IMPLICIT` tag) wraps it. Structs are fields in order, so the
derive is the crate's own (`parso-der-derive`), and `At` says whether a
value stands there, which is all `OPTIONAL` and `CHOICE` are.

**parso-protobuf**: a struct is the schema. Where the schema and not the
bytes says a string is a container, the reader **enters** the token
(`Ahead::enter`) and the grammar is `message = field*` with no end
token. A grammar whose every token carries something has no exact
terminal; `parser!` ties it to the lexer by payloads. Where the oracle
takes more (a tag padded past five bytes), widen the tokens (`{..n}`)
rather than excuse it in the damage test.

**parso-nix**: a language is one `parser!` with modes. Operators are
tiers in one rule (`left { … }`, `right { … }`, `none { … }`, loosest
first), never a rule a level; a tier costs no reduction. Keywords are
words (`"select"i` for any case), comments `comment "#";`, depth
`nesting N;`. Port a flex lexer rule by rule, an order among rules
being a subtraction. Never raise `MAX_DIRECT_STATES` (`lr_arms.rs`); a
grammar past it is walked by tables, and `tables;` asks for that below
it. Build such a crate under a memory and time limit.

**parso-http**: a line is a token ending at its newline, so a cut head
is known; UTF-8 is said in the token. The reader lexes one ahead, so
never take the last token of a value when what follows (a body) is not
the grammar's. **Leniency is a grammar, not a flag**: each profile
(`Strict`, the default; `Compatible`; `Lenient`) is a `parser!` of its
own, read by one `macro_rules!`, so the strict path pays nothing. A
byte lexer refuses a token that starts a longer one: an obs-fold is its
own token (`Fold`), placed by the reader.

## Entry points, streams, output

A binary format's `read`, `read_with`, `read_prefix`, `read_prefix_with`
are `parso_core::read_entry_points!(Fmt, Reader)`; `write`,
`write_into` (appends; leaves the buffer as it was on an error),
`write_to` and `encoded_len` are `parso_core::write_entry_points!`.
`read_prefix` says `Prefix::Needed(n)` for an input that ran out, and
`parso::stream::Buffered` loops over a `Read` up to `max_message`;
re-export `Buffered` and `Prefix` (docs/streaming.md). Write no parser
that keeps state. Limits: `read_with(input, Limits { depth, .. })`,
defaulting to `<F as Format>::LIMITS`.

## The self-improving loop

The engine is normative: when the checks reject a draft, the draft is
wrong; write the minimal fix and pin it. When a draft is rejected
**three times**, the missing technique belongs in this skill (the
run-DFA body derivation came in that way). Check every name here against
the tree when you use it, and leave the skill better than you found it.
