# ReadJson — the native typed json reader — design note

The long arc the typed round opened (docs/typed.md): json's typed
path today is a serde `Deserializer` over our span stream — 1.45×
serde_json *despite* serde, paying the visitor tax the xml typed tier
refused to pay. This note plans the native tier that deletes the
plumbing and keeps the speed.

## Why now is right

The xml typed round proved the pattern end to end: a two-phase
discipline would be wrong for json (no head/body split — objects are
one thing), but everything else transfers directly —

* a **cursor over the event/token stream** with lending pulls and
  owned handoffs across pull boundaries;
* **primitives as trait impls** (`ReadJson` for `u64`, `String`,
  `Option<T>`, `Vec<T>` — json's adapters-as-types: `Vec<T>` IS a
  natural `ReadJson` here, unlike xml where the tag name forces the
  cursor method);
* **path+offset errors** — `at byte N (path: .listeners[1].port)`,
  the machinery already proven;
* **a derive that IS the optimal shape** — the generated code makes
  direct monomorphized pulls, no visitor, no enum-shuffling.

json is *simpler* than xml for this: one token stream (the emitted
`jsontok::lex`), no mixed content, no namespaces, values nest by
brace/bracket.

## The shape

```rust
/// One token at a time with its offset — over the resident span
/// batch and (later) the streaming `Step` driver alike.
trait JsonSource {
    fn next_token(&mut self) -> Result<Option<Token<'_>>, Error>;
    fn offset(&self) -> usize;
}

/// A type that reads itself from one value position.
trait ReadJson: Sized {
    fn read<S: JsonSource>(cur: &mut JsonTyped<S>) -> Result<Self, Error>;
}

impl JsonTyped<S> {
    pub fn object<T>(&mut self) -> ...      // '{' ... fields ... '}'
    pub fn field<T: ReadJson>(&mut self, want: &str) -> Result<T, Error>;
    pub fn array<T: ReadJson>(&mut self) -> Result<Vec<T>, Error>;
    pub fn value<T: ReadJson>(&mut self) -> Result<T, Error>;
    pub fn skip_value(&mut self) -> Result<(), Error>;  // unknown fields
}
```

The serde `Stream`'s knowledge transfers wholesale: field order
(JSON objects are unordered — the reader must dispatch on the key,
not assume declaration order), number grammar (the staged reader
already validates), depth limits (a layer, like xml's), string
escapes (the token stream already decoded them — `Cow` borrows when
clean, same as xml's tier-2).

`skip_value` is the json-specific novelty worth calling out: unknown
object fields are skipped *at the token level* (a small iterative
walker over the span stream — depth-counted, not recursive), where
serde's `IgnoredAny` pays the full visitor dance to accomplish the
same thing.

## The derive

```rust
#[derive(ReadJson)]
struct Book { id: u64, title: String, tags: Vec<String>, score: Option<f64> }
```

`#[field = "jsonName"]` renames; `Option<T>` fields are absent-tolerant
(the derive emits `field_or_missing` — absent → `None`, present-null →
error by default, matching serde's `deny_unknown_fields`-opposite
house taste: absent vs null must stay distinct, they are different
documents).

Duplicate keys: the lexer cannot see them (each key is a token);
the reader's object loop rejects a second occurrence of a known
field at the reader level — deser's default-duplicate-rejection, and
ours.

## Rungs

1. **`JsonSource` + `JsonTyped` + primitives** (`u64`, `f64`, `bool`,
   `String`, `Cow` strings) with the object/array/field/skip
   machinery. Differential: hand-typed reads vs the serde path over
   the json test corpus — verdicts AND values equal, error offsets
   equal or better (the serde path reports some errors without
   offsets today).
2. **`#[derive(ReadJson)]`** — lowering to the cursor calls; parity
   with hand reads; the `ReadJson`-for-`Vec` and `Option` adapters.
3. **The perf claim**: derived read of the bench document vs
   (a) the serde typed path — must not lose; (b) serde_json itself —
   the 1.45× bar moves or the round records why not. Idle machine,
   same session, ledger.
4. **serde retirement decision**: with a native tier proven, the
   facade's `parse::<T: Deserialize>` keeps serde as a *bridge*
   feature (the deser precedent) or drops it — a decision, recorded,
   not an assumption.

## Non-goals

Streaming `Read` (json's `Step` driver comes with the msgpack round,
not this one), arbitrary-precision numbers, serde-derive attribute
compatibility beyond renames and options.


## Enums (externally tagged)

`#[derive(ReadJson)]` on enums reads the two externally tagged
shapes, matching the serde-compat path's contract phrase-for-phrase
where the shapes coincide:

- a **bare string** names a unit variant (`"Unit"`; any other
  variant name there dies with `expected a unit variant`);
- a **one-entry object** `{"Tag": …}` names the others: the newtype
  payload inline, tuple variants positionally with arity checks
  (`invalid length 1, expected 2 elements for variant \`Pair\``),
  struct variants through the shared object walk (duplicate/missing
  field messages verbatim). The closing brace is enforced —
  multi-entry objects die at the comma. Unknown names get the
  in-house `unknown variant \`X\`, expected one of …` message, with
  escaped spellings decoded first (the cold path, like field keys).

**The tag object pushes a depth+path frame** (`f_enter` + `f_key`) —
not a style choice: recursive newtype enums (`enum E { N(Box<E>) }`
over `{"N":{"N":…}}`) would otherwise recurse through the payload
with zero depth increments, a stack overflow before any guard fires
(pinned by the `Deep` trap at 200 deep). The frame also keeps the
fused source's maintained path equal to the batch's reconstructed
one (`.shape.Rect.w`). `Box<T>` impls exist on both traits —
recursive types need them.

Non-goals: untagged and tag-attribute forms (backtracking the pull
protocol is a protocol change, not a derive feature — recorded);
`#[serde(tag)]`-style configuration is a different product decision.


## Untagged enums (`#[untagged]`, serde's semantics)

Newtype variants only, declaration order, first match wins; the
write side is the payload alone. What made it possible — the
recorded exclusion ("can't rewind the pull protocol") was too
strong: `set_pos` exists on every source (token index on the batch,
byte position on the lazy cursors), and maximal munch is a pure
function of `(bytes, start)`, so re-scanning from a value's start is
exact. The real gaps were three and are now machinery: a failed try
**clears its sticky error** (a stale scan failure would poison the
retry), **truncates its path frames** (a struct-shaped variant that
failed mid-walk leaves its frames dangling), and **restores depth**
with them — `JsonTyped::checkpoint`/`rewind` over
(`clear_sticky`, `frame_mark`/`frame_truncate` on the
maintained-frame sources; the batch sources reconstruct paths and
no-op).

**A format property, not a derive feature** — this lives in the
JSON derive because JSON's values are self-delimiting and its
grammar re-scans exactly. Binary formats may lack both (and the
write side can be outright ambiguous: a `u8` and a one-byte array
are the same tagless bytes — which variant made them is unknowable).
A future binary-format derive simply does not offer the arm.


## The serde surface is an adapter; the DOM is native

`Json::parse::<T: Deserialize>` is now `read::<Value>` (the pinned
read tier) followed by a **pure translation** — `ValueDe` in
`src/serde_de.rs` dispatches serde's visitor calls onto the
materialized DOM and contains no JSON knowledge (no tokens, no
spans, no grammar). The hand `Stream` deserializer — the last
hand-spelled walk, ~540 lines of token-level serde plumbing — is
retired: the JSON structure lives once, in `Value`'s `ReadJson` impl,
and every byte decision it makes is pinned by the DOM's own laws
(section, idempotence, serde-oracle, verdict parity). The adapter's
externally-tagged enum contract mirrors the read tier's; numbers
follow serde_json's u64→i64→f64 ladder including the negative-zero
rule (`-0` reads as `f64`, pinned).

**The receipts** (bench doc, idle machine): the native DOM
(`read::<parso_json::Value>`) reads at **2.12 ms vs serde_json's
3.27 — 1.54×**, the fastest DOM in the comparison and a borrowing
one (clean strings are slices of the input). The serde-compat entry
pays the detour honestly (4.9 ms vs the retired direct-visit's
~4.0): `Json::parse` materializes the DOM then translates — use the
native tier when you don't need serde types.
