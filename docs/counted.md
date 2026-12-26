# Counted lexers — design note

How parso reads a format whose tokens say how long they are and how many
things follow them: MessagePack first and then CBOR, built November 2026.
The code is `parso-core/src/counted.rs`, the DSL `parso-macros/src/bytes.rs`,
the formats `parso-msgpack` and `parso-cbor`.

## The problem

A length-prefixed format is not regular and not context-free as its bytes
stand. `str16` is a tag, two bytes of length, and that many bytes: a regex
can't follow a number it has just read. `array16` is a tag, a count, and
that many values: a grammar can't count to a number in a token, every rule
being of fixed length and every decision being on a token's kind.

The first design sent every such form to a walker written by hand, which
is most of a real document. A counted symbol in the grammar's IR would have
gone through the LR builder, FIRST and FOLLOW, the ambiguity proof, the
forest, the printer, `skip`, `steps` and the tree.

## The decision: the lexer counts

A moded lexer already keeps a stack. A counted lexer keeps one of counts.

A token is a **header**, a regex over bytes, and what follows it:

- nothing: the header is the token;
- `bytes(n)`: `n` more bytes, part of the token, taken in one step;
- `items(n)`: `n` tokens, and then a token of no bytes, the **end**.

`n` is read from the header: its first byte under a mask (`tag & 0x0F`),
or its last one, two, four or eight bytes big-endian (`u8`, `u16`, `u32`,
`u64`), times a constant and plus a constant; or it is a constant alone. A
map of `n` pairs is `2 * n` items; an extension of `n` bytes is `n + 1`
with the byte of its type; a CBOR tag is `items(1)`, the one value it is
of, its number being bytes of the header that no count reads.

A token that opens items pushes a frame. Every token inside counts one in
the innermost frame, a nested container when it closes. A full frame is
popped and an end token handed out where its last item stops. So

```
[1, [], {2: "a"}]   lexes as   Array Int Array End Map Int Str End End
```

and the grammar over it is an ordinary one:

```
rule value { …, Array value* End = "array", Map pair* End = "map" }
rule pair  { value value = "pair" }
```

## A container that says no count

CBOR has a second way to write each container, and each string: an opening
that says no count, the items or chunks, and a byte of its own, the break,
`0xFF`. That is a bracket, and brackets are what the grammar already reads;
what was missing is that the lexer, which counts the break's container as
one item of the container around it, knew of it.

So an opening may be `items(..)`, and the end token may have bytes:

```
Array     = [0x80..=0x97] items(tag & 0x1F) | … | 0x9B items(u64);
ArrayOpen = 0x9F items(..);
end End = 0xFF;
```

`items(..)` pushes a frame owed more items than any input has, the number
the top level is owed, so an item in it is counted like any other and never
fills it. The break pops that frame and is handed out as the **end token**,
a byte long this once, and counts the container in the one around it. A
break where the innermost frame counts its items, or where none is open, is
an error at the break; input that ends first is an error at the opening.

In the lexer the two are not cases of their own. What follows a header is
one of three things, and a token is read by a `match` on them that is in
line wherever a token is taken; with two more arms every MessagePack row
of the lab was 5% to 20% more instructions, a format that has neither. So
`Then::OPEN` and `Then::CLOSE` are counts no form can have, ones multiplied
by zero, which read as a container of no items: the one branch that is
already the rare one looks for them, and the rest is as it was.

The grammar says both the same way, `Array value* End` and `ArrayOpen
value* End`, and a string in chunks is `TextOpen Text* End`, so that a chunk
is a string of its own kind and one that says its length is the grammar's
to say and no reader's. The two openings are two kinds because a typed read
has to know which it has: one is a count to read by, the other a loop to
the end token.

Nothing on the grammar side changed its logic. MessagePack is LR(1) by
`certify` and one token decides every choice, so its `skip_value`,
`choose_value`, tree and `parse` are the ones every grammar gets.

## What is checked at construction

There is no whitespace and no separator between tokens, so the checks that
lean on one are replaced:

- no header matches the empty string;
- no two forms' headers match the same bytes;
- the headers are a **prefix code**: for every pair, and a header with
  itself, `H·Σ⁺ ∩ H' = ∅`. Where one token ends then never depends on what
  follows it;
- a count's field lies inside every string of its header;
- `items` needs an end token declared, and no regex produces it but the
  one given as its own bytes, which `items(..)` needs and nothing else may
  have.

All by the operations the six checks of a char lexer already use.

## What is checked at run time

- A count the input can't hold is refused at its token, before anything is
  sized by it: an item is at least a byte, so `array32` of four thousand
  million in five bytes is `TruncatedItems { offset: 0, missing: … }`. A
  count of eight bytes is held under what `times` and `plus` could carry
  past a `u64`, every such number being more than any input holds.
- Nesting is a heap stack with a limit, 512 by default.
- Input past four gigabytes is refused: a span is two `u32`.
- `print` joins the tokens' bytes and takes the result only if it lexes
  back to the same tokens, so a count that is not the number of items
  before its end is refused, and print still implies lex.

## The DSL

```rust
parso::lexer! {
    pub bytes Frames {
        Nil   = 0xC0;
        Int   = [0x00..=0x7F] | 0xCC any | 0xCD any{2};
        Str   = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16);
        Array = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16);
        Map   = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16);
        end End;
    }
}
```

Atoms are `0xC0`, `b'a'`, `b"PK"`, a class `[lo..=hi]`, negated by `^`, and
`any`, with groups, `|`, `* + ?` and `{n}`. `ws` and `mode` are refused by
name. `parser!` takes `pub bytes name { … }` with rules after the tokens; a
token that is one literal, and the end token, are exact terminals under
their own names, the rest payloads whose text is the token's bytes.

## Speed

Two facts of a lexer, neither of a format:

- **A first byte settles a header** when every form's header is a tag and
  then a fixed number of bytes of any value. `CountedLexer::first_bytes`
  decides it by derivatives, and then the scanner is one table of 256 rows,
  kind, header length and what follows, emitted as a static: a token is one
  lookup. Where a first byte doesn't settle, `ab` beside `ac`, the scanner
  is the byte engine's automaton.
- **Most tokens open nothing and fill at most their own container.**
  `Cursor::next_plain` takes those, an end already owed and an empty
  container, with no call, and is inlined where
  a token is taken; `next_token` takes the rest and every error.

A reader keeps one token lexed ahead, so what a value is is a field's
read: `counted::Ahead`, which `lexer!` gives every byte lexer as
`Ahead`, and the grammar's `Reader` stands on; see docs/reader.md.

## A reader may waive an end

An end token says a count is spent, which a reader that took the count
from the opening knows already. `Cursor::waive_end`, after an opening,
marks its frame: the lexer counts the container's items as before and
closes it where its last item stops, and hands out no end for it. Depth,
what the container is to the one around it, and every error with its
offset are what they were; the one difference is the token not handed
out. A container of no items has its end owed already, so that end is
taken as a token, by `Ahead::open`, which does one or the other.

So a typed read is `begin_array`, a count, and that many values, with
nothing to close; what skips a value nobody reads is still the grammar's
recognizer, over frames that are not waived, ends and all.

A container of no count has none to waive by: CBOR's reader gives `Items`,
a count or the fact that there is none, and `more` either counts one down
or looks for the end token and takes it. One loop reads both, and it is
the loop `parso_derive::record` emits for MessagePack too, whose `more`
is a number counted down.

## What it costs

A container still costs a frame pushed and popped where a reader that
counts for itself keeps a number in a register, and a token is a row
looked up where such a reader is a `match` on the tag. On documents of
many small containers, arrays of two floats, maps of small integers,
that leaves a typed read at about 0.8 of `rmp-serde`; on the rest it is
level or ahead. BENCHMARKS.md has the figures.

## Not done

Streaming input: a `bytes(n)` token is known to end `n` bytes on, so the
`Step` protocol of docs/streaming.md has what it needs, and nothing drives
it yet. Frames by extent in bytes (BSON, protobuf) fit the same stack and
are not built. A grammar's printer writes the end token as no bytes, so a
tree of a container that said no count prints as nothing that lexes back;
the formats' writers say counts and are not it.
