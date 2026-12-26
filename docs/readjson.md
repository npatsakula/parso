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
