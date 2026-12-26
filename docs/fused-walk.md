# The fused walk — design note

Rung (2) of the runtime-cost inventory: the resident typed read pays
a two-pass tax — the structural scanner materializes a spans+kinds
batch, the walk reads it back. The merge fuses scan and walk into
one pass with tokens in registers. E1 measured the ceiling before
any machinery was built.

## The E1 probe (2026-11-01, receipts)

`parso-json/examples/fused_floor.rs` — a throwaway hand-fused reader
of the bench `Entry` (one pass, no batch, fixed keys, escape branch
never taken — a ceiling, not an implementation):

| | time | throughput |
|---|---|---|
| batch derive (`read::<Vec<Entry>>`, Cow fields) | 1.300 ms | 419 MiB/s |
| fused probe | **0.934 ms** | **583 MiB/s** |

**39% ceiling.** A real implementation keeps duplicate detection,
unknown-field skips, escape unescaping, and strict number grammar —
call the realistic target 20–30%. Well above the bar.

## Where the cost goes (why fusion wins)

The batch path touches every span twice (scanner writes, walk reads),
allocates two Vecs (~9 B/token, ~540 KB on the bench doc), and walks
structural characters through the merged-automaton transition table.
The fused path touches each byte once: structural chars dispatch
through the facts' first-kind table (O(1) each, no automaton step),
value tokens scan by their own DFA to longest-accepting (maximal
munch + grammar validation in the same walk — *not* the simd bridge's
double-walk; here the DFA walk IS the only walk), strings scan
quote-to-quote from the Delimited shape's bytes.

## The rule the implementation must keep

Hand-written mechanism, never hand-written grammar: the cursor's
scanning primitives are **data-driven from the facts** —
`first_kind(b)` (the exact productive firsts), the Delimited
open/escape bytes, the per-token byte DFAs for value spans, the ws
set. Nothing in the fused path knows json.

## The shape

```rust
/// The fused cursor: no batch, tokens in registers, a path stack
/// (per-container push/pop, the walk maintains it — cheaper than
/// the batch sources' reconstruct-on-error walk, and available
/// because the walk knows the frames as it opens them).
pub struct FusedCursor<'i> {
    input: &'i str,
    pos: usize,               // byte cursor
    pending: Option<(u8, u32, u32)>,  // one-token lookahead
    frames: Vec<Frame>,       // path stack (keys + array indices)
    facts: &'static BridgeFacts,
}
```

The derive gains a **pull-mode lowering**: the same object loop it
emits today, but the value expressions pull from the cursor
(`cur.token()` in a register, one-token lookahead) instead of index
arithmetic over arrays. Nested derived reads hand the cursor down
sequentially — no `set_pos`/`pos` sync, simpler than today.

`skip_value` (unknown fields) walks the cursor with depth counting —
each skipped byte touched exactly once (same total bytes as the
scanner's pass over them; no re-walk).

## Rungs

1. **The cursor** — data-driven primitives (`first_kind` dispatch,
   `scan_value` by DFA longest-accepting, `scan_delimited` from the
   shape bytes, ws skip, depth-count skip), the path stack. Gate: a
   hand reader over ONLY cursor primitives equals the batch read over
   the corpus (values, verdicts, error offsets with paths).
2. **Pull-mode derive** — the lowering emits cursor pulls; the batch
   sources stay for events/DOM/`read_entries`. Gate: the fused
   differential — `read` fused vs batch over the corpus and traps,
   values + verdicts + error offsets equal; perf gate ≥ 8% on the
   bench doc (the Cow read is the bar).
3. **`read()` switches** — fused becomes the default resident entry;
   `StructuralSource` stays public (consumers wanting the batch).
4. **`read_entries` retires** — it becomes a derived instance or
   deletes; the merge the architecture statement called for.

## Non-goals (recorded)

Streaming stays the `Step` tier's business (the fused cursor is
resident-input); the simd bridge question reopens AFTER this rung per
the maintainer — lazy validation and fusion interact (a fused walk
that validates value tokens by DFA as it scans already IS the lazy
contract, one value at a time — the interaction is favorable and
should be re-examined with the fused tier in hand).
