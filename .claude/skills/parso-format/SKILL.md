---
name: parso-format
description: Implement a format facade (XML, MessagePack, …) on the parso engine — token design under the six construction checks, the lexer!/grammar! DSLs, streaming walkers, differential testing discipline, svod-style commits. Use when adding or changing a `parso-<format>` workspace crate.
---

# Building a format on parso

Reference implementation: `parso-json/src/lib.rs` — read it before
designing anything. The engine: `parso-core` (`re`, `lex`, `cfg`, `lr`,
`shape`). The DSLs: `parso-macros`. This skill is the lore that isn't
in the code: what the checks force, what the DSL spelling is, which
tests must exist, and how to commit.

## Architecture (the json pattern)

A format crate `parso-<format>` depends on **`parso-core` and
`parso-macros` directly — never the facade `parso`** (dependency
cycles; the macros' runtime paths resolve to `parso-core` inside the
workspace). The facade re-exports the crate under a feature if desired
(`pub use parso_json as json;` behind `json = ["dep:parso-json", ...]`).

Three consumption paths, all over the same token set:

1. **Token stream** — `lexer!` emits `mod <name>` with
   `lex(&str) -> Result<Vec<(Kind, Range<usize>)>, LexError>`, byte
   spans, plus `structural()` and `STRUCTURAL_KIND` when the shape gate
   qualifies (see below).
2. **Grammar** — `grammar!` rules over the token names →
   `grammar()`/`START`, `compile(&START)` → LR(1) or span-forest
   `Parser`; errors carry `ParseError { pos, expected }` with the exact
   action-table row.
3. **Streaming walker** — the fast path: a hand walk over
   `ByteLexer::next_span(&input, &mut pos)` (pull API) or the token
   vector, mirroring `json.rs`'s `Stream`. This is where serde
   deserializers, DOM builders, and value-dependent skipping live.

The **handle pattern**: `X::new()` runs everything constructible once
(lexer checks, byte tables via `lexer.compile_bytes()`, grammar
validation, `Lr::try_compile`); `parse`/`to_string` reuse. Free
functions construct per call and pay for it (json: 2.78 ms construct
vs 259 ns small parse) — document this.

**Errors**: one structured type, `Message(String)` for
format-contract texts, `Syntax { offset, what }` for anything with a
byte position; `Display` renders `syntax error at byte N: ...`.
Lexing failures pass through via `LexError::detail()` (engine-computed
expected set + found byte — never flatten to "invalid token").
`#![forbid(unsafe_code)]`, zero runtime deps (serde only if the format
wants serde integration — json is the only one so far; XML/msgpack
don't take it).

## Token design under the six checks

`Lexer::new` runs six decidable checks (`parso-core/src/lex.rs`,
`Lexer::check`) and **rejects construction** on failure — a token set
that can't print∘lex round-trip cannot even be built. Design with
them, not around them:

1. **Nullable** — nothing matches ε (star/plus fine, opt alone isn't).
2. **Pairwise disjoint** — unique maximal munch (decided via
   Brzozowski derivatives; `Re` has intersection/complement for this).
3. **No token prefix-compatible with whitespace** — a token may not
   start with a whitespace run.
4. **Whitespace matches the separator** — ws must match the single
   separator byte/char; there is no "no whitespace" option.
5. **No `short`+separator extends into `long`** — *the text trap*:
   a token whose language continues after the separator cannot exist.
   `Text = [^<]+` is rejected (`"ab" + " "` is a prefix of `"ab c"`).
   **The fix: text tokens exclude whitespace** (`[^< \t\n\r&]+`); text
   runs lex as word tokens separated by ws and the consumer rejoins —
   this is exactly XML's element-content whitespace normalization, and
   presenting it that way is the feature. A token may contain the
   separator only as its final byte (then nothing extends).
6. **Whitespace never matches separator+more** — ws is exactly
   single-symbol runs.

**Context-dependent lexemes** (same chars, different role — XML names
vs text): use **one token** (`Word`) and let the *grammar* position
it. No regular token set can distinguish them; pretending otherwise
fails check 2.

**Delimited shapes** (comments, strings, CDATA, PI): `open · body ·
close` with `body = everything except the needle bytes` — the
`lexer!` DSL spells these directly and the structural machinery
recognizes them. Escape mark equal to close mark (SQL `''`) is
supported (the emitted scan backtracks to the longest accepting close)
but write the differential if you use it.

**Binary formats** (`T = u8`, runtime API only — `lexer!` is
char-based): `Re<u8>` with `Re::sym/union_all/concat/…`, `Lexer::new`
with `T = u8` works — decidability holds even on dense alphabets
(`Probe for u8` returns no fresh symbol exactly when the leaves span
all 256, which is precisely when none is needed). The checks still
demand a **free separator byte** that appears in no token: MessagePack
has exactly one, the reserved `0xC1`. Fixed-tag lengths
(`fixstr = 0xA0+n` then n bytes) are finite unrolls — pure structure,
≤ 4096 arms (`Re::counted` is the char-level cousin). **Value-dependent
lengths** (a length *field* whose value says how far to read) are
context-sensitive: they belong to the streaming walker (reader rung),
never the token set — document, don't hack.

**DSL spelling gotchas**: a quote inside a class is `[^'\'']` —
`[^'"']` silently contains a `"` char literal, not a quote. Char
literals are single chars (`'a'`, `'\\'`); ranges `'a'..='z'`.
`grammar!` prods are unique per (node, prod) — two sequences can't
share a prod name (groups therefore lower to fresh nonterminals, not
distribution).

## The DSLs in one screen

```rust
parso::lexer! {                       // parso_macros::lexer! in members
    Xml {
        ws     = [' ' '\t' '\n' '\r'];
        Word   = ['a'..='z' 'A'..='Z' '_' ':'] ['a'..='z' 'A'..='Z' '0'..='9' '_' ':' '.' '-']*;
        TagOpen  = '<' Word;           // wait: '<' shared first bytes — see below
        Comment  = '<' '!' '-' '-' ( [^'-'] | '-' [^'-'] )* '-' '-' '>';
        // …
    }
}
```

- Construction (all six checks) runs **at compile time**; failures are
  compile errors at the DSL span. This is the demo — let it teach.
- Multiple tokens sharing a first byte (`<` opens five XML token
  kinds) is fine for checks 1–6 (disjointness is about languages, not
  first bytes) — it only disqualifies the *structural* fast path,
  whose gate needs pairwise-disjoint first bytes. The grammar then
  rides the merged-automaton tables + group emission instead. Say so
  in docs; don't contort the tokens to qualify.
- `grammar!`: `tokens <module>; start <rule>; label T = "…";` then
  `rule name { seq = "prod", … }`; items are `'c'`, token/rule
  idents, `[ x ]` optional, `( x )*` / `( x )+`, `( a | b )` groups
  (fresh nt). Labels feed `describe_expected` for parse errors.

## Testing discipline (non-negotiable)

- **Differentials**: emitted `lex` vs runtime engine — full `LexError`
  equality (expected sets included); any second emitted path (e.g.
  `structural`) vs `lex` — same; char vs byte engines — **offsets
  only** (char engines report `Expected::Unknown` by design).
- **Trap corpus**: every failure site kind, near-misses, partial
  constructs, EOF cases, non-ASCII (multi-byte chars at boundaries).
  Pin exact expected sets and found bytes on representative traps.
- **Round-trip**: `print`∘`lex` identity over the corpus (document
  what "value-normalizing" means for the format — XML printing
  normalizes whitespace in text).
- **Verdict parity**: every malformed input gets the same
  accept/reject from every path (stream vs grammar).
- Every commit green: `cargo test --workspace --all-features` and
  `cargo bench --no-run --workspace --all-features`. Perf claims need
  same-session A/B; this machine wobbles ±5–9% between identical-code
  runs on the scan/structural groups — treat single-run deltas inside
  that band as noise and say so.

## Commits

svod style: prefix `[*]` (change) / `[+]` (add) / `[!]` (experiment +
verdict), lowercase, dense comma-spliced prose, measurements woven
into the narrative, **no attribution/Co-Authored-By lines** (the
maintainer removed them deliberately). One logical arc per commit,
tree green at every commit.

## Agreed designs

**parso-xml** — tokens: `Word` (names *and* text; grammar positions),
whitespace-significant text (check 5's teaching), `Eq`, quoted
attribute values as Delimited (both quote kinds, entities folded),
`Comment`/`Cdata`/`PI` Delimited, tag punctuation as single-char
tokens (`<`, `</`, `>`, `/>`, `<?`…). Streaming event walk
(`StartTag{name, attrs} | Text | EndTag | Comment | Cdata | PI`) over
`next_span` is the flagship; a small DOM builder on top; `grammar!`
for element structure (mixed content included). Out of scope,
documented: DOCTYPE (nested internal subsets aren't regular), DTD
entities beyond the five predefined + numeric `&#…;`, byte-exact
printing (value-normalizing only). The `<?xml …?>` declaration is a
PI-shaped token.

**parso-msgpack** — `Re<u8>` runtime API, separator = reserved
`0xC1` (the checks' demand met by the spec's own reservation);
fix-family via tag-counted unrolls (32 fixstr, 16 fixarray/fixmap as
distinct tokens feeding counting grammar rules); fixed-width ints as
plain tokens; `str8` as a 256-arm unroll; `str16/32`, `array16/32`,
`map16/32` in the streaming walker that reads the count and skips —
one format demonstrating both the pure engine and the reader rung.
