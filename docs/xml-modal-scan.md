# XML as a modal scan: a proposal

Status: built. All 8 real files read, with events equal to quick-xml's. What happened is
under [Outcome](#outcome). The sections before it are the proposal as written, and its
numbers are from a throwaway prototype.

## The problem

`parso-xml` refuses 5 of 8 real files. `huge.xml`, `rpm_other.xml`, `large.plist` and
`sample_rss.xml` have bare quotes in text, and `gigantic.svg` has a `<!DOCTYPE`. These
are documented choices, and they follow from one thing: **one token set has to describe
both text and tags.** `'` has to start a quoted value in a tag, so it can't also be text.

Bare `>` and exact whitespace in text fail for the same reason. The rule in `lib.rs` says
a lone quote token is what check 5 rejects, and that's right for one token set.

## The proposal

Text and tags have different rules, so give them different modes. `lexer!` has had a mode
stack since `ccd6d89`, so this stays inside the reversibility laws instead of leaving them.

```text
main     (ws)  Lt => push tag, Comment, PI, Doctype
tag      (ws)  Word, Eq, AttrDq, AttrSq, Gt => goto content, SlashGt => pop
content  (raw) Text = [^'<' '&']+, Entity, Comment, Cdata, PI,
               Lt => push tag, LtSlash => goto close
close    (ws)  Word, Gt => pop
```

- Bare quotes and `>` are ordinary `Text`, so no special case is needed.
- `[^'<' '&']+` is one token per text run rather than one per word.
- `<!DOCTYPE` was out of scope because internal subsets nest, which no regular token set
  can follow. A mode stack can. It would be skipped, not interpreted, so `&nbsp;` from a
  DTD stays an error.
- The stack mirrors the element nesting, though end-tag names stay the walk's to check.

## What the prototype shows

The prototype is 100 lines of hand-written safe Rust in this shape, using `find_any_of`,
with a batch of spans and kinds like the emitted scans. MB/s, 41 passes, one layout:

| | modal | `lex` | `structural` | quick-xml events | tokens, modal / today |
|---|---:|---:|---:|---:|---:|
| `gigantic.svg` | 18,139 | 1,405 | 11,149 | 25,995 | 5,606 / 5,180 |
| `sample_rss.xml` | 4,174 | refused | refused | 3,238 | 13,489 / – |
| `medium.svg` | 3,227 | 968 | 3,322 | 3,577 | 10,329 / 9,719 |
| `rpm_other.xml` | 3,044 | 1,015 | 1,969 | 2,628 | 2,056 / 2,968 |
| `libreoffice_document.fodt` | 2,253 | 1,040 | 1,941 | 1,960 | 6,749 / 7,039 |
| `large.plist` | 2,207 | refused | refused | 1,174 | 62,062 / – |
| `rpm_primary.xml` | 1,841 | 1,186 | 1,729 | 1,470 | 3,615 / 3,598 |
| `huge.xml` | 1,091 | 1,028 | 2,076 | 1,897 | 91,498 / 82,215 |

**All 8 files scan.** Note what this does and doesn't show. quick-xml's column does less:
it doesn't tokenize inside tags until asked, so these aren't like for like. The prototype
checks less than the real lexer will (entity names, for one), and acceptance was compared
with quick-xml's only as pass or fail, not token by token. `huge.xml` loses because every
whitespace run between elements becomes a token and goes through `find_any_of` for a few
bytes, and the emitted version would need to do better there.

## What it costs

1. **`goto` is new.** `>` in a tag has to replace `tag` with `content`, and push and pop
   can't express that without growing the stack on every element. It is a pop then a push,
   so I expect check 5's generalization to cover it, but that has to be proven in
   `docs/lexer-modes.md`, not assumed.
2. **Moded lexers have no emitted tier yet.** They run on a runtime table engine, with no
   planner path, no `structural` and no `Scanner`. All of the speed above depends on
   building one, and that is the bulk of this work: `plan_over` per mode, `ScanDecisions`
   per mode, emission as a `match` on the mode. **It helps every moded lexer**, not only
   XML, and this is the kind of general refactor that pays for itself. It is also where this
   could fail: dispatching on the mode per token may cost more than I assume.
3. **The token set changes,** so `grammar!`, `print_tokens`, the bridge, the streaming walk
   and the tests that pin today's rejections all change. Those rejection tests are a record
   of a decision this reverses, so they should be rewritten knowingly.
4. **Printing changes shape.** Text in a raw mode round-trips exactly, so `print` re-lexes
   and refuses what wouldn't survive. That is stricter than today's normalizing print, and
   more honest.

## What I rejected

- **Add a lone `Quote` token and let the walk treat quoted tokens in content as text.**
  It's about a day of work and makes the same files read, but it has to switch off check 5
  for `XmlLex`, which gives up the property the lexer is built around, and text stays
  word-by-word.
- **Only `Quote`, with no quoted-value tokens, and slice values out of the input.** It
  passes check 5, but a long attribute becomes many tokens, which undoes the DFA skip, and
  printing would change attribute values.
- **A second lexer only for the read path.** Reads would accept what `validate` refuses,
  and the walk-versus-grammar differentials stop meaning anything.

## Steps, each with its own gate

1. `goto` and its proof, with the existing mode tests extended.
2. An emitted tier for moded lexers, on the existing `tests/modes.rs` lexers, compared
   against the runtime engine by the differential. **Stop here if mode dispatch eats the
   gain.** This step is useful even if XML never moves.
3. The XML token set in modes, the walk and grammar moved over, and rejection tests
   rewritten. Receipt: all 8 real files read, events compared with quick-xml's token by token.
4. Typed numbers re-measured on all 8 files, which they currently can't be.

## Decisions for you

1. **Modes, as above?** I recommend yes, even though it's the largest option, because it
   removes the cause rather than patching over it and the emitted tier helps other lexers.
2. **Should text keep collapsing whitespace?** With a raw `Text` token, exact text becomes
   possible. XML itself keeps whitespace, and quick-xml does too. I'd make exact text the
   event default and drop runs that are only whitespace between elements when reading
   typed values, but it changes what existing callers see.

## Outcome

The answers to the decisions: modes, yes. Text is exact in events, and a typed read drops
runs that are only literal whitespace, so `&#32;` stays. `Option` fields accept `null`.
`ReadXml` stays in strict document order.

**Reads.** All 8 files read, and their events equal quick-xml's one by one: names,
attributes, decoded text, CDATA, comments and PIs. Resident, streaming and the grammar's
verdict agree on all 8, and on 200 seeded damages of each, down to the error text. The
check is `parso-plan-lab/src/bin/xmlagree.rs`.

**Speed.** Tables are in `BENCHMARKS.md`. The modal scan is slower than the old one on most
files, events lose 2–10% on the three files that could be compared, and quick-xml's events
stay ahead on the files where they were ahead.

**Costs that came true.**

- `MaskSource` is gone, and the pull tier is the byte engine rather than emitted code.
- A moded lexer has no emitted `lex` or `Scanner`, only `structural`.
- `#[plan]` is still refused on a moded lexer, so `screen.py` can't force XML shapes; and since November 2026 there are none to force: each mode's scanner is its automaton printed from the IR (`parso-macros/src/ir_arms.rs`, docs/runtime.md).
- The regex-automata calibration rows are gone, because one regex can't express modes.

**Found on the way.**

- A failed batch restarts on the pull tier. With modes, a bad tag can sit before a later
  stuck byte, and the walk's complaint should come first, as it does when streaming. A
  caller now sees the events before a lex failure, not only the failure on the first pull.
- Names no longer admit `!` or `?`, which they could only do because `Word` was shared with
  text, so `<![CDATA[` at the top level fails at the `!`.
- Text at the top level, a stray `</a>`, and CDATA outside the root are lex errors now, with
  different messages from the walk's old ones.

**Still open.**

- Check 5 over-approximates through raw modes, which is why the `SubText` tokens are shaped
  the way they are. A tighter check could remove that.
- `ReadXml` read children in declaration order and had no text beside attributes, which
  kept real structs to the two rpm files. It reads by name now (docs/typed.md, rung 4),
  and three of the other six read as derived structs; the office document mixes text and
  elements and stays with `Any`.
- `]]>` in text is accepted and `>` in a value is refused, both listed in `lib.rs`.
