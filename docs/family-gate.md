# Fix (b): the prefix-family structural gate — design note

Goal: let shared-first-byte token families (XML's `<`-family) qualify
for the structural emission (json-class 1.5–2 GB/s vs today's 266–339
MB/s automaton path). Design settled 2026-10-30:

- **Dispatch trie**, not flat first-byte match: group tokens by first
  byte; singleton groups emit as today; a shared-prefix family emits
  nested match arms (XML needs depth 3: `<` → `!` → `-`/`[`).
- **Priority ladders**: each family arm tries longest candidate first;
  on local failure falls back to shorter family tokens exactly like
  maximal munch (the SQL-`''` escape/close fallback generalized one
  level up). Degraded lex must stay byte-identical to the tables —
  the structural-vs-lex differential is the acceptance bar.
- **Run arms are branchless class runs, never needle bodies** (the
  needle-cap probe's corollary: SWAR past ~3 needles loses to a table
  load; dsl/emitted's class walk is the model at ~960 MB/s).
- Gate requirements: trie depth ≤ ~4; leaves are Lit/Run/Delimited/
  Staged shapes; suffix languages under a shared prefix pairwise
  disjoint (same check, applied to suffixes).
- Surface: `structural_arms` returns family arms; the macro emits
  nested arms; `kind_at` walks the trie (or second-level table);
  a reference family scanner joins scan/scan_delimited/scan_staged
  as the compile-time oracle.
- Verification: structural-vs-lex byte-exact over trap corpora
  (xml's especially: `<a/>`, `<!x`, `<!--a--->`, `'''`-style ladders);
  perf gates same-session A/B on xml/lex + json regressions (json's
  gate result must not change).
