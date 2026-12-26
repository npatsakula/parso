# ReadJson — the native typed json reader — design note

> **As the code stands (November 2026).** This note is the plan the reader
> was built from and is kept as written. Since then the sources it weighs
> were reduced to one, the structural scan, and the names moved: `JsonTyped<S>`
> is `parso_json::Reader`, with no source parameter, `ReadJson::read` takes
> `&mut Reader<'i>`, and there is no `JsonSource`. The trait is no longer
> JSON's: `ReadJson<'i>` is `parso_core::format::Read<'i, Json>`, one trait
> every format but XML reads by, and `ReadJson` is the derive's name alone.
> The crate's front page (`parso-json/src/lib.rs`) is the current
> description.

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
* **path+offset errors** — `at `listeners[1].port`: 70000 does not
  fit u16 (byte N)`, the path rebuilt from the tokens on the error's
  way out only, into `parso::Error`'s `path()`, its kind `Range`;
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
object fields are skipped *at the token level*, by kinds alone, where
serde's `IgnoredAny` pays the full visitor dance to accomplish the
same thing. It was a depth counter once and accepted anything with
balanced brackets; it is now `json_grammar::skip_value`, the recognizer
`grammar!` emits for `skip value;` (docs/parser-plan.md), iterative and
with the grammar's verdict.

Since the parse plan, no reader here decides syntax either. What a
token selects at `value`, after `{`, after a member, after `[` and after
an element is `json_grammar::choose_*`, the grammar's own table as a
function of one kind, and a refused token is reported in that rule's
words (docs/parser-plan.md, "What is emitted from it").

## The derive

```rust
#[derive(ReadJson)]
struct Book { id: u64, title: String, tags: Vec<String>, score: Option<f64> }
```

`#[parso(name = "jsonName")]` renames; an `Option<T>` field reads as `None` when
it's absent or a present `null`, as serde does. A repeat is still a
duplicate, a null included.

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


## Untagged enums (`#[parso(untagged)]`, serde's reading semantics, OUR guarantees)

Newtype variants only, declaration order, first match wins among the
variants whose payload's `Read::KINDS` takes the kind of value ahead;
the write side is the payload alone. The tries are one level of the
nesting limit, and the tokens they read again are bounded
(`parso_core::format::Rereads`): past the budget, or where a try came to
a limit, the read is refused with a `Limit`. The rewind machinery:
`JsonTyped::checkpoint`/`rewind` over (position, depth, frames,
sticky) — the recorded "can't rewind" exclusion was too strong
(`set_pos` exists on every source; maximal munch is a pure function
of `(bytes, start)`).

**The section law is a construction guarantee, not a corpus.** An
untagged variant set that breaks `read(write(v)) == v` is rejected
AT DERIVE TIME, exactly as `grammar!` rejects ambiguous CFGs. The
soundness condition for first-match-wins: for variants `j < k`,
`write-language(W_k) ∩ read-language(R_j) = ∅` — a write of variant
`k` must never re-read as an earlier variant. The check is a shape
analysis over the derive's closed type inventory:

- number shapes split into integer and float-carrying texts — a
  float READ accepts both, a float WRITE emits only floats (the
  `.0` rule), so `u64` before `f64` is sound and `f64` before
  `u64` is a compile error ("shadowed … both accept an integer");
- identical payload spellings are always an error ("unreachable …
  every write of `B` re-reads as `A`") — even for opaque types;
- `Vec` overlaps `Vec` through `[]`, `Option<T>` shadows `T`
  through both arms — all named with witnesses;
- opaque payloads (types riding the trait fallback — including
  nested derived types, which one macro cannot see into) make a
  pair UNDECIDED: rejected unless the enum carries
  `#[parso(allow_undecided)]`, the explicit carrier of "I know their reads
  never overlap". A proven overlap still errors with the opt-out.

The lesson that forced this gate, recorded: the first cut shipped
serde's semantics wholesale — including serde's silent shadowing
footgun — because "serde parity" was the oracle. The oracle governs
VALUES on accepted inputs; the HOUSE CONTRACT governs what is
accepted. When parity and contract conflict, the contract wins and
the divergence is pinned. And every derive feature ships its
rejection tests in the same rung as its acceptance tests — the
input space is part of the API.

**A format property, not a derive feature** — the lowering lives in
the JSON derive because JSON's values are self-delimiting and its
grammar re-scans exactly; binary formats may lack both (and the
write side can be outright ambiguous). A future binary-format
derive simply does not offer the arm.


## Internally tagged enums (`#[parso(tag = "key")]`)

The object carries the variant name AT a key: `{"type":"Rect","w":3,
"h":4}`, serde's most common enum mode, on both derives. The read is
two passes over one walk: a checkpoint; a scan pass that finds the
tag key anywhere in the object (non-tag values skipped at the token
level — the same lenience unknown fields get everywhere; a second
tag key is `duplicate field`, none is `missing field`, serde's
phrases; an unknown name errors at the tag value's span); a rewind
(exact by the streaming contract's own invariant — the untagged
rung's recording); then the chosen variant's own `object_walk` with
the tag key in the walk's skip set — the tag is never a field and
never an unknown-field error, even under `#[parso(deny_unknown)]`. serde
buffers the whole object into a `Content` tree to do this; the walk
scans twice and allocates nothing. The scan pass is
frame-honest like the walk (D4): the object pushes a frame and every
key names it by its raw content — exactly what the batch source's
reconstruction reads — so the maintained and reconstructed paths
agree on the scan's own traps (the duplicate-tag error carries
`.type` from both sources; pinned by the fused differential). The write emits the tag pair
first, then the fields (unit variants are exactly `{"type":"Point"}`)
— the tag rides `object_body` as one more leading field block, so
the braces and comma discipline stay in one place.

Construction gates (rejection is the API, per the untagged lesson):

- **unit and struct variants only** — a newtype/tuple payload cannot
  merge into the tag object (its type is opaque to this macro, the
  same cross-derive opacity the untagged gate records); rejected
  with the reason, never silently reshaped;
- **a field or alias colliding with the tag key** errors — the tag
  would be skipped where the field expects its value, and the write
  would emit the key twice;
- empty tag keys and the `untagged` with `tag` combination error
  where they parse; duplicate variant spellings hit the standing
  duplicate-name gate.

One recorded divergence: extras next to a unit variant's tag
(`{"type":"Point","extra":1}`) are unknown fields like everywhere
(lenient skip, strict error) — serde errors `invalid type: map`.


## Attributes

Every derive reads one model (`parso_derive::model`): `#[parso(...)]`
is said once for every format, and `#[json(...)]`, `#[toml(...)]`,
`#[msgpack(...)]`, `#[cbor(...)]`, `#[bson(...)]`, `#[xml(...)]`,
`#[der(...)]`, `#[proto(...)]` say the same keys for one format, the
format's own winning. A derive ignores the other formats' namespaces;
a key it does not read, or one said where it does not go, is a compile
error at the key, with the nearest known key offered.

Every derive accepts every shared key, and a key that has no meaning in
a format is decided by what it says. One that says how a value is
encoded in one format alone (`ext`, MessagePack's) is passed over by the
others in `#[parso(...)]`, so one type derives every format from one
attribute, and is an error in another format's own namespace
(`#[json(ext = 7)]`), where nothing would read it. One that says what is
read or written (`flatten`, `keep_none`, `rest`, ...) is an error in a
format that cannot do it, as the table says: dropped in silence, it would
have two formats of one type disagree on the data.

| key | on | what it does | formats |
|---|---|---|---|
| `name = "…"` | field, variant | the name read and written, before every convention | all; XML's element or attribute name |
| `alias = "…"` | field, variant | one more name read; the write keeps `name` | map formats |
| `rename_all = "…"` | container | `lowercase`, `UPPERCASE`, `PascalCase`, `camelCase`, `snake_case`, `SCREAMING_SNAKE_CASE`, `kebab-case`, `SCREAMING-KEBAB-CASE`, underscore-only segmentation; on an enum, its variants | map formats |
| `rename_all = "…"` | variant | the fields of a struct variant; an enum's own names its variants, not their fields, as serde's | map formats |
| `rename_all_fields = "…"` | enum | the fields of every struct variant | map formats |
| `default` | field | an absent field is `Default::default()` | map formats |
| `default = <expr>` | field | an absent field is the expression | map formats |
| `default` | container | absent fields are taken from the type's `Default` | map formats |
| `skip` | field | neither read nor written; its default fills it | map formats |
| `skip_if = path` | field | not written where `path(&field)` is true | map formats |
| `keep_none` | field | a `None` written as null instead of left out (D2) | JSON, MessagePack, CBOR, BSON; refused in TOML |
| `with = module` | field | read by `module::read(cur)`, written by `module::write(&v, out)` | map formats |
| `flatten` | field | the field's own fields read and written as the parent's, no buffer | JSON, TOML, MessagePack, CBOR, BSON |
| `prefix = "…"` | field, with `flatten` | the flattened fields' keys carry the prefix | as `flatten` |
| `rest` | field of `Rest<'i>` | keys no field takes kept as raw borrowed values and written back | JSON, MessagePack, CBOR, BSON |
| `key = n` | field | an integer key (a text format reads its digits); protobuf's field number | MessagePack, CBOR, protobuf |
| `bytes` | field | a byte string, not an array; `Vec<u8>`, `[u8; N]`, `&[u8]`, `Cow<[u8]>`, `Box<[u8]>` are by their spelling | MessagePack, CBOR, BSON |
| `deny_unknown` | container | a key no field takes is an error, naming the nearest field | map formats, XML |
| `transparent` | container | a struct of one field is that field | map formats |
| `from = T`, `try_from = T` | container | read as `T` and converted | map formats |
| `into = T` | container | written as `T` (the type is `Clone`) | map formats |
| `bound = "…"` | container | the where clause, instead of a bound per type parameter | map formats |
| `array` | container | a struct written as an array of its fields by place | JSON, MessagePack, CBOR, BSON |
| `tag = "…"` | enum | internally tagged: the tag key inside the variant's object | map formats |
| `untagged` | enum | the payload alone; read by trying, in order, the variants that may read the kind of value ahead, under a budget of bytes read again | map formats |
| `allow_undecided` | enum | JSON's untagged ambiguity gate let be | JSON |
| `index = n` | variant | an integer name of the variant | MessagePack, CBOR |
| `ext = n` | newtype of bytes | an extension of type `n`, -128 to 127, said alone | MessagePack; passed over by the others |
| `other` | variant | a unit variant read for a name no variant has | map formats |
| `#[xml(attr)]`, `#[xml(text)]` | field | an attribute; the element's own text | XML |
| `#[der(explicit = n)]`, `#[der(implicit = n)]` | field, variant | `[n] EXPLICIT`, `[n] IMPLICIT` | DER |
| `#[proto(oneof)]`, `#[proto(key = n)]` | field; variant | a field holding a `oneof`; a `oneof` variant's number | protobuf |

`name` always wins over `rename_all`; both derives compute names
identically, so the section law holds by construction. In JSON
`deny_unknown`'s cold path errors with `unknown field \`x\``, a key
of a `tag` enum colliding with a field errors at expansion, and
`untagged` keeps its ambiguity gate.

The error is drawn under the key, not its value: JSON's key token with
its quotes, TOML's key where it stands in its line (bare, dotted or
quoted; one with an escape in it was made and stands at its value),
MessagePack's, CBOR's and BSON's first byte. Its path is the one to the
map the key is in, `in \`server\`` for `{"server":{"prot":1}}` and
nothing at the top, the key's own name being the message's. XML's
unknown attribute is drawn under its name, an attribute event saying
where it starts (`Attr::at`), its path the element's.

### `flatten` without a buffer

A struct a derive reads also gets a hidden `Fields` impl: its slots,
`offer(key)` which takes a key that is one of its fields' and says so,
and `finish`, which builds it or says the field missing with its
prefix. A parent with a `flatten` field offers each key its own fields
did not take, past the field's `prefix`, so

```rust
#[derive(ReadJson, WriteJson, ReadToml, WriteToml)]
#[parso(deny_unknown)]
struct Server<'a> { name: &'a str, #[parso(flatten, prefix = "db_")] db: Db<'a> }
#[derive(ReadJson, WriteJson, ReadToml, WriteToml)]
struct Db<'a> { host: &'a str, port: u16 }
```

reads `{"db_port": 5432, "name": "api", "db_host": "pg"}` in any
order, borrowing `host` from the input, nothing held aside; a key
neither takes is refused as `unknown field \`db_prot\``, the nearest
being `db_port`, and the write is the pairs flat. `rest` keeps the
pairs no field took as their bytes, written back as they stood; it is
the outermost struct's, and a flattened struct with a `rest` of its own
is refused at compile time, as is a flattened field that reads a key
another field reads too (`Fields::KEYS`, checked in a constant). An
integer `key` is written with no prefix and read so.

`Raw<'i>`, `Spanned<T>` and `WithRaw<'i, T>` read a value's bytes, its
place, or both (JSON, MessagePack and CBOR; `Spanned` in BSON too).

## What is read (2026-11-17)

`read(&str)` is the one read, and the others are it after a step:

- `read_slice(&[u8])` holds the bytes to UTF-8 first, all of them at
  once with `std::str::from_utf8`, and refuses at the first byte that is
  not: `syntax error at byte 12: expected UTF-8 text, found `\xc3``. The
  lexer then reads a `&str` as before, so nothing after it changed.
- `read_from(impl io::Read)` reads the source to its end and is
  `read_slice` of that; the value owns what it holds (`T: for<'i>
  Read<'i, Json>`), the bytes being gone when it is made, and a failure
  of the source is `ErrorKind::Io`.
- `values(buf)` gives the values of a buffer one after another, with or
  without whitespace between them (`{..}{..}`, `[1] [2]`, lines). One
  reader over the whole buffer, scanned whole on the first `next`: a
  byte no token starts with anywhere is the first item, and nothing
  comes after an error.
- `lines(buf)` is newline-delimited JSON: each line is `read` alone, an
  empty or blank line passed over, an error said at its byte in the
  whole buffer (`Error::shifted`), and the lines after a bad one read
  on. The reader's token buffers are the thread's, so a line costs no
  allocation after the first.

## JSONC, and a value by its pointer (2026-11-18)

`parso_json::jsonc::read` reads JSON with comments, `//` to the line's
end and `/* … */`, and a comma after an object's last member or an
array's last value, into the same types: a derived one, `Value`, a hand
reader. It is a lexer of its own, `JsoncToken`, JSON's tokens at JSON's
kinds and then `comment "//"; comment "/*" "*/";`, and JSON's grammar: the
scan's comment tokens are taken out, and a comma between the end of a
value and the `]` or `}` closing it, before a `Reader` is made of what is
left, which is a JSON scan. Nothing on JSON's own path asks whether it is
reading JSONC, and its expansions are as they were. `[,]`, `[1,,]`, `{,}`
are refused as VS Code's `jsonc-parser` refuses them; an error is at its
byte in the text with its comments. `Reader::jsonc` is the cursor, for
`at_in` and hand readers.

`parso_json::at::<T>(text, "/users/0/name")` is RFC 6901: the value the
pointer names read as a `T`, or `None` where the document has nothing
there (an index past the end, `-`, `01`, a key it lacks, a step into a
scalar). Nothing is built on the way: a member before the one named is
passed over by the grammar's recognizer (`skip_value`) and a key compared
where it stands, its escapes read only when it has any. After the value
the rest of each container and of the input is passed over the same way,
so a document the grammar refuses anywhere is refused. A key twice in an
object: the first is the one, `at` not reading on to see. `Pointer::parse`
reads `~0`/`~1` and refuses a pointer that does not start with `/`.

`Value` has `get`/`get_mut` (a key, the first of two), `get_index`,
`pointer`/`pointer_mut`, `is_null`, `as_bool`, `as_str`, `as_i64` and
`as_u64` (a number written as an integer: `3.0` is no `i64`), `as_f64`,
`as_number` (the text as written), `as_array`, `as_object` and their
`_mut`, and indexing by key and by position, `null` where there is
nothing, so `v["a"]["b"][0]` asks no question until the end.
