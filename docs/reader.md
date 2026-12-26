# The reader a grammar gives — design note

What a typed reader written by hand stands on, built November 2026 for
MessagePack and for every `parser!`. The code is `parso-core/src/read.rs`,
the emission `parso-macros/src/reader.rs`, the first format on it
`parso-msgpack/src/reader.rs`.

## The problem

A tree is the wrong result for most reads: a struct wants its fields, a
`Vec<f64>` its numbers. So each format had a cursor of its own between
the lexer and its `Read*` trait, and most of each was not about the
format: a token held ahead, the grammar's `choose_*` asked what it
begins, the error for one that begins nothing, the lexer's error kept
for whoever meets it, the recognizer run over what nobody reads.
`parso-msgpack` had 348 lines of it by hand.

## Three layers

**The lexer, one token ahead.** `read::Lookahead` is a lexer that has
lexed the next token: its kind is a field's read, no call and no
`Result`. Two lexers are one: `counted::Ahead` for a byte lexer, over
the counted cursor, and `read::TextAhead` for a `lexer!` of text, over
its pull scanner. `lexer!` emits which as `Ahead`, with `ahead(input)`.
A lexing error waits in it, the kind ahead being none, for whoever asks
for the token.

**The cursor every grammar has.** `read::Reader<'i, A, E>` over a
`Lookahead`: `pos`, `next`, `peek`, `text`, `is_done`, `error_here`,
`error_at`. `E` is the error a read returns, anything a `SyntaxError`
turns into, so a format's own error is what comes back and no reader
converts one by hand. It derefs to the lexer for what only the lexer
has: a counted token's `body`, a container's `open`.

**The grammar's own.** `reader;` in `grammar!`, always on in `parser!`,
emits `Reader<'i, E>`, a new type over that cursor, with

- `next_<rule>(what)` and `peek_<rule>()` for each `choose rule;`: the
  plan's row for the rule, asked of the kind ahead. `next` takes the
  token and says which production it begins; any other token is
  `expected <what>, found <the token>` and is not taken;
- `skip_<rule>()` for each `skip rule;`: the grammar's recognizer;
- `expect(kind, what)`, `unexpected(token, what)`, `refused(what)`.

It is a type of the grammar's crate, so a format adds its own words as
an inherent `impl`: MessagePack's `begin_array`, `begin_map`, `key`,
`begin_record`, `begin_variant` and `value` are the hundred lines that
are left of its reader.

## Decisions

- **`next_<rule>` only where every production begins with a token.** A
  rule with an empty production is chosen by what may follow it, and
  taking that token would take one that is not the rule's. Such a rule
  gets `peek_<rule>` alone.
- **`peek` gives no error.** Where the lexer failed nothing is ahead,
  so `peek_<rule>` is `None` and the `next` after it says why. A reader
  is `match cur.peek_value() { … }` with no `?` in the way.
- **A found token is said in the format's terms.** Text is shown as it
  is written, `` found `]` ``. Bytes are shown by the `label` of their
  token, `found an integer`: `0xcd 0x01…` tells nobody anything. In
  `parser!`, `label Name = "words";` now works for a token that is one
  literal, an end token among them.
- **A reader stops at the first thing wrong.** `parse` lexes the whole
  input and then reads it, so where a text has a token out of place and
  after it bytes that are no token, `parse` says the second and a reader
  the first.

## What it costs to compile

The token step is inlined where a token is taken, `next_<rule>`, which
is what makes a typed read fast. Two things keep that from being paid
where it buys nothing:

- a recognizer advances in hundreds of places, so `Kinds::advance` on
  the lexer is a call. In line, MessagePack's `skip_value` took the
  lab's build from under two minutes to past ten;
- each recognizer is also emitted as a function of no type parameter,
  `__skip_<rule>_ahead`, so it is compiled once, where the grammar is,
  and not again in every crate that reads with its own error type.

## What it is worth

Against the reader by hand it replaced, on the lab's MessagePack rows:
3% to 8% fewer instructions and up to 13% fewer cycles on every typed
row, the choice of production and the test for "no token" being one
branch where they were two. BENCHMARKS.md has the table.

## Not done

JSON's and XML's readers are older and are not on it. JSON reads from a
whole-input index of tokens, not a pull, and its derives walk `steps`;
XML's lexer has modes, which `Lookahead` has no lexer for. Either could
be a `Lookahead` and get the cursor; neither is tried.
