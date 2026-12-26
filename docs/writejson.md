# WriteJson — the typed write tier (design note)

> **As the code stands (November 2026).** This note is kept as written.
> The trait it designs is no longer JSON's: `trait WriteJson` is
> `parso_core::format::Write<Json>`, one trait every format but XML writes
> by, with `out` the format's `Writer` (`String` here), and `WriteJson` is
> the derive's name alone.

The print half of the reversible design, ported (docs/readjson.md is
the read twin). The original's `lexer` and `contextFree` return
**(parse, print) pairs**; this tier is the print side for typed
values, derived the same way the read tier is — one field list, one
lowering, no grammar in the macro.

## The law (the original's contract, verified)

Totality plus section (Lex.hs:324-327, and the author's stated
requirements): for every value the tier reads,

```
read::<T>(write(v)) == v
```

Byte-identity with some original input is NOT the law — the canonical
form is the writer's choice (compact, declaration order). The pins:
`write_then_read_round_trips` + the 512-case section-law proptest
(any-char strings, optionals, floats, nested containers), and the
byte pin `writejson_derive_matches_the_serde_path` (the derive ==
the serde `Ser` on the shared surface; three-way through the
in-crate `Ser == grammar-reference` pin, which rides
`Grammar::print` — the original's own print, alive as the oracle).

## The one forced asymmetry

Read's `Option` **fields** are absent-tolerant and null-rejecting;
so the derive writes `None` fields **absent** — emitting `null`
would make `read(write(v))` error, breaking the law. `Option<T>` at
**value** positions writes `null` (read mirrors: null reads as
`None` inside arrays and nested values). The serde path
(`Json::to_string<T: Serialize>`) keeps `null` and is unchanged —
both behaviors pinned byte-level.

## The shape

- `trait WriteJson { fn write(&self, out: &mut String) -> Result<(), Error> }`
  + `pub fn write<T: WriteJson>(value: &T) -> Result<String, Error>`.
  Impls mirror `ReadJson`'s surface exactly: the 12 ints, f32/f64,
  bool, str/String/Cow/&T, Option, Vec, nested derived types.
- `#[derive(WriteJson)]` (`#[field = "…"]` renames, shared with
  ReadJson): direct text emission — `push('{')`, first-flag commas,
  the key through the shared escaper, values by type. No serde
  dispatch, no AST, no tree.
- Shared single sources (the serde `Ser` delegates to the same fns,
  so paths cannot drift): `write_u64`/`write_i64` (the divide-loop
  itoa), `write_f64` (core shortest-round-trip + the `.0` rule +
  non-finite rejection), `write_json_string` (quote + the derived
  escaper), `RECORD_HINT` (the measured reserve).

## The escape tier (where the grammar feeds the writer)

`escape-set = body-exit bytes ∪ policy bytes`: the exits are
**derived** (`lexer!` bakes `ESCAPE_NEEDLES_<Variant>` from the
Delimited shape — the same needles the scanner's SWAR skip watches);
the policy (control bytes `< 0x20`) is json's own, joined through
`EscapeSpec { ceiling, needles }` in parso-core. The mappings are
ONE table (`SIMPLE_ESCAPES`) read by both directions — `/` decodes
but never encodes (the writer's canonical form keeps it raw). Pins:
the derived set ≡ the hand set byte-for-byte; the SWAR mask's
no-false-negative contract; every escaped output relexes to one Str
token and decodes back to the payload; `unescape_agrees_with_the_
str_automaton` pins the table to the token's own automaton.

## Receipts (idle machine, same session)

| writer (bench doc) | time |
|---|---|
| serde `Ser` (handle) | 1.427 ms |
| **derived `WriteJson`** | **1.203 ms** (−16%) |
| serde_json | 845 µs |

The dispatch removal (~30% of the Ser profile) paid 16%; the
remaining gap to serde_json is float formatting (core Grisu vs
ryu) — deferred with the number-formatting rung (Lemire/ryu, the
same rung the read side queued).

## Enums (externally tagged)

The four forms, byte-identical to the serde `Ser` (the three-way pin
extends to them): unit `"Unit"`, newtype `{"Circle":2.5}`, tuple
`{"Pair":[-1,"x"]}`, struct `{"Rect":{"w":3,"h":4}}` — every name
through the shared escaper, `V()` writes `{"V":[]}` and `V {}`
writes `{"V":{}}`, variant renames ride `#[field = "…"]`. The
field/object emitters are shared with structs verbatim (one
spelling, no drift); `Option` fields inside struct variants write
absent like struct fields, `Option<T>` inside payloads writes
`null` at value positions.

## Internally tagged enums (`#[tag = "key"]`)

The write twin of the read mode: the tag pair first, then the
variant's fields — `{"type":"Rect","w":3,"h":4}`, a unit variant
exactly `{"type":"Point"}`. The tag is synthesized as one more
LEADING field block, so the braces, the `first` flag, and the comma
discipline all stay in `object_body` (one spelling — the read
side's skip-set and this leading block are the whole mode). Unit
and struct variants only, the same gate as the read side; the tag
key colliding with a field errors there before it could emit the
key twice here.

## Punctuation from the lexer

The writers don't spell a token. `lexer!` emits `pub const S_<Token>: &str` for
every token whose rule is one literal, `grammar!` with `tokens` emits
`spelling::<Token>` for each exact terminal from it, and the DOM, the typed
impls, the serializer and the derive write `spell!(out, spelling::Comma)`. A
terminal whose token is a class or a repetition has no `S_` and its grammar
doesn't build, so what is written is what the lexer reads or nothing is. One
test holds each to `Bridge::exact_spelling`, the runtime's word for the same
thing. `spell!` and not `push_str`: one byte through `push_str` wrote arrays of
numbers 13% to 22% slower, and the macro makes the `char` in a constant, so the
DOM's writer is the instructions it was (BENCHMARKS.md, "Writers spelled by the
lexer"). The quotes of a string stay in `write_json_string`: `Str` is not one
literal, and its escaper is already the grammar's.

## Non-goals (recorded)

Maps and char stay on the serde path (this tier mirrors
`ReadJson`'s surface — symmetric derives, one attribute). ryu-class
float formatting is a separate measured rung. Streaming write (a
`Write`-sink twin) follows when a consumer needs it. XML's write
tier comes on the same core pieces (`escape.rs`, the needles
emission) in a later round.
