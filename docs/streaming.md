# Streaming

How parso reads input that is not in memory all at once: a socket, a pipe,
a file read in pieces. The parser owns no buffer. Whether input is resident
or streamed is the caller's choice and shows in the types: a call is handed
the bytes it may look at, and what it returns borrows them for that call
only. Driver loops and adapters sit above these primitives.

There are two cases.

## Values one after another

What a socket carries is most often values one after another: MessagePack
or CBOR messages, BSON documents, DER values, an HTTP head and then a body.
Each is read off the front of a buffer:

```rust,ignore
pub fn read_prefix<'i, T: Read<'i, F>>(input: &'i [u8]) -> Result<Prefix<T>, Error>;
pub enum Prefix<T> { Value(T, usize), Needed(usize) }
```

`Value(v, n)` is the value and the bytes it took; `Needed(n)` means the
input ends before the value does and the value needs at least `n` bytes
from the buffer's start; an error means the bytes present are no value.
`parso-msgpack`, `parso-cbor`, `parso-bson` and `parso-der` have
`read_prefix`, and `parso-http`'s `request` and `response` work the same
way.

**How a read knows it ran out.** A typed read fails in one place: when the
token it needs is not there (`Reader::refused`). The lexer knows whether no
token is there because the input ended (`Lookahead::starved`): at the end,
inside a header, inside a token's counted bytes, inside a container owed
more. The reader records it (`Reader::ran_out`), and `Prefix::of_read`
turns such an error into `Needed`. An error met before the end is still an
error. No format reader handles this itself.

**What it requires of a format.** A value's end must be in its own bytes,
and a complete token must not be able to continue. The counted formats
state a length or a count before their content; an HTTP head is lines. A
format without that, a JSON number at the end of a buffer or a protobuf
message (which ends where its bytes do), has no `read_prefix`: lines of
JSON are framed by newlines (`parso::json::lines`), and a protobuf message
by a length the application puts before it.

**The loop.** `parso::stream::Buffered<R: std::io::Read>` keeps the bytes:

```rust,ignore
let mut stream = parso::msgpack::buffered(socket).with_max_message(1 << 20);
while let Some(event) = stream.next(|b| parso::msgpack::read_prefix::<Event>(b))? {
    // …
}
```

`next` asks the source for more until it has the `n` of `Needed(n)`, and
drops the bytes a value took. Errors are `parso::Error`s with offsets
counted from the stream's start: the format's, the source's as
`ErrorKind::Io`, and `Eof` where the source ends inside a value.
`max_message` (64 MiB by default) bounds a value: a `Needed` past it, or
bytes that reach it with no end, is `ErrorKind::Limit` at the value's first
byte, and no more is read for it. `bytes`, `more`, `consume` and `offset`
do the same by hand, for a value that borrows from the buffer.

With the `tokio` feature, `Buffered<R: AsyncRead + Unpin>` has `next_async`,
the same loop with the source awaited. A future dropped between two reads
loses nothing: what arrived stays in the buffer.

**Cost.** The buffer grows by doubling what came, never to what a header
says is coming, so a header that claims 64 MiB costs the bytes that came.
Without `with_ends` a value is read again from its first byte each time
enough bytes have arrived for another attempt. A BSON document, a DER value
or a length-prefixed protobuf message is read at most once per header byte
and once whole. MessagePack and CBOR state counts of items, not bytes, so
a container of no count, or one nested in others, would be read again at
each read of the source: quadratic in its size over a slow link. Their
`ends()` walks the value's tokens as the bytes come, keeping where it
stopped (`parso_core::counted::Walk`), and the value is read once, when it
is whole: linear however the bytes come. `parso_msgpack::buffered(source)`
and `parso_cbor::buffered(source)` are `Buffered` with their `ends()`, the
way to read them off a stream. An HTTP head likewise:
`parso_http::buffered(source)` scans for the head's end once
(`parso_http::ends()`, or `ends_with(limits)` for a `Parser`'s) and reads
the head when it is whole or past a limit; `Chunked` lexes a trailer
section once its empty line has come, not at each read.

**Limits.** The lexer knows no place in the grammar, so a refusal can come
later than a dedicated parser's: an HTTP line cut at `Ho st` may still be a
request line, so it is refused at its newline. `parso_http::HeadLimits`
(100 headers, a head of 64 KiB, a line of 8 KiB by default) is checked as
soon as the bytes present pass a limit, so a peer that sends headers
forever gets `ErrorKind::Limit` rather than an endless `Needed`. How deep
containers nest is bounded by the format's `Limits` (`read_with`,
`read_prefix_with`). `parso_http::Chunked` reads a chunked body a chunk
line at a time and hands out a chunk's data as it arrives, so a chunk need
not fit in the buffer.

The tests hold that every cut of a written value is `Needed` and the whole
is the value, in each format, with `Needed` exact past a BSON or DER header
and a protobuf length; `Buffered` over sources that give 1 to 50,000 bytes a
read; and `parso-http` against `httparse` on heads cut at every byte.

## Tokens of one long input

For one document too large to hold, such as a long XML file, the lexer
works on a window that the caller slides:

```rust,ignore
// parso_core::ir::LexIr
pub fn scan_step(&self, mode: usize, chunk: &[u8], base: u64, pos: &mut u64, last: bool) -> Step;

pub enum Step {
    Token { kind: usize, start: u64, end: u64 }, // positions from the stream's start
    NeedInput { carry_from: u64 },               // keep bytes from carry_from, add more, call again
    Done,                                        // everything read (only when `last`)
    Stuck(LexError),                             // no token starts here
}
```

`base` is the stream offset of `chunk[0]` and `pos` the caller's cursor;
`last` says no more input will come. `scan_step` keeps no state: the mode is
an argument. A lexer with modes is driven with a `ModeStack` the caller
keeps, applying `stack.apply(IR.then_in(stack.current(), kind))` on each `Step::Token` and
checking the stack is back at the base on `Step::Done`.

The engine's one rule: **a token still open at the chunk's edge means
"call again from `carry_from` once more bytes exist"**. The longest match
is a function of the bytes and the start, so scanning a straddling token
again from its start with a longer chunk gives exactly the resident result;
the mode stack changes only when a token completes, so a retry is exact for
moded lexers too. Whitespace at an edge needs no carry. A token has no
length bound, so how large the window may grow is the caller's policy.

XML builds its streaming events on this: `Xml::events_stream()` gives a
`StreamEvents` whose `next_event_step(window, base, last)` returns events
that borrow the caller's window, and `Xml::events_reader(src)` gives a
`ReaderEvents` that reads from any `std::io::Read` through a window it owns
(`with_window`, `with_max_window`). `parsers/xml/parser/examples/stream_file.rs`
drives a file through a fixed window.
