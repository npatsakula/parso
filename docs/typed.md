# The typed layer — design note

Typed deserialization over parso's event streams, for XML first.
Anchored 2026-10-31, after the streaming stack (`docs/streaming.md`)
and informed by deser (lucumr.pocoo.org/2026/9/29/deser — Ronacher's
serde alternative): its diagnosis of serde's structural mistakes and
its independently-convergent architecture validate the substrate; its
best ideas shape the layer; its costs name what we refuse to pay.

## What deser gets right that we take

- **Events as the format↔type interface, streaming-first, heap-side
  state.** deser's "fed input as it arrives" push-driver is our
  `Step`/`EventStep` pull — convergent evolution from opposite ends.
- **Adapters as types.** serde cannot express `Vec<DisplayFromStr>`
  because adapters there are functions, not types. Ours are wrapper
  types composing over one trait — the composability to build for.
- **Middleware layers** (path tracking, limits, redaction) between
  the stream and the types, not built-in policies — our `max_depth`
  becomes a layer like deser's nesting limit, "independent of your
  stack space."
- **Lossless buffering.** Where the typed layer must buffer (mixed
  content), the buffer carries spans — positions survive, the way
  deser records events "together with everything the format knew."
- **Errors as `at `library.book[3].title`: … (byte N)`.** We have
  the offset everywhere, engine-computed and differentially pinned;
  the path is the layer's one missing piece. (Now `parso::Error`:
  its `kind()`, `span()`, `path()` of fields and indexes, and
  `line_col`/`render` for a person.)

## What we deliberately do not take

- **The `unsafe` sink chain.** Our lending `next_event` (probe/tail
  split) already solved the borrowed-event shape safely;
  `#![forbid(unsafe_code)]` holds through the typed layer.
- **The dynamic-dispatch tax.** deser reports ~10% slower than serde
  on JSON average; our typed path is 1.45× *faster* than serde_json.
  The design keeps monomorphized generics over a pull cursor — trait
  objects appear nowhere in the read path.
- **A universal data model as the contract.** deser's atoms/maps/
  sequences fixed model is exactly the stability trap that caught
  serde. Our contract stays the per-format event stream; typed traits
  are XML-shaped (`FromXml`), json keeps its own typed tier, and a
  shared layer emerges only where it earns itself. Non-self-
  describing formats are not papered over (msgpack's tag stream is
  self-describing enough; its length-driven bodies are the reader
  rung's business, per `docs/streaming.md`).
- **Push.** deser pushes events into sinks; we pull. Pull composes
  with our engine, needs no arena of sinks, and the driver state is
  already a struct, not a call stack.

## The shape

```rust
/// One event at a time, borrowed — implemented by the streaming
/// driver (ReaderEvents) and the resident walker (Events): the typed
/// layer works over either, and that is the whole point.
trait EventSource {
    fn next_event(&mut self) -> Result<Option<Event<'_>>, Error>;
    fn offset(&self) -> usize; // stream-absolute, for error positions
}

/// A type that reads itself from one element. Primitives and adapters
/// implement it; adapters are wrapper types, so they compose:
/// `Vec<NonEmpty<u64>>`, `Option<DateTime>` — the deser lesson.
trait ReadXml: Sized {
    fn read<S: EventSource>(cur: &mut Typed<S>) -> Result<Self, Error>;
}
```

`Typed<S>` is the driver: raw primitives (`start`, `attr`, `child`,
`text`, `end`) over the source, plus the layer state — the `Path`
(stack of tags/indices) rendered into every error beside the offset,
and the depth/count limit as a layer a caller adds, not a constant we
bake. Mixed content (v1's honest gap): capture ignores it unless a
type asks, and the asking form is span-preserving — the lossless rule.

Recursion: document nesting cannot deepen our call stack — reads
recurse by *type*, which is compile-bounded; the `Any`/mixed capture
forms iterate instead. (deser's stack critique is about document-
driven recursion through untagged buffering; typed-from-structs does
not have it.)

## Rungs

1. **`EventSource` + the two adapters** (streaming driver, resident
   walker). Differential: both sources feed identical typed results
   over the corpus — the resident/stream parity extended one tier up.
2. **The `Typed` driver**: primitives, `Path`, offset-carrying
   errors, hand-written `ReadXml` (integers, strings, bool, `Cow`
   text) and the first adapters (`Option`, `Vec`, `NonEmpty`,
   `FromStr`). Acceptance: a hand-typed read of the bench document's
   `book` against the DOM path — content and verdicts equal — and
   error pins of the `at `library.book[3].pages`: … (byte N)` form.
   Bench: the typed read against the events walk (same band; the
   typed layer must pay for nothing it does not read).
3. **Mixed content + `Any`**: span-preserving capture, the lossless
   rule applied; errors keep positions through the buffer.
4. **`#[derive(ReadXml)]`** — on a struct or an enum
   (`parso-xml-derive/src/read.rs`). A struct's children are
   read **by name in whatever order they come**: `Vec<T>` is every
   child of that name wherever it stands, `Option<T>` one that may be
   missing, anything else one that must be there; `#[xml(attr)]` is an
   attribute and `Option` makes it optional; `#[xml(text)]` is the
   element's own text, CDATA included, beside attributes and children;
   a child no field names is passed over. An enum is one of several
   elements, a variant each, and a `Vec` of it is a run of different
   elements in document order. It first read children in declaration
   order and nothing else, which kept it to two documents of the lab's
   eight; by name it reads a feed, a property list and a drawing
   (`BENCHMARKS.md`, "Derived XML readers on real documents").
   `#[parso(deny_unknown)]` on a struct, spelled as `ReadJson`'s is, makes a
   child or an attribute no field reads an error that names it,
   `unknown element <x>` at the child's `<` and ``unknown attribute
   `x` `` under the attribute's name; `xmlns` and `xmlns:…` are let be, being
   declarations about the names in an element and not attributes of
   it, and `xml:lang` is not, being one. It is the struct's own: a
   child's type passes over what it always did unless it says so
   too. An enum refuses the mark, since it already refuses an element
   none of its variants names. `Box<T>` reads as `T` under `T`'s
   names, so a type holds itself outside a `Vec`,
   `Option<Box<Node>>`. Not built: expression-valued attributes and
   `as =` adapters, and a field that takes every child whatever its
   name.
5. **External fixtures, not external oracles**: deser's XML test
   documents (Apache-2.0/MIT) join the trap corpus as *inputs* —
   real-world weird documents for the trap suite, verdicts ours. An
   output comparison against deser would be meaningless: two partial
   implementations of XML with different subsets and different
   opinions diverge by design, and every divergence would mean only
   that. Oracles must share the specification; ours are the six
   checks, the print∘lex round-trip, and the differentials between
   our own tiers. (Namespace matching was a recorded decision to
   revisit: deser matches by namespace, quick-xml's serde reader
   matches local names, and ours matched the name as written, prefix
   included. Rung 7 adds matching by namespace where a type asks.)
6. **`#[derive(WriteXml)]`** (`parso-xml-derive/src/write.rs`), the
   read derive's twin over the same attributes: a struct the element
   of its place's name, `#[xml(attr)]` fields its attributes in their
   order, `#[xml(text)]` its text, the rest children by name, a `Vec` a
   child each and an `Option` none where `None`; an enum its variant's
   element. `Writer` escapes: `&`, `<`, `>` and a carriage return in
   text, and in an attribute also `"`, tab, line feed and carriage
   return as references, which attribute-value normalization would
   otherwise make spaces (XML 1.0 §3.3.3); text of whitespace alone as
   references, which a typed reader keeps; `Cdata` as a section, `]]>`
   split across two, which its reader now joins; an element with
   nothing in it `<a/>`. A character XML 1.0 has no place for is an
   error. Held to quick-xml: generated trees written by both writers
   and read by both readers to the same tree (tests/write.rs).
7. **Namespaces by URI**: `#[xml(ns = "…")]` on a struct or an enum
   (`ReadXml::NS`) matches its element by the namespace its prefix, or
   the default, stands for in scope, whatever the prefix is, and the
   name after the prefix (`ElementHead::namespace`, `local_name`). A
   field whose type says no namespace is in the namespace of the
   struct it is a field of; under a type with none, names are matched
   as written, as before. The driver keeps the declarations of the open
   elements, each at its depth, dropping a closed element's at the
   next start tag — where it is to: the document element's type or a
   type it holds, at any depth, says a namespace
   (`ReadXml::namespaced()`), or the reader asks,
   `Typed::new(src).namespaces()`. The derive answers `namespaced` by a
   walk of the graph of its fields' types, each derived type entered
   once, so a type that holds itself, or two that hold each other (a
   plist's `dict` and `array`), end it: run at the first read of the
   type as the document element and kept in a `static` of the type
   (whose address is its identity in the walk), a relaxed load after. It
   is not a constant: a constant computed from its fields' types' is a
   cycle where two types hold each other, a bounded ladder of them
   (7f1014b, sixteen levels) grew every derive by two thirds, and a graph
   of `static`s walked at compile time needs a raw pointer to get past
   the check of a constant that refers to a `static`, which
   `forbid(unsafe_code)` refuses. A namespaced type behind a hand-written
   impl that does not say so, read where no scope is
   kept, is an error that says to ask, not a silent mismatch. Kept always, at every start tag, it cost
   1–2.5% more instructions on rpm_primary.xml and sample_rss.xml typed
   rows over five layouts of the code tried, which no reader of a
   document without namespaces should pay. A type without a namespace
   routes by `tag_of` as it did (the branch is a constant). The writer declares the default namespace
   where it changes (`xmlns="…"`, `Writer::next_in`); attributes are
   matched by the name as written, an unprefixed one being in no
   namespace. Not built: prefixed attributes by URI, and writing under
   a prefix.
8. **A record at a time**: `Typed::each::<T>(&["rss", "channel"],
   "item", |item| …)` and `parso_xml::each`, each `<item>` of the
   element at that path read and handed over as it is read, nothing
   kept, so over the streaming source a document of any length is read
   in the memory of one record (tests/each.rs streams a million made as
   they are read through a 4 KiB window). The elements on the way are
   the first of their name among their siblings; everything else, and
   everything after the records to the document element's end tag, is
   passed over by the skip the derive uses for an unknown child.

## Non-goals (recorded, not forever)

A serde bridge (deser ships one; ours can come late and thin), CSV/
TOML/YAML families, and derive-before-hand-experience. The json typed
tier keeps its serde shape — unifying it under `ReadXml` is a
measured question only if a third format makes the shared layer earn
itself.

## Risks

- **Lifetime complexity**: `'b` from the window through adapters into
  owned types — the `Cow` boundaries must stay few and explicit.
- **Path-tracking cost**: per-event path maintenance must be lazy
  (rendered on error, not maintained eagerly) — a bench gate at rung 2.
- **Mixed-content semantics**: the one place XML resists typing; the
  span-preserving buffer is the compromise, and it must not leak into
  the fast paths.
