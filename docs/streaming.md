# Streaming — design note

> **As the code stands (November 2026).** Where this note sends
> value-dependent lengths (`str16`, `array16`) to a reader rung over the
> `Step` protocol, they went to the lexer instead: a counted lexer follows
> lengths and counts itself, docs/counted.md. MessagePack is not streamed
> yet; the note below is otherwise as it was written.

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
