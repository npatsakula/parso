# Counted lexers — design note

How parso reads a format whose tokens say how long they are and how many
things follow them, or for how many bytes: MessagePack first and then CBOR,
built November 2026, and after them the containers that say a length.
The code is `parso-core/src/counted.rs`, the DSL `parso-macros/src/bytes.rs`,
the formats `parso-msgpack`, `parso-cbor`, `parso-bson`, `parso-der` and
`parso-protobuf`.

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
- `items(n)`: `n` tokens, and then a token of no bytes, the **end**;
- `extent(n)`: tokens for `n` bytes, and then the end.

`n` is read from the header: its first byte under a mask (`tag & 0x0F`),
or its last one to eight bytes big-endian (`u8`, `u16`, `u24`, `u32` …
`u64`) or little-endian (`u16le` … `u64le`), or the varint it ends with
(`varint`), times a constant and plus or minus a constant; or it is a
constant alone. A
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

## A container that says its length

BSON's document, a DER sequence, a chunk of a media file: a header, a
number of bytes, and whatever tokens those bytes are. `extent(n)`:

```
Seq = 0x30 extent(u8) | 0x30 0x82 extent(u16);
Sub = 0x03 [^0x00]* 0x00 extent(u32le - 4);
```

The frame of such a container counts nothing. What it has is where it
stops, and the cursor keeps that as the end of the input it looks at: its
`input` is the whole input cut at the innermost such container's end, and
the whole is kept beside it. So a token is looked for and measured against
the container's end by the code that looked for it and measured it against
the input's, the container closes where the cursor finds itself at the end
of what it looks at, and that test was there already. A lexer with no such
container reads a token by the instructions it did.

An end is handed out where the bytes stop, with no bytes of its own, and
the container is one item of whatever is around it, as a counted one is.
The two nest either way. A token that would run past the container's end,
or a counted container still owed an item there, is `Overrun` at the
token; a length that the input can't hold is the input's, `TruncatedBytes`
at the opening; and a length that counts the bytes it is written in and
says fewer, `u32le - 4` of three, is `TooShort`.

### The top form

BSON's document is a length and its elements, and the length is under no
tag: four bytes of anything, which as a form among the others would be the
start of every one of them. It is not among them. It is what stands
outside every container, where the forms stand inside one:

```
top Doc = extent(u32le - 4);
```

The input is then documents one after another. To the cursor the top
level under a top form is a container of no bytes, so the same test stops
it there, and what it does there, out of line, is read the top form.

### Counts that are no big-endian field

A little-endian field and a varint are two more ways to read a count,
and with `extent` three more cases in the code a token is read by. Written
out as cases they cost MessagePack and CBOR 15% to 27% more instructions a
token, formats with none of them; 13% with the row of the first-byte table
kept at eight bytes, the constant added a byte with its sign and not two.
So, as with the container of no count, they are not cases: a little-endian
field and a varint are widths no field has, `CountFrom::little`,
`CountFrom::VARINT`, and a container of bytes is a count multiplied by
zero, `Then::extent`; and a lexer says of itself whether it has any,
`Headers::RICH`, a constant, so that the test for them is no instruction in
a lexer that has none. `lexer!` says it.

## Bytes a reader enters

A protobuf field of bytes is a string, or numbers packed, or a message,
and its header says which of them no more than a string's does: the
schema does, which is the reader's. So to the lexer it is `bytes(n)`,
one token, and passed over as one. A reader that knows the bytes for a
message **enters** the token, `Ahead::enter`: the cursor goes back to
where the bytes start, and they are the input, cut where they stop as it
is cut at a container's end, with no token past them, as at the end of
everything, until the reader **leaves**, `Ahead::leave`, which it can
where they are read to their end and nowhere before.

It is the frame of a container of bytes with its end waived, the two
bits that were there, so a token in it is found and held to its end by
the code that was there too: one that runs past is `Overrun`, and depth
is the cursor's to limit. No end token is handed out, so the grammar is
the format's and nothing more, `message = field*`, and a message in a
message is read by the rule the outermost one is. The token was an item
of whatever it stood in when it was lexed, and is not counted again.

## What is checked at construction

There is no whitespace and no separator between tokens, so the checks that
lean on one are replaced:

- no header matches the empty string;
- no two forms' headers match the same bytes;
- the headers are a **prefix code**: for every pair, and a header with
  itself, `H·Σ⁺ ∩ H' = ∅`. Where one token ends then never depends on what
  follows it;
- a count's field lies inside every string of its header, and a header
  read for a varint ends in a byte with no high bit;
- a top form is a container of bytes and a prefix code by itself;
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
`any`, with groups, `|`, `* + ?`, `{n}` and `{..n}`, up to that many. `ws` and `mode` are refused by
name. `parser!` takes `pub bytes name { … }` with rules after the tokens; a
token that is one literal, and the end token, are exact terminals under
their own names, the rest payloads whose text is the token's bytes.

`let name = [^0x00]* 0x00;` names a part of a header, as in a char lexer:
a later line says `name` where it would say the expression. A header whose
first byte doesn't settle its length, BSON's tag and then a name up to a
zero byte, is found by the headers' automaton printed as code, so write
what follows a header of a known width as a count and not as bytes of the
header: `0x01 name bytes(8)` is the name's run and one step, where
`0x01 name any{8}` is eight states more. On BSON's documents of numbers
that was half the scan (BENCHMARKS.md).

A field said by itself is bytes more, any bytes: `0xDA bytes(u16)` is a
header of three. `last` before it is the same field in the bytes the
header was written with, so that they can be said with their classes:

```
Prim = id [0x00..=0x7F] bytes(last)
     | id 0x81 [0x80..=0xFF] bytes(last)
     | id 0x82 [0x01..=0xFF] any bytes(last u16);
```

DER's length, which is written one way: under 128 in its byte, and
otherwise in the fewest bytes with no zero before them. A long form of a
short length is then no token, and no reader has to ask.

## Speed

Two facts of a lexer, neither of a format:

- **A first byte settles a header** when every form's header is a tag and
  then a fixed number of bytes of any value. `CountedLexer::first_bytes`
  decides it by derivatives, and then the scanner is one table of 256 rows,
  kind, header length and what follows, emitted as a static: a token is one
  lookup. Where a first byte doesn't settle, `ab` beside `ac`, a name up to
  its zero byte, a varint, the scanner is the headers' IR,
  `CountedLexer::headers_ir`: its automaton printed as code as a text
  lexer's is, a state a block and a run its way (docs/runtime.md), or,
  for headers that are a prefix code with no run in them, DER's and
  protobuf's, walked by a table a byte made of it, which was measured the
  faster on protobuf's documents; the IR a constant beside it for the
  error: that scanner is a type of no size and
  nothing is built at run time. An automaton past the state limit, or
  more than 255 forms, is the same IR, `counted::ByIr`, walked by its
  tables: nothing is built there either. The headers abut, so the IR's
  whitespace is none. `lexer()`, the
  reference the scanner is held to, is built and checked on each call.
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
it yet. Bytes entered where the token was the last item of a container
that counts its items: that container's end is owed and would come
first, and no format here has the two together. A grammar's printer writes the end token as no bytes, so a
tree of a container that said no count prints as nothing that lexes back;
the formats' writers say counts and are not it.
