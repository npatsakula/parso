# The fused walk — design note

> **As the code stands (November 2026).** This note records the ladder of
> token sources that was climbed and measured. Only its winner is in the
> tree: the fused cursor, the mask source and the batch source over `lex`
> were deleted in dffc9a0, and the reader (`parso_json::Reader`) runs over
> the structural scan alone. The numbers are in BENCHMARKS.md.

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

`skip_value` (unknown fields) runs the grammar's recognizer for `value`
over the cursor's kinds (it counted depth before, and let malformed
values through) — each skipped byte touched exactly once (same total
bytes as the scanner's pass over them; no re-walk).

## Rungs

1. **The cursor** — data-driven primitives (`first_kind` dispatch,
   `scan_value` by DFA longest-accepting, `scan_delimited` from the
   shape bytes, ws skip, depth-count skip), the path stack. Gate: a
   hand reader over ONLY cursor primitives equals the batch read over
   the corpus (values, verdicts, error offsets with paths). **Landed**
   (cf226e3), then made compiled through the `Scanner` trait
   (e51770e, rung (b) 40bd6df).
2. **Pull-mode derive** — the lowering emits cursor pulls; the batch
   sources stay for events/DOM/`read_entries`. Gate: the fused
   differential — `read` fused vs batch over the corpus and traps,
   values + verdicts + error offsets equal; perf gate ≥ 8% on the
   bench doc (the Cow read is the bar). **Landed twice over**: the
   differential is green and full-error (fused-vs-batch, offsets and
   messages), and the register protocol rung (fb83640) put every
   pairing at its best ever — derive-over-batch 1.626 ms String /
   1.363 Cow, fused 2.176. But the fused tier itself FAILS the perf
   gate: it trails the batch pairing by ~0.55 ms, exactly the
   per-token scan shape (inline `scan_at` + `skip_ws` ≈ 0.85 ms —
   call, ws loop and dispatch per token) against the bulk SoA pass
   (0.53 ms). For resident full-document typed reads the batch
   scan-then-walk shape wins; the fused tier's win case is work that
   does NOT visit every byte (partial reads, skip-heavy schemas) and
   streaming.
3. **`read()` switches** — fused becomes the default resident entry;
   `StructuralSource` stays public (consumers wanting the batch).
   **Refused with receipts** per the gate above: `read()` ships the
   batch pairing (now at 1.626 ms — 46% faster than the morning's
   3.04, within 7% of the hand reader's 1.51).
4. **`read_entries` retires** — it becomes a derived instance or
   deletes; the merge the architecture statement called for.
   **Deferred**: the hand reader still leads the derive by 7% and
   remains the parity oracle; it retires when a fused or derived tier
   beats it, not before.

## The register protocol (the rung the asm forced)

The pull ABI was the ceiling: `Result<Option<Spanned>>` is a ~40-byte
enum returned through memory (sret) — per token, one outlined call,
four store→load round-trips, two tag checks, where the index-mode
floor keeps `(start, end, kind)` in three scalar loads. The raw tier
(`Tok { kind: u8, start: u32, len: u32 }`, `TK_END` = 255 for
end-or-stuck, the failure recorded in the source and surfaced once by
`tok_err` — simdjson's validate-at-read in our spelling) removed it:
`Try::branch` fell from 27.5% of the profile to 4%. Receipts in
BENCHMARKS.md.

## Non-goals (recorded)

Streaming stays the `Step` tier's business (the fused cursor is
resident-input). The SIMD discussion reopened after rung (b) and
closed with receipts (BENCHMARKS.md): the contract half was already
landed (sticky errors ARE validate-at-read), the kernel half —
`MaskSource`, classify once + lazy mask pulls with the simdjson
unread-fields contract — measured parity at short tokens and 14–16%
over the compiled pull at 4 KiB+ spans, but the batch pairing's SWAR
string arms run at 10–13.5 GiB/s on string-heavy documents, faster
than the classify kernel itself. The compiled arms already contain
the SIMD-class tricks; the mask tier stays feature-gated for the
streaming/partial-read contract, and the engine question is closed.
