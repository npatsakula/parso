# Streaming — design note

> **As the code stands (November 2026).** Where this note sends
> value-dependent lengths (`str16`, `array16`) to a reader rung over the
> `Step` protocol, they went to the lexer instead: a counted lexer follows
> lengths and counts itself, docs/counted.md. MessagePack is not streamed
> yet; the note below is otherwise as it was written.
>
> **Later the same month.** The formats on the counted lexer are read
> from a stream now, and by no `Step`: a value is read off the front of
> a buffer, or the buffer is said to be short. The last section,
> "Values off the front of a buffer", is that.

How parso parses when the input is not resident memory. Anchored
2026-10-31, after the middle-end round; the reader rung for msgpack
and the walker round's borrowing tiers both build on this contract.

## The problem

`Event<'a>` borrows from `&'a str` — the whole document must be
resident. A stream (file, socket) has no `'a` to borrow from, a token
can straddle any chunk boundary, and the six construction checks put
no bound on token length (a 2 GB CDATA block is one token). The
design question is what borrows mean over a sliding window — and who
owns the sliding.

## The decision: no hidden memory management

**The type-level interface is the design** (the maintainer's
directive, recorded): streaming vs resident is a difference in the
*caller's* data source and consumption strategy, which the programmer
knows and controls explicitly. The parser owns no buffer, no growth
policy, no invalidation bookkeeping. Borrowing is per-call and in the
signature; the borrow checker enforces validity; every convenience
(driver loops, adapters) sits *above* the primitive, never inside it.

## The two signatures

Stage 1 — pure offsets, no borrowing at all:

```rust
enum Step {
    /// One maximal-munch token; positions are stream-absolute.
    /// (`kind` is `usize` — the runtime tier serves grammars beyond
    /// the structural gate's 254-token cap.)
    Token { kind: usize, start: u64, end: u64 },
    /// A token was still live at the chunk edge: keep the bytes from
    /// `carry_from` (the token's start), obtain more, call again with
    /// the same `base`. The caller's only obligation.
    NeedInput { carry_from: u64 },
    /// Everything consumed (`last` chunks only).
    Done,
    /// No token starts here; the same error the resident engine
    /// reports, with a stream-absolute offset.
    Stuck(LexError),
}

/// One step over one chunk. `base` is the stream offset of
/// `chunk[0]`; `pos` is the stream-absolute cursor (kept by the
/// caller, inside `base..=base + chunk.len()` — the engine stays
/// stateless and reusable across documents); `last` says no more
/// input will ever arrive (EOF semantics — unterminated tokens
/// degrade exactly as the resident engine degrades them at end of
/// input).
fn scan_step(&self, chunk: &[u8], base: u64, pos: &mut u64, last: bool) -> Step;
```

Stage 2 — events borrow the window, per call:

```rust
fn next_event<'b>(
    &mut self,
    window: &'b [u8],
    base: u64,
    last: bool,
) -> Option<Result<Event<'b>, Error>>;
```

Because the window is a *parameter*, not parser state: the returned
`Event<'b>` borrows the caller's own buffer, and the next call needs
`&mut self` — so an old event must be dropped or copied before the
next pull. Invalidation is the borrow checker, not a documented
contract. A text run that would cross the window edge returns
`NeedInput` one level up (the same protocol, reused).

## The one rule the engine owns

Not memory management — protocol semantics: **a token live at the
chunk edge means "retry from `carry_from` once more bytes exist."**
Maximal munch is a pure function of (bytes, start), so re-scanning a
straddling token from its start with a longer slice is exactly
correct, costs at most 2× on boundary-adjacent bytes, and needs no
resumable-state machinery inside the scanner. Whitespace at a chunk
edge needs no carry: ws produces no tokens, and a token beginning in
the next chunk starts there regardless.

Unbounded tokens are the caller's policy, not the engine's: grow the
window (sane documents fit KBs), or fragment at the event layer
(`CdataChunk`-style) for pathological ones. The engine guarantees
progress: `carry_from` is the earliest open token's start.

## What each consumer does

- **Resident** (`&str`, today's API): unchanged — one window, `base
  = 0`, the batch, DOM. The degenerate case of the same contract.
- **Streaming**: own a buffer, call `scan_step`/`next_event`, on
  `NeedInput` keep the tail from `carry_from`, refill, re-call.
  Window size, reuse, growth — all caller choices.
- **Owned / arena consumption**: a caller-side conversion
  (`ev.to_owned()`, a bump arena) or an adapter we *provide* above
  the primitive. Never a parser mode.
- **Async**: a driver trait away — the primitive is pull-based and
  allocation-free; a `Read`/async adapter is sugar.

## Composition

- The walker round's borrowing tiers carry over verbatim: the
  entity-free text rejoin borrows `window[first..last]` — `'b`
  instead of `'a`.
- msgpack's reader rung (value-dependent lengths: `str16`, `array16`)
  consumes the same `Step` protocol over the raw alphabet — read the
  length field from a token, then drive the window until the counted
  body is co-resident.
- Print∘lex round-trips unchanged: the printer copies token bytes out
  as it walks; offsets are irrelevant to it.

## Memory

Resident today: the input plus the span batch (~9 bytes/token — the
bench document is 2.25 MB in, ~4.5 MB of spans). Streaming: a window
bounded by the largest open token plus run lookahead — KB-scale for
real documents, and zero parser-side allocation by construction.

## The rungs (all landed, 2026-10-31)

1. **`scan_step` on the byte engine** — the maximal-munch walks carry
   edge liveness; the acceptance differential drives thirteen
   adversarial chunk sizes over 209 documents × three grammars
   against `lex_str`, both stuck flavors pinned.
2. **The event adapter** — `Xml::events_stream()` / `next_event_step`
   with Tier-2 borrowed text riding the window; the differential
   drives nine chunk sizes over the whole xml corpus and traps. On
   its way to green it caught five streaming divergences and one
   resident bug (2a's probe swallowing an entity-first run's leading
   entity raw) — the differentials keep paying for the architecture.
3. **The driver as an adapter** — `examples/stream_file.rs`: a `Read`
   loop over a caller-owned 8 KiB window with keep-and-grow, one
   println per event. Not library surface, on purpose.

The emitted batch path stays resident-only; streaming rides the
runtime tables tier. An emitted streaming variant remains a measured
question for later, not an assumption.

## Values off the front of a buffer (2026-11-15)

What a socket or a pipe carries is most often values one after
another: MessagePack or CBOR messages, BSON documents, DER values, an
HTTP head and then a body. Each is small beside the stream, and a
reader of one needs no window that slides inside a token. So nothing
here keeps a parser between two calls, as the decision above has it:

```rust
pub fn read_prefix<'i, T: Read<'i, F>>(input: &'i [u8]) -> Result<Prefix<T>, Error>;
pub enum Prefix<T> { Value(T, usize), Needed(usize) }
```

The value and how many bytes it took; `Needed(n)` where the input ends
before the value does, `n` the bytes the value needs at least from the
buffer's first; an error where the bytes that are there are no value.
(Before 2026-11-17 it was `Option<(T, usize)>`, `None` for both kinds of
short.) `parso-msgpack`, `parso-cbor`, `parso-bson` and `parso-der` have
it, and `parso-http` is nothing else, `request` and `response`.

**How a read knows it ran out.** A typed read fails in one place, a
token asked for that is not there, `Reader::refused`. A lexer says of
itself whether none is there because the input ended,
`Lookahead::starved`: at the input's end, inside a header, inside a
token's counted bytes, inside a container owed more items or bytes. The
reader remembers that it was asked there, `Reader::ran_out`, and
`read_prefix` turns the error of such a read into `None`. An error that
came first is an error: a wrong value in a message that is also cut is
said when it is met. No reader was changed for it and none can forget
to, the fact being the lexer's.

**What it asks of a format.** That a value's end is in its own bytes,
and that a token which is whole cannot go on. The counted formats say a
length or a count before what it is of, and no header is the start of
another. An HTTP head is lines, a line a token that ends at its newline
and holds none. A format without that, a number in JSON at the end of a
buffer, a protobuf message, which ends where its bytes do, has no
`read_prefix`: lines of JSON are framed by their newlines, and a
protobuf message by whatever length was put before it.

**The loop.** `parso::stream::Buffered<R: Read>` (in parso-core, `parso_core::stream`) keeps the bytes:
`next(|bytes| read_prefix::<T>(bytes))` gives the next value, asking the
source for more until it has the `n` of `Needed(n)`, dropping what a
value took. Its errors are `parso::Error`s with their bytes counted from
the stream's first (`Error::shifted` by what the values before took):
the format's, the source's as `ErrorKind::Io`, `Eof { More }` where the
source ends inside a value. `max_message` (64 MiB unless
`with_max_message` says) bounds a value: a `Needed` past it, a length a
header says or bytes that reach it with no end, is `ErrorKind::Limit`
at the value's first byte, and nothing more is read for it, the source
asked for no more than the limit's bytes. `bytes`, `more`, `consume`
and `offset` are the same by hand, for a value that borrows.

**Async.** With the `tokio` feature (off by default, `tokio =1.52.3`
pinned, `io-util` only), `Buffered<R: AsyncRead + Unpin>` has
`next_async` and `more_async`: the same loop, the same steps (one
`turn` that reads what is kept, one `space` that makes room), only the
source awaited. A future dropped between two reads of the source loses
nothing: what came is kept in the buffer and the next call reads from
it. Held to by a socket that gives a byte a read and is pending before
each.

**What it costs.** A value is read again from its first byte each time
as many bytes as it needs have come. A BSON document, a DER value or a
protobuf message under its length is read at most once a byte of its
header and once whole, however many pieces it comes in (the facade
check's socket test, a byte a read: at most five reads a BSON
document, four a DER value, three a protobuf message). MessagePack and
CBOR say counts of items, not bytes, so a container is read again at
each item; a string in one is waited for whole. For a value of
megabytes of small items over a slow link it is the case for a parser
that keeps its place, which is not built.

**A refusal can be late.** The lexer knows no place in the grammar. A
line cut at `Ho st` is no header, but it may yet be a request line, so
it is waited for and refused at its newline, where `httparse`, which
knows a header is due, refuses at the space. The same inputs are
refused. What bounds a head is `parso_http::HeadLimits` (`Parser { profile,
limits }`; `request` is under `HeadLimits::DEFAULT`, 100 headers, a head of 64
KiB, a line of 8 KiB): each is refused as soon as the bytes that are
there pass it, whole or cut, so a peer that sends headers forever is an
`ErrorKind::Limit` at 101 headers or 64 KiB and never an endless
`Needed`. What a message says of its own length is bounded by
`Buffered::max_message`, and how deep its containers nest by the
format's `Limits` (`read_with`, `read_prefix_with`).

A body of no length of its own is read the same way, kept nowhere but
in the buffer: `parso_http::Chunked` reads a chunk's line or its trailers
whole off the front (`Needed` until they are there, held to
`ChunkLimits`) and hands a chunk's data out as much as there is, so a
chunk need not fit in the buffer; it keeps only where in the body it is.

Held to: every cut of a written value is `Needed` and the whole is the
value, in each of the four formats, `Needed` exact past a BSON or DER
header and a protobuf length; whatever byte follows a value, it is
read; `Buffered` over sources that give 1 to 50,000 bytes a read; and
`parso-http` against `httparse` on generated and damaged heads cut at
every byte.
