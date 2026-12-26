---
name: parso-format
description: Implement a format facade (XML, MessagePack, …) on the parso engine — token design under the six construction checks, the lexer!/grammar! DSLs, streaming walkers, differential testing discipline, svod-style commits. Use when adding or changing a `parso-<format>` workspace crate.
---

# Building a format on parso

References: `parso-xml` is the canonical text facade (`grammar.rs` for
the tokens and rules, `events.rs` for the event walk, `dom.rs`) and
`parso-msgpack` the canonical binary one (`grammar.rs` one `parser!`,
`reader.rs` the format's words over the reader `parser!` emits,
`read.rs`/`write.rs` the std types' impls);
read the nearer one first. `parso-json` for the structured `Error` and
the derives' shared model (`parso-derive/src/model.rs`).

**The traits are not the format's.** A type is read and written by
`parso_core::format::{Read<'i, F>, Write<F>}`, `F` the format's marker,
a unit struct named as the derives are (`Json`, `Msgpack`, `Cbor`,
`Bson`, `Toml`, `Der`, `Proto`), whose `impl Format` says its cursor
(`type Reader<'i>`), what is written into (`Writer`) and its two
errors. The format crate `pub use`s `Format`, `Read` and `Write`, and
`read.rs`/`write.rs` hold the impls for the std types; `Box`, `&T` and
`Cow` are core's, for every format, and not written again. What a
format has beside them is a trait of its own over `Read`, as DER's
`At<'i>: Read<'i, Der>` and protobuf's `Merge<'i>: Read<'i, Proto>`,
never a method added to the shared one. In a hand-written impl, call a
std type's read as `<f64 as Read<'_, Json>>::read(cur)` or
`cur.value::<f64>()`: `f64::read(cur)` names no format, and rustc can't
tell it from the cursor once two formats are linked. XML stays apart,
`ReadXml`, its model being a head and a body over any event source.

A format's derives are a proc-macro crate beside it,
`parso-<format>-derive` (or `parso-record-derive`, which holds those of
MessagePack, CBOR, BSON and TOML), re-exported by the format crate next
to the traits; `parso-macros` has `lexer!`, `grammar!`, `parser!` and the
record derives and nothing of any format. A derive crate depends on
`parso-derive`, an ordinary library: `model` for fields, variants and
attributes, `names` for `rename_all`, `with_stand_in` so a refused
derive is one error. It emits absolute paths into its format crate,
`<T as ::parso_json::Read<'i, ::parso_json::Json>>::read(cur)`,
`::parso_json::Write::<::parso_json::Json>::write(v, out)`.
`parso-record-derive` is the small one to read.

## Work in this order

Debugging tokens through a walker hides DSL compile errors behind
walk failures. Land in layers, each green:

1. **Tokens alone**: the `lexer!` block until all six checks pass at
   compile time, plus the runtime `Re` mirror and the
   emitted-vs-runtime differential — before any consumer code.
2. **Walker** (+ DOM + example binary).
3. **grammar!** + the post-parse context checks (see parity below).
4. **Verdict parity** last, when both paths are stable.

## Architecture (the xml/json pattern)

A format crate `parso-<format>` depends on **`parso-core` and
`parso-macros` directly — never the facade `parso`** (dependency
cycles; the macros' runtime paths resolve to `parso-core` inside the
workspace). Emitted code names every runtime module by one hidden path,
`#runtime::__private::<module>` — `::parso::__private` through the
facade, `::parso_core::__private` here; the facade itself exports only
what a user names (`dsl`, `format`, `record`, `lex`, `modes`,
`counted`, `lr`, `syntax`, `read`, `source`, `tape`, `ir`, `ir_walk`,
`stream`), so a module emitted code needs goes in core's `__private`
list, not the facade's. The facade re-exports the crate under a feature if desired
(`pub use parso_json as json;` behind `json = ["dep:parso-json", …]`).

Consumption paths, all over the same token set:

1. **Token stream** — `lexer!` emits `mod <name>` (declare it `pub`
   for integration tests: `lexer! { pub XmlLex { … } }`; the module
   name is the lowercased *lexer* name, so name the lexer `XLex` to
   keep `XTok` free for your payload enum, as json does) with
   `lex(&str) -> Result<Vec<(Kind, Range<usize>)>, LexError>`, byte
   spans, and `structural()`, the same tokens: the lexer's automaton
   printed as code, a state a block (`parso-macros/src/ir_arms.rs`),
   of tokens of any form. **Declaration order is ABI**: runtime-API walkers match
   `span.kind` against hand-maintained `K_*` constants — add tokens at
   the end or renumber, and let the emitted-vs-runtime differential
   catch drift.

   What the expansion has beside the scanner: `DSL`, the description as
   text; `IR`, the lexer's `parso::ir::LexIr` as a constant, verified as
   the macro expanded and built at no start-up (docs/ir.md);
   `LITERALS`, each kind's one text where it has one; `lexer()`, the
   lexer built on the call. There is one scanner emitter: every lexer's
   automaton printed as code, nothing of it chosen by a token's form.
   `#[plan(states = N)]` before a lexer is the only override, how many
   states are code, for tests. A lexer whose whitespace is a comment or
   a space past ASCII, or with a mode past the cap of merged states,
   has no printed scanner and lexes by `IR`. `PARSO_DUMP=1` prints what
   was emitted and `scanner: …`, how many states are code;
   `PARSO_DUMP=ir` the IR; `PARSO_DUMP=explain` the cost report.
2. **Grammar** — `grammar!` rules over the token names →
   `grammar()`/`START`, `compile(&START)` → LR(1) or span-forest.
3. **Streaming walker** — the flagship: a pull event walk over
   the expansion's `IR.next_span(&input, &mut pos)` (or `IR.scan_step`
   for chunks) with its own stack. Split
   the cursor from the handle borrow if you want a free entry point
   that *owns* its handle — otherwise lifetimes force `&'a self`
   (`parso_xml::events(input)` is that entry point today).

The **handle pattern**: `X::new()` runs everything constructible once
(lexer checks, grammar validation,
`Lr::try_compile`); parse reuses. Document what free functions cost
(json: 2.78 ms construct vs 259 ns small parse).

**Errors**: one type for every format, `parso_core::error::Error`
(`parso::Error`); a format's `error.rs` is `pub use
parso_core::error::{Error, ErrorKind, Expected, Found, LineCol, Result,
Segment, ...};`. An error is data: each `ErrorKind` holds its evidence
and `Display` is computed from it, only `Custom` has free text. Give
each refusal its kind: `Error::syntax(at, expected, found)` for bytes
not in the format (an `Eof` where `found` is the end),
`Error::unexpected(at, names, found)` for a grammar's refusal,
`Error::unclosed(end, what, Some(opener))` where the input ends inside
something, `Error::mismatch` / `cur.mismatch` for a value of another
kind (`Type`), `Error::range(at, value, "u8")`, `Error::missing`,
`Error::duplicate`, `Error::unknown_among(at, what, name, &names)` (it
finds the nearest name), `Error::limit(at, "nesting", max)`;
`Error::custom` for a hand-written read only. A field's or an item's read
is wrapped `.map_err(|e| e.in_field("name"))` / `.in_index(i)`, the path
built on the error's way out only. Lex failures pass through
`Lexing::into_syntax`, which keeps the engine's byte set and found byte
as data (never flatten to "invalid token").
`#![forbid(unsafe_code)]`, zero runtime deps (serde only if the format
wants serde integration — json only).

## Token design under the six checks

`Lexer::new` runs six decidable checks (`parso-core/src/lex.rs`,
`Lexer::check`) and **rejects construction** on failure — a token set
that can't print∘lex round-trip cannot even be built. Order matters
when pinning rejections: 1 nullable, 2 disjoint, 3 ws-prefix, 4
ws=separator, 5 adjacent, 6 ws-too-long.

1. **Nullable** — nothing matches ε (star/plus fine, opt alone isn't).
2. **Pairwise disjoint** — unique maximal munch.
3. **No token prefix-compatible with whitespace** — a token may not
   *start* with a whitespace run. `Text = [^<]+` dies HERE (it can
   start with a space), before check 5 even runs; the ws-*interior*
   text variants are what check 5 rejects. Show both in rejection
   pins.
4. **Whitespace matches the separator** — ws must match the single
   separator char; a plain lexer has no "no whitespace" option (a raw
   lexer mode does, see below).
5. **No `short`+separator extends into `long`** — precisely:
   `short·sep·Σ* ∩ long = ∅` for every pair. The *text trap*: a token
   whose language continues after the separator cannot exist
   (`"ab" + " "` is a prefix of `"ab c"`), so **text tokens exclude
   whitespace entirely**; text runs lex as word tokens separated by ws
   and the consumer rejoins — which is exactly XML's element-content
   whitespace normalization; present it as the feature. Note the
   precise condition also PASSES mid-token separators whenever a
   delimited token's open bytes are unique (comment/CDATA/PI bodies
   contain spaces freely) — "separator only as final byte" is a
   sufficient special case, not the rule.
6. **Whitespace never matches separator+more** — ws is exactly
   single-symbol runs.

**Nesting and string bodies** — when a token set cannot follow the
format (nested comments, interpolation, or text the checks reject, like
a body that keeps its whitespace), use `lexer!` modes: `mode x { … }`,
`=> push x`, `=> pop`, and a mode with no `ws` line abuts its tokens.
This gives up the baked scan tier; see `docs/lexer-modes.md` for the
checks and the laws.

**Context-dependent lexemes** (same chars, different role — names vs
text): **one token** (`Word`), the grammar/walker positions it.

**The maximal-munch trap no check can see**: check 2 guarantees a
unique longest match *between* tokens, but nothing stops a run token
EATING a shorter token's first char from the left. A `Word` admitting
`/` is disjoint from `/>` (all six checks pass) yet `<a/>` lexes as
`Word("a/") + Gt` — self-closing tags silently never close. Rule: a
run-class token may not admit, as an interior char, the first char of
a multi-char token that can follow it; if the char is legal content,
exclude it from the run and carry it as a bare single-char token
(XML's `Slash`), admitted by the content rule and the text runs like
any other word. Trap-corpus `<a/>` is the pin.

**Unterminated delimited tokens degrade, they don't lex-fail**:
maximal munch falls back to shorter tokens (`<!-- abc` lexes `Lt` +
`Word(!--)` + `Word(abc)`) and the failure moves to the walk/grammar
one byte in. A delimited token owns its lex failure only when its open
bytes start no other token (bare quote, `&`). Trap corpora should
expect walker-level failures whose offset points at the `<`, not the
`!`.

## Delimited shapes (multi-char closes need derived bodies)

`open · body · close` with needle exits — but the textbook
`([^N] | N [^N])*` idiom is **wrong twice** for a multi-char close
`NNC`, and check 5 catches it as `token + separator extends into
token`:

- **Unsound**: a tail class that still admits the needle char
  (`[^>]` admits `]`) lets the body spell the close *inside* itself
  (`]]]` + `>` contains `]]>`) and swallow a real close. Rule: the
  class after a needle run must exclude **both** the needle char and
  the close's next char.
- **Incomplete**: without a trailing run the body cannot *end* in the
  needle char, silently rejecting legal content —
  `<![CDATA[arr[1]]]>` is content `arr[1]`, `<!--a--->` is `a-`,
  `<?a???>` is `a?`.

Derive the body from the run DFA (states = trailing needle-run length,
capped at close-length − 1). The shipped, exact shapes:

```
Comment = "<!--" ( [^'-'] | '-' [^'-'] )* '-'? "-" "-" ">"
Cdata   = "<![CDATA[" ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* "]" "]" ">"
PI      = "<?" ( [^'?'] | '?' '?'* [^'?' '>'] )* '?'* "?" ">"
```

Generalizes to every multi-char close (SQL block comments, heredocs).
Escape mark equal to close mark (SQL `''`) is supported (the emitted
scan backtracks to the longest accepting close); write the
differential if you use it.

## The DSLs in one screen

```rust
parso::lexer! {                       // parso_macros::lexer! in members
    pub XmlLex {
        ws     = [' ' '\t' '\n' '\r'];
        // negated Word is the load-bearing shape for text-like formats
        Word   = [^'<' '>' '/' '&' '=' '"' '\'' ' ' '\t' '\n' '\r']+;
        Eq     = '=';
        Slash  = '/';
        Cdata  = "<![CDATA[" ( [^']'] | ']' [^']'] | ']' ']' ']'* [^'>' ']'] )* ']'? ']'* "]" "]" ">";
        // …
    }
}
```

- Construction (all six checks) runs **at compile time**; failures are
  compile errors at the DSL span. Let them teach.
- Tokens sharing a first byte (`<` opens several XML kinds) is fine
  for checks 1–6 (disjointness is about languages, not first bytes),
  and costs the scanner nothing: it is the merged automaton as code,
  and tokens that begin alike part at the state where they differ.
  Don't contort tokens.
- `grammar!` accepts only what it can prove unambiguous: LR(1) tables,
  else the noncanonical test (`parso_core::nu`), which reaches past
  LR(1) but serves the grammar on the cubic forest engine. Anything else
  is a compile error, with a witness when the search finds one. A clean
  bounded search is not a proof; `Grammar` at runtime stays permissive.
- `grammar!`: `tokens <module>; start <rule>; label T = "…";` then
  `rule name { seq = "prod", … }`; items are `'c'`, token/rule
  idents, `[ x ]` optional, `( x )*`/`( x )+`, `( a | b )` groups
  (fresh nt), postfix `x*`/`x+`/`x?` on a bare symbol, and
  `sep(x, ',')`/`sep1(x, ',')` for separated lists with no trailing
  separator. `skip <rule>;` emits `skip_<rule>`, a recognizer over
  kinds for a rule one token of lookahead decides (json skips unread
  values with it), and `choose a, b;` emits `choose_<rule>(kind)`,
  the production one kind selects, for readers that map productions
  onto types and must not decide syntax themselves; a rule's `label`
  is what such a reader says it expected (docs/parser-plan.md).
  `steps;` emits `steps`, a type per place inside a production whose
  one method reads what stands there, so a hand-written reader that
  skips a token or reads one twice doesn't compile; write new readers
  on it and not on bare kind compares. A cursor that pulls uses
  `pull`/`accept`; a walk that fetches fallibly wraps each token as
  xml's `syntax::held` does; a walk that returns between tokens keeps
  the position (xml's element stack) or, if it must be `Clone`, says
  `resumed()` at the place after the rule (docs/parser-plan.md).
  `ast;` emits `ast::parse_tokens` and an enum per rule, sugar as
  `Option`/`Vec`, boxed only where a rule holds itself (`ast spans;`,
  always on in `parser!`, makes each rule's type a struct of its `span`
  and its `kind`, generic over the span, `Expr<'i, S = Span>`: `Span`
  costs 3–8% of the tree, `parse_as::<()>` nothing); use it before
  writing any walk from `Tree` to types of your own. **Multi-char punctuation needs a single-char `Exact`
  terminal via convert** (json maps `true`→`t`; xml maps `</`→`\`,
  `/>`→`?`), **paired with a `label`** so expected-sets render `</`
  not `\` — and give same-shape tokens distinct labels (both quote
  kinds labeled "a quoted value" renders "… or a quoted value").
- A dialect that adds trivia or optional punctuation (JSONC's comments
  and trailing commas) is a second `lexer!` with the base format's tokens
  first, at the same kinds (asserted in a `const`), and a pass over its
  scan that drops what the base grammar does not have, before a `Reader`
  is made: the derive and every reader are shared and the base format's
  hot path never asks (parso-json `jsonc.rs`). A line comment is
  `comment "//";`, not one token — it would run into the next line.
- DSL spelling: a quote inside a class is `[^'\'']` — `[^'"']`
  silently contains a `"` char literal. Char literals are single
  chars; ranges `'a'..='z'`. Prods are unique per (node, prod).

## Testing discipline (non-negotiable)

- **Differentials**: emitted `lex` vs runtime engine — full `LexError`
  equality (expected sets included); any second emitted path vs `lex`
  — same; char vs byte engines — kinds and token counts everywhere,
  error offsets everywhere, **spans only on ASCII inputs** (char
  positions are not byte positions).
- **Trap corpus**: every failure site kind, near-misses, partial
  constructs, EOF cases, non-ASCII at boundaries — and the
  maximal-munch traps (`<a/>`). Expect degraded-lex failures per the
  token-design section. Pin exact expected sets and found bytes on
  representative traps.
- **Executable rejection pins**: build each rejected first draft via
  the runtime `Re` API and assert the exact `LexCtorError` variant —
  cheap, documents the lore, regresses if check priorities move
  (parso-xml's `first_drafts_are_rejected_by_the_checks`).
- **Round-trip**: `print`∘`lex` is **not** span equality — the
  separator shifts byte starts by construction. Compare `(kind, len)`
  sequences and assert print is a fixpoint.
- **Verdict parity**: every malformed input, same accept/reject from
  every path. Context-sensitive rules (end-tag name equality,
  attribute uniqueness) are not CFG-expressible — put them in a
  post-parse AST walk of the grammar path and parity is exact, no
  exceptions.
- Every commit green: `cargo test --workspace --all-features` and
  `cargo bench --no-run --workspace --all-features`. Perf claims need
  same-session A/B; this machine wobbles ±5–9% between identical-code
  runs on the scan/structural groups — single-run deltas inside that
  band are noise; say so. Measured anti-result (parso-xml): pre-sizing
  per-item Vecs (`attrs` `with_capacity(4)`, rejoin Strings) is a LOSS
  when the common case is empty — most tags carry zero attributes and
  the empty Vec skips the allocation the pre-size pays.

## Commits

svod style: prefix `[*]` (change) / `[+]` (add) / `[!]` (experiment +
verdict), lowercase, dense comma-spliced prose, measurements woven
into the narrative, **no attribution/Co-Authored-By lines** (the
maintainer removed them deliberately). One logical arc per commit,
tree green at every commit.

## Agreed designs

**parso-xml** — shipped; the crate's header is the reference. The
lexer has modes (`main`, `tag`, `content`, `close`, `doc`, `subset`), so
a name, a quoted value and a run of text are different tokens and
content is raw: quotes and `>` are text there. The grammar is predictive
throughout, and both event walks ask it what a token begins through one
module, `syntax.rs` over `choose_*`; what a CFG can't say is `checks.rs`,
shared with `validate`. A new format's walk should start that way: no
match on token kinds in the walk. `#[derive(ReadXml)]` reads children
by name in any order (`Vec`, `Option`, `#[xml(attr)]`, `#[xml(text)]`, enums by
tag; docs/typed.md rung 4), so try it on a real document before
writing a reader by hand. Out of scope, documented in the crate:
DTD entities beyond the five + numeric, namespaces, Name validation,
encodings, byte-exact printing.

**parso-msgpack** — shipped; docs/counted.md is the design. Binary, so
`lexer!`/`parser!` take `pub bytes Name { … }`: atoms are bytes, there
is no `ws`, and a token is a header and optionally `bytes(n)` or
`items(n)`, `n` read from the header (`tag & mask`, `u8`, `u16`, `u32`,
times and plus a constant). **The lexer counts**: a container's token
opens a frame and a zero-length `end` token closes it, so the grammar is
an ordinary one (`Array value* End`) and `skip`, `choose`, the tree and
`parse` come for free. Never send a length to a walker written by hand.
What the checks want in place of a separator is a prefix code: no
header may be the start of another. Headers are found by a table by
first byte where that byte settles each (MessagePack, CBOR), by a table
a byte where they are a prefix code with no loop (DER, protobuf), and
otherwise by their automaton printed as code (BSON, HTTP); `PARSO_DUMP=1`
says which in its `headers:` line. **Don't write a cursor**: with
`choose value; skip value;` the `parser!` module has `Reader<'i>`
(docs/reader.md), `next_value`, `peek_value`, `skip_value`, the errors
in the grammar's `label`s, and a format's reader is an inherent `impl`
on `Reader<'i>` with its own words; give every token a `label`
and the format's error is `parso::Error` itself. A typed read takes a
container's count with `open()` and reads that many items, no end
token. Never mark the lexer's `advance` inline: a recognizer calls it
in hundreds of places. Every tag byte stays in `grammar.rs` beside
`put`, and the readers are held to `rmp-serde`/`rmpv` both ways. Every derive
reads its attributes through `parso_derive::model`: `#[parso(...)]` for
all formats and `#[<format>(...)]` for one, the format's winning (the
table is in `docs/readjson.md`, "Attributes").
The derives are not written per format: `parso_derive::record` is the
whole derive of a format whose structs are maps or arrays, and a derive
crate names its format's crate and marker to it, `Format { krate, name:
"Cbor", fmt: Fmt::Cbor }`, and calls `record::derive_read`/`derive_write`
(`parso-record-derive`, a few lines a format); the format's `Reader` then has the
words listed at the top of `record.rs`, `begin_record`, `more`, `key`,
`begin_variant`.

**parso-cbor** — shipped, the second format on the counted lexer and
the one to read for a format with brackets as well as counts. A
container or a string that says no count is `items(..)`, closed by the
end token's own bytes, `end End = 0xFF;`, and is a kind of its own
beside the counted one, since a typed read has to know which it has;
a tag is `items(1)`. One kind may have many widths, `Uint = [0x00..=0x17]
| 0x18 any | …`, decoded by one function of the header: fewer kinds are
fewer arms in every reader. Keep a header a tag and then `any` bytes, so
that a first byte settles it and the scanner is a table: `0xF8
[0x20..=0xFF]` would have sent the whole lexer to the automaton. Never
decode a token before knowing its kind (`argument` of a string's bytes
panicked, found by the damage test and nothing else). The oracle is
`ciborium`; what it reads otherwise is listed in the tests. Byte-extent
frames (BSON, protobuf) are the mechanism's known gap.

**parso-toml** — shipped; a text format with four modes (`main`,
`value`, `array`, `comment`), a `grammar!` with `ast;`, and a builder
(`document.rs`) that makes the table tree and holds what no CFG says:
a table defined twice, a key that is both a value and a table, commas.
Lessons: name the parts of long tokens with `let` (`digit`, `exp`,
`date`). A token with several spellings (`\n` and `\r\n`) can't be an
exact terminal; name it in the grammar. What follows `=` is a mode of
its own, raw, every token `=> pop`, so `1979-05-27 07:32:00` is one
token there; in a mode with whitespace it can't be (check 5), so the
array mode lexes a date and a time and the builder joins two that are
one space apart. A raw array mode fails check 5 on `""` beside `"`,
and a comment can't be whitespace. A list with an optional trailing
separator is not LL(1) as `( x ',' )* x?`; say it loose, `( x [','] )*`,
and check the commas in the builder, a recursive rule being as deep as
the list. Its scanner is printed from the IR as every lexer's is,
about 2 cycles a byte on `Cargo.lock`; the tree is most of why it reads
behind the `toml` crate. The derive is
`parso_derive::record` with `out` the format's `Writer`, a tree builder
and not bytes, because a table's plain values must be written before
its sub-tables. Held to `toml-test` and to the `toml` crate both ways.

**parso-bson** — shipped, the first format on containers that say
their length in bytes (`extent(u32le - 4)`, docs/counted.md) and on a
top form, `top Doc = extent(…);`, a document being a length under no
tag. One token is an element, tag, name and value: `let name = [^0x00]*
0x00;` and `Double = 0x01 name bytes(8);`. Lessons: a fixed payload is
`bytes(8)`, never `any{8}`, which is eight states of the headers'
automaton walked a byte at a time, and was half the scan on documents
of numbers. A name is read off the token ahead (`key`) and the value's
read takes the token, so the reader's words are the other formats'.
A container has no count: `more` looks for an element and else takes
`Stop` and `End`; the derive calls `end_array_of` and `end_variant`
after a tuple and a variant, no-ops where a count already closed them.
The writer is a `Writer` and not a `Vec<u8>` (`Format::Writer`): it holds
the open containers to patch their lengths and the name owed to the
next value, and refuses a top value that is no document. What a
length-in-length means, a string's closing zero, code with its scope,
is checked by the reader of that value from the token's body, not by
the lexer. Held to the `bson` crate both ways; it sorts a regular
expression's options and holds an array's names to UTF-8, we do neither.

**parso-der** — shipped, ASN.1 DER on the same containers. Two kinds
are the whole lexer, `Prim` a token with its bytes and `Cons` an
`extent`, told apart by one bit of the identifier, a class of first
bytes; which value it is, is the tag's number, data read off the token
(`grammar::tag`) and no kind. Lessons: put the encoding's "one way to
write it" in the tokens, not the readers. `bytes(last)` and `bytes(last
u16)` read a count from bytes the header already has, so a length's
bytes are said with their classes and a long form of a short length, a
zero before a length, a tag's number past 32 bits are no token; the
damage test found the last one as a value the grammar took and the
tree reader could not name. A format whose reader needs a word of state
the emitted `Reader` has no place for (here the tag that stands in
place of the next value's own, `IMPLICIT`) wraps it: a struct with the
emitted reader inside. Structs are their fields in order, not by name,
so the derive is the crate's own, 290 lines, and wraps a field's type
(`Explicit<N, T>`, `Implicit<N, T>`) and does little else; beside
`Read<'_, Der>` a type has `At`, whether a value of it stands there,
which is all `OPTIONAL` and `CHOICE` are, and the derive gives both. Held to the `der` crate and its derives,
and to real certificates read and written back to their bytes against
`x509-cert`.

**parso-protobuf** — shipped, the wire format with no `.proto`: a
struct is the schema. A field is one token, its kind the tag's three
low bits, six classes of first bytes written out; a field of bytes is
`bytes(varint)` and no container, because what it holds is the schema's
to say and not its header's. Lessons: where a schema and not the bytes
says a string is a container, the reader **enters** the token
(`Ahead::enter`, docs/counted.md) and leaves it at its end; the bytes
are then the input, so the grammar is `message = field*` and no end
token is in it, and the first draft, an end token handed out where the
bytes stop, wanted a token no rule could name. A grammar whose every
token carries something has no exact terminal; `parser!` ties it to the
lexer by its payloads. Where the oracle takes more than a first grammar
did (a tag padded past five bytes), widen the tokens, `{..n}`, and keep
no exception in the damage test. Traits are three: a message
(`Read<'_, Proto>`, and `Merge` to be a field's value; `Write<Proto>`,
whose error is `Infallible`), a field as declared (`ReadField`: `Option`, `Vec`, a
map, how an occurrence merges into what is held) and one value
(`ReadValue`: its kind, whether it packs); the derive numbers fields in
order or each by `#[parso(key = n)]`, never some of each, and emits a `match` on the number. Lengths are
written by keeping a byte and moving the rest if it is 128 or more.
Held to `prost`, one struct under both derives: the same bytes out, and
on damage the same value or the same refusal, with no exceptions.

**parso-nix**: shipped; docs/languages.md is the design. A language is
one `parser!` with modes: write the operators as tiers in one rule
(`left { … }`, `right { … }`, `none { … }`, loosest first, atoms last) and
never as a rule a level; write keywords as the words they are (a word in any case is a
token `Select = "select"i;`, said `"select"` in rules); make
comments `comment "#";` / `comment "/*" "*/";` (the long form,
tokens in a mode and `ignore`, for one that nests); say `nesting N;`. Port a flex lexer rule
by rule, an order among rules being a subtraction. Keep escapes and
dollars out of a string's text token. Hold it to an existing parser over a
real corpus and over damaged files (lab bin `nix`), and read every verdict
that differs: the other parser may be the lenient one. Never raise
`MAX_DIRECT_STATES`: a grammar past it is walked by its baked IR, and one
under it can ask to be with `tables;`, a quicker build and a slower parse.
The states are the canonical ones merged by core and a tier costs no
reduction, so write tiers freely; `PARSO_DUMP=1` says how many states came
of it and which form they took. Run every build of such a crate under a
limit of memory and time.

**Reading from a stream**: docs/streaming.md, the last section. A format
whose values end in their own bytes gets `read_prefix` in four lines,
`Reader::new`, the read, `Prefix::of_read(read, cur.ran_out(), len)`
turning an error of an input that ran out into `Needed(n)` (exact where a
counted header was cut), and `parso::stream::Buffered` is the loop over
a `Read`, with `max_message`; re-export `Buffered` and `Prefix` from the
crate. Write no parser that keeps state. Test it by cutting a written
value at every byte and by a source that gives a byte a read.

**Output**: `write` (a new buffer), `write_into` (appended to the
caller's, left as it was on an error), `write_to` (an `io::Write`, via
`parso_core::format::sink::to_io`) and, for a binary format,
`encoded_len` (`sink::measure`). The writer writes into memory only;
`write` is `write_into` a new buffer. **Limits**: `read_with(input,
Limits { depth, .. })`, the format's default `<F as Format>::LIMITS`.

**parso-http**: shipped, HTTP/1 heads and the model for a text protocol
on a byte `parser!`: a line a token that ends at its newline, so no token
goes on past its end and a cut head is known for one; a line's parts
sliced in lib.rs at places the token's shape fixes; UTF-8 said in the
token, not checked after. Never take the last token of a value when what
follows is not the grammar's: the reader lexes one ahead, and a body is no
token. The lexer knows no place in the grammar, so a line that is another
kind of line is refused at its end and not before. Held to `httparse` at
every cut (lab bin `http`). **Leniency is a grammar, not a flag**: each
profile (`Strict`, RFC 9112, the default; `Compatible`, httparse's
default; `Lenient`, its `allow_*` flags) is a `parser!` of its own and the
reading is one `macro_rules!` spelled out over them, the differences
`const` branches, so the strict path pays nothing for what it refuses. A
byte lexer refuses a token that is the start of a longer one (check 2's
"`Header` can be the start of a `Header`"): an obs-fold is a token of its
own (`Fold`, a line that begins with a space) and the reader decides by
where it stands. Two tokens that would read one line (`a :b HTTP/1.1`, a
request line and a header spaced before its colon) are made disjoint in
the grammar and the difference pinned against the oracle with its RFC
section. Disagreements with the oracle per profile are explained by a
reading of the test's own (`strict_refuses`), not waived.

## The self-improving loop

The engine is normative: when the checks reject a draft, the draft is
wrong — write the minimal fix and pin it. When a draft is rejected
**three times**, the missing technique belongs back in this skill
(the run-DFA body derivation above entered exactly that way, from the
parso-xml run). Leave the skill better than you found it.
