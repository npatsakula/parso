# The reader a grammar gives — design note

What a typed reader written by hand stands on, built November 2026 for
MessagePack and for every `parser!`, with JSON's and XML's readers moved
onto it after. The code is `parso-core/src/read.rs`, the emission
`parso-macros/src/reader.rs`, the first format on it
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
`Result`. Three lexers are one: `counted::Ahead` for a byte lexer, over
the counted cursor; `read::TextAhead` for a `lexer!` of text, over its
pull scanner; and `read::Batch`, a whole input lexed at once with a
place among its tokens, which any lexer fills, one with modes among
them, and which looks as far ahead as it is asked, `after(n)`. `lexer!`
emits the first two as `Ahead`, with `ahead(input)`. A lexing error
waits in it, the kind ahead being none, for whoever asks for the token;
a batch keeps the tokens before the failure, so what is wrong with them
is said first.

**The cursor every grammar has.** `read::Reader<'i, A, E>` over a
`Lookahead`: `pos`, `next`, `peek`, `bump`, `text`, `is_done`,
`error_here`, `error_at`, `unexpected`, `refused`. `E` is the error a
read returns, anything `parso::Error` turns into: every format's error
is that one type, so what comes back is it and no reader converts one
by hand. `unexpected` says a token the grammar refuses, a
`Syntax` error; `mismatch` and `mistyped` a value of another kind than
a typed read wanted, a `Type` error, with what was expected and found
kept as data. What only
the lexer has, a counted token's `body`, a container's `open`, a
batch's `after`, is asked of `lexer()`: the cursor doesn't deref to it,
so a reader's completions are the reader's.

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

## JSON and XML

Both asked the grammar already, through `steps` and `choose_*`, and each
had a cursor of its own under that, on a trait of fourteen methods,
`TokSource`, with a batch source and a pull source in XML and a batch
source in JSON. They read the whole input's tokens first, which for a
read to the end is the faster way, and that is `read::Batch`.

- **XML's event walk** holds `read::Reader<Batch, Error>`. Its own
  source file, 239 lines, and the walk's buffer of tokens peeked, its
  two regimes and the hundred lines that moved between them are gone.
  Where the emitted scanner refuses a document the batch is filled by
  the byte engine up to the failure, once, where it was a second source
  the walk pulled from. 7% to 18% fewer instructions for events on
  every document but one of a megabyte of path data, 2%.
- **JSON's reader** holds a `Batch` where it held a source and a token
  pushed back: a peek is a read and a push-back is an index. 1% to 4%
  fewer instructions on every typed row and every tree.
- `TokSource` is deleted, nothing being on it.

Neither uses the emitted `Reader`: they ask the grammar by `steps`,
positions as types, which is the stronger way and the older, and a
grammar now has two ways to be asked. The emitted reader is the one
with nothing to learn; whether `steps` should stand on it is open.

## Not done

XML's streaming walk reads windows of an input that is not all there,
which no `Lookahead` is; it keeps its own token fetch.
