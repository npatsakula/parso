# Deriving readers and writers

Each format has a pair of derives, `ReadX` and `WriteX`, that read a
type from the format and write it back: `ReadJson`, `ReadToml`,
`ReadMsgpack`, `ReadCbor`, `ReadBson`, `ReadXml`, `ReadDer`,
`ReadProto` and their `Write` twins. Each is re-exported by its
format's crate (`parso::json::ReadJson`).

```rust
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct Point { x: i32, y: i32, label: Option<String> }

let p: Point = parso::json::read(r#"{"y": 2, "x": 1}"#).unwrap();
assert_eq!(p, Point { x: 1, y: 2, label: None });
assert_eq!(parso::json::write(&p).unwrap(), r#"{"x":1,"y":2}"#);
```

Fields are read by name in any order. A missing field is an error
unless it is an `Option` (then `None`) or has a `default`; a repeated
field is an error; an unknown key is skipped unless the type is
`deny_unknown`. A `None` field is left out when written.

An `Option<Option<T>>` tells the two apart: a field left out is `None`,
a null `Some(None)`, and each is written so. Only a format with a null
can: TOML, XML, DER and protobuf refuse one at expansion.

## Attributes

Attributes go in the shared namespace `#[parso(...)]` or in a format's
own: `#[json(...)]`, `#[toml(...)]`, `#[msgpack(...)]`, `#[cbor(...)]`,
`#[bson(...)]`, `#[xml(...)]`, `#[der(...)]`, `#[proto(...)]`. A derive
reads the shared namespace and then its own, which wins, and ignores the
other formats'. A misspelled or misplaced key is a compile error under
the key, with the nearest valid key suggested.

| key | on | meaning |
|---|---|---|
| `name = "…"` | field, variant | the name read and written |
| `alias = "…"` | field, variant | one more name accepted on read; repeatable |
| `rename_all = "…"` | struct, enum, variant | a naming convention, below; `rename_all(read = "…", write = "…")` one each way |
| `rename_all_fields = "…"` | enum | the convention for the fields of every struct variant; or one each way |
| `alias_all = "…"` | struct, enum, variant | each field (of an enum, each variant) is read by its name in this convention too |
| `default`, `default = expr` | field | an absent field is `Default::default()` or `expr`; an `Option` field with one (or under the struct's `default`) keeps its `None`, written as null, so it reads back; not on a field read by its place, which is always there |
| `default` | struct | absent fields are taken from the type's `Default` value |
| `skip` | field | neither read nor written; it gets its default — as a field of `PhantomData<…>` is with nothing said of it, it holding nothing of the format's |
| `skip_read`, `skip_write` | field | not read (it gets its default), or not written; of a field read by its place (`array`, a tuple) skipped one way alone, the value is read and dropped, so the places after it stay theirs |
| `skip_if = path` | field | not written when `path(&field)` returns `true`; not beside `flatten` or `rest`, whose pairs are not the field's one |
| `keep_none` | field | a `None` is written as null instead of left out |
| `required` | `Option` field | a missing key is an error; a `None` is written as null |
| `flatten`, `prefix = "…"` | field | the field's own fields are read and written as the parent's; of an `Option`, `None` where none of them is there; a map takes the keys left |
| `rest` | field | keeps the pairs no field took, and writes them back |
| `as = A` | field | read and written by the adapter `A`, a type of your own implementing `ReadAs` and `WriteAs` of the field's type ([Adapters](#adapters), below); of an `Option`, an adapter of one; not beside `from`, `into`, `validate`, `flatten` or `rest` |
| `validate = path` | struct, enum, field | once read, `path(&value)` checks it, and its `Err(e)` refuses it at its span, under its path (``at `listeners[1].port`: …``); of a field `from` or `try_from` another type, the converted value; of an `Option`, what it holds |
| `key = n` | field | an integer key; in protobuf, the field number |
| `deny_unknown` | struct | an unknown key is an error naming the nearest field |
| `transparent` | struct | a struct of one field is read and written as that field; said alone: `array`, `rename_all`, `deny_unknown` and `default` are refused beside it |
| `from = T`, `try_from = T`, `into = T` | struct, enum, field | read as `T` and converted; converted and written as `T` (a field's `into` converts a clone); of an `Option` field, what it holds |
| `bound = "T: Trait"` | struct, enum | the impl's where clause, replacing the inferred bounds (each type parameter a field read or written names) |
| `read_bound = "…"`, `write_bound = "…"` | struct, enum | `bound` of the `Read` impl alone, or of the `Write` impl |
| `crate = path` | struct, enum | the format's crate as the emitted code reaches it, `crate = "my::json"`, where it is a re-export — said in the format's own namespace (`#[json(crate = …)]`): one format's crate is not every format's, so `#[parso(...)]` refuses it |
| `expecting = "…"` | struct, enum | what an error says was expected where the value is of a kind the type does not read: ``expected a point, found `[` `` |
| `array` | struct | written as an array of its fields in order; refused on an enum, which has no fields of its own |
| `tag = "…"`, `content = "…"`, `untagged` | enum | how variants are told apart, below |
| `tag_alias = "…"`, `content_alias = "…"` | enum | one more key the tag, or the content, is read by; repeatable |
| `repr` | enum of unit variants | read and written as its discriminant, `Level::High as i64` |
| `allow_undecided` | enum | accept an untagged enum its check cannot decide |
| `index = n` | variant | an integer that names the variant (MessagePack, CBOR; in JSON the `tag`'s value) |
| `other` | variant | read for any name no other variant has; `Other(String)` holds that name and writes it back, an error where it is a variant's own, for what it writes would read back as that variant |
| `skip` | variant | never read, and an error when written |
| `default` | variant | under `tag`, what a map without the tag reads as |
| `ext = n` | newtype of bytes | a MessagePack extension of type `n` |
| `text_key` | struct of one field, enum of unit variants | said in a format's own namespace, `#[json(text_key)]`, `#[toml(text_key)]`, `#[bson(text_key)]`: the type is a map's key, and that format's `Read` derive says `TextKey` and `FromTextKey` for it — the newtype's field's text, the enum's names and `alias`es; said once, in one of them |

In MessagePack, CBOR and BSON, a sequence of `u8` is a byte string
by its type — `Vec<u8>`, `[u8; N]`, `&[u8]`, `Cow<[u8]>` and
`Box<[u8]>` are read from one and written as one (CBOR's in chunks
only by a `Vec<u8>` or a `Cow<[u8]>`); in JSON and TOML they are
arrays of numbers.

In JSON, TOML, MessagePack, CBOR and BSON, the standard library's types
are read and written as another type the format has: `Box`, `Rc` and
`Arc` as what they hold, of a `str` as text and of a slice as an
array — a slice of `u8` the byte string it is where the format has
one — `VecDeque`, `BTreeSet` and `HashSet` as an array of their items
(a `VecDeque<u8>` reads a byte string and writes an array) and
`[T; N]` by its slice; `char` as a string of one character; `NonZeroU32` and the
other `NonZero` integers as their integer; `Wrapping`, `Saturating`,
`Reverse` and a `Cell` as what they hold; `Duration` as the array
`[secs, nanos]`, a `Range` or `RangeInclusive` as `[start, end]`
(deser writes `{"start", "end"}`); a tuple of up to twelve as an array
of exactly its length (a `SEQUENCE` in DER, which reads and writes one
too; XML and protobuf hold no tuple, an element being one value and a
message its numbered fields); `IpAddr`, `SocketAddr` and the
other `std::net` addresses, and `PathBuf`, as text; `SystemTime` as
the format's moment: RFC 3339 text in JSON (`"2012-12-24T12:15:30.501Z"`),
an offset date-time in TOML, MessagePack's timestamp, CBOR's tag 0
(and tag 1 read), BSON's date (to the millisecond, finer dropped). A
`u128` or `i128` is its digits in JSON, and in MessagePack and CBOR
what 64 bits hold, an error past them. A float no `f32` holds — `1e300`
into an `f32` field — is an error where it stood in every format, and
not the infinity a cast makes; MessagePack and CBOR, whose `f32` is a
value of their own, refuse one their `f64` would round as well, and
JSON rounds once from the text. A map's key given twice is an error at
the later one in every format. A value that is not one, an array of the
wrong length or a `0`, is an error at its span.

A field of `PhantomData<…>`, with nothing said of it, is absent and not
required where the record derive and JSON's read it: never written,
never asked of the input, as `skip` says — `Marked { marker:
PhantomData<u8> }` is `{}` in JSON, an empty map in MessagePack, CBOR
and BSON, an empty document in TOML. (DER's, XML's and protobuf's
derives walk the fields as `syn` gives them and do not ask: there a
`PhantomData` field is as any other, a NULL in DER's sequence, and not
read in XML's and protobuf's, which have no `()`.) `()` itself is an
empty array in JSON, the null in MessagePack, CBOR and BSON, a `NULL`
in DER, and an empty table in TOML, which has no null: a unit struct an
empty document there, a `()` field a table of no keys.

A map's key in JSON, TOML and BSON is text: `String`, `Cow<str>`,
`&str`, `Box<str>`, `Rc<str>` and `Arc<str>` as themselves, and an
integer, a `bool` or a `char` as its text, so `BTreeMap<u16, String>`
is `{"80": "http"}`; a `&str` key borrows the input where the key has
no escape. The traits are `parso::format::TextKey` and `FromTextKey`,
for a key type of one's own. A newtype of a key type or an enum of unit
variants alone has them said by the `Read` derive of a format whose
keys are text, where the type says `text_key` in that format's
namespace — once, in one of them: the traits are one pair for every
format, and no derive sees which others a type derives, so a second
`impl` would conflict.

```rust
use parso::json::{self, ReadJson, WriteJson};
use std::collections::BTreeMap;

#[derive(ReadJson, WriteJson, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[parso(rename_all = "kebab-case")]
#[json(text_key)]
enum Color { Red, #[parso(alias = "green")] Greenish }

#[derive(ReadJson, WriteJson, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[json(text_key)]
struct Port(u16);

let colors: BTreeMap<Color, u8> = [(Color::Red, 1), (Color::Greenish, 2)].into_iter().collect();
assert_eq!(json::write(&colors).unwrap(), r#"{"red":1,"greenish":2}"#);
assert_eq!(json::read::<BTreeMap<Color, u8>>(r#"{"green":2,"red":1}"#).unwrap(), colors);
let ports: BTreeMap<Port, bool> = [(Port(80), true)].into_iter().collect();
assert_eq!(json::write(&ports).unwrap(), r#"{"80":true}"#);
assert_eq!(json::read::<BTreeMap<Port, bool>>(r#"{"80":true}"#).unwrap(), ports);
let e = json::read::<BTreeMap<Color, u8>>(r#"{"puce":1}"#).unwrap_err();
assert!(e.to_string().contains("expected one of `red`, `greenish`, `green` as a key, found \"puce\""), "{e}");
```

A newtype's one field is asked to be a key, so one of what is no key is
refused by the compiler, and `text_key` in two namespaces is refused:

```compile_fail
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson)]
#[json(text_key)]
struct Bytes(Vec<u8>);
```

```compile_fail
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson)]
#[json(text_key)]
#[toml(text_key)]
enum E { A }
```

**A key that does not apply to a format.** `ext` only affects
MessagePack's encoding, so the other derives ignore it in
`#[parso(...)]` and refuse it in their own namespace (`#[json(ext = 7)]`
is an error). Keys that change what data is read or written are refused
where a format cannot honour them: `keep_none` and `required` in TOML (no null, nor a `default` beside an `Option`, which would read a left-out `None` back as it, nor a variant whose one value is an `Option` but under a `tag`), `rest`
in TOML, XML, DER and protobuf, `index` outside MessagePack, CBOR and a tagged JSON enum, `as` in
protobuf; say such a key in the namespace of the format that reads
it (`#[cbor(index = 1)]`) when other formats derive the type too. XML reads only `name`,
`as` on a field, `rename_all`, `deny_unknown` and its own keys; DER only `default` and `as` on a field,
`as` reading and writing the field through the adapter, a text one's
value a `UTF8String` (read from a `PrintableString` and an `IA5String`
too) and an adapter of another shape saying its tags by implementing
DER's `At` for its `Got`; protobuf only `key` on a field. Any other shared key is
refused by those three. In JSON, TOML and BSON, `key = n` is the key
spelled as the digits of `n`.

## Names

Fields and variants are written under their Rust names unless
`rename_all` gives a convention: `lowercase`, `UPPERCASE`, `PascalCase`,
`camelCase`, `snake_case`, `SCREAMING_SNAKE_CASE`, `kebab-case`,
`SCREAMING-KEBAB-CASE`, converted exactly as serde converts them. On an
enum, `rename_all` names the variants, not their fields; the fields are
named by `rename_all_fields` on the enum or `rename_all` on the variant
(a variant of fields by place has none: the key is refused there).
`name` always wins over a convention. A direction takes a name once:
two fields of one struct or variant read by one name are an error, and
so are two written by one, under a `rename_all(read = …, write = …)`
whose write side meets; a field `skip_read` or `skip_write` is checked
only the other way.

```rust
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
#[parso(rename_all = "camelCase")]
struct User { user_id: u32, #[parso(name = "mail", alias = "email")] e_mail: String }

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
#[parso(rename_all = "kebab-case", rename_all_fields = "camelCase")]
enum Event { KeyDown { key_code: u8 }, LinearGradient }

let u: User = parso::json::read(r#"{"userId": 7, "email": "a@b.c"}"#).unwrap();
assert_eq!(parso::json::write(&u).unwrap(), r#"{"userId":7,"mail":"a@b.c"}"#);
let e = Event::KeyDown { key_code: 4 };
assert_eq!(parso::json::write(&e).unwrap(), r#"{"key-down":{"keyCode":4}}"#);
assert_eq!(parso::json::write(&Event::LinearGradient).unwrap(), r#""linear-gradient""#);
```

## Flattened fields and the rest

A `flatten` field's own fields are read and written as keys of the
parent, with `prefix` prepended to each. Nothing is buffered: the parent
offers each key it does not know to its flattened fields. Two fields that
read, or write, the same key are a compile error: what is written twice
would be read as given twice. The check of a variant's flattened fields
is the variant's own, one variant alone ever read or written. A
flattened `BTreeMap` or `HashMap` takes every key no field before it
took, so it comes after the other flattened fields. A flattened enum
with `tag` has its tag among the parent's keys, before or after its
variant's: its keys' values are skipped where they stand and, once the
tag is known, read again from there by the variant it names. A `rest`
field, of type `parso::format::Rest<'i>`, keeps every pair no field
took as its bytes in the input, and the writer writes them back
unchanged.

```rust
use parso::json::{ReadJson, WriteJson};
use parso::format::Rest;

#[derive(ReadJson, WriteJson, Debug)]
struct Server<'a> {
    name: &'a str,
    #[parso(flatten, prefix = "db_")]
    db: Db<'a>,
    #[parso(rest)]
    rest: Rest<'a>,
}

#[derive(ReadJson, WriteJson, Debug)]
struct Db<'a> { host: &'a str, port: u16 }

let s: Server = parso::json::read(r#"{"db_port": 5432, "name": "api", "tls": true, "db_host": "pg"}"#).unwrap();
assert_eq!((s.db.host, s.db.port), ("pg", 5432));
assert_eq!(s.rest.get("tls"), Some(&br#""tls": true"#[..]));
assert_eq!(parso::json::write(&s).unwrap(), r#"{"name":"api","db_host":"pg","db_port":5432,"tls": true}"#);
```

## Enums

By default an enum is externally tagged, as serde writes it: a unit
variant is its name as a string, any other variant a map of one key,
the name, to its content. These attributes change that:

- `tag = "type"` (internally tagged): the variant's name is written
  under the key `type`, beside the variant's fields. It applies to unit
  and struct variants, and to a variant of one value, `Load(Common)`,
  whose fields stand beside the tag (a variant's field may also be
  `flatten`ed, as a struct's is). The reader finds the tag anywhere in the
  map, then reads the map again from its start; a missing or repeated
  tag is an error, and a field — a variant's own, or one a flattened
  field reads or writes — named like the tag is a compile error.
- `tag = "t", content = "c"` (adjacently tagged): a map of two keys,
  the name under `t` and the variant's content under `c`; a unit
  variant's map has the tag alone. The keys may come in either order:
  the reader finds the tag, then reads the map again for the content.
- `untagged`: only the content is written. The reader tries each
  variant, in order, whose content could start with the kind of value
  ahead, and returns the first that reads. Each untagged enum counts as
  one level of the format's nesting limit. The input read again by
  failed attempts is limited to 32 times the furthest position reached
  (at least 32 × 64 KiB); past that, the read fails with
  `ErrorKind::Limit`. A variant that holds what an earlier one holds
  is refused in every format: what it writes would read back as the
  earlier one. A unit variant is written as null, a tuple variant as
  an array, a struct variant as an object. The order itself is checked
  in every by-name format: the pairs of variants the structure does
  not already tell apart — an earlier variant's required key the later
  does not write, its written keys said by `skip_write` and
  `write_name` against the earlier one's read names — are found by the
  shared model, and every format holds the order the same way, by
  what the later variant of a pair writes against what the earlier
  one reads — `Read::WRITTEN` against `Read::KINDS`, an inline `const`
  in the read that fails (E0080) at the later variant where no
  meeting place tells the pair apart: `f64` before `u64`,
  `Option<T>` before a unit variant, `{x}` before `{x, y}`, since
  unknown keys are skipped, are refused in JSON as in MessagePack.
  The kinds are split where the numbers
  are: integers read and write the integer kind, floats read any
  number and write only the float kind, an `Option` writes its `T`'s
  kinds and a null, so `I(u64)` before `F(f64)` is told apart (the
  float writes no kind the integer reads) and `F(f64)` before `I(u64)`
  is not (the integer's own kind is one the float reads). The kinds a
  type says are shallow — a `Vec` writes an array, a struct a map,
  whatever they hold — and where the format cannot tell — two arrays
  whatever their items, a payload read `from` or written `into`
  another type, whose kinds are any's, or a `flatten` field's keys,
  which are not the model's to know — it refuses unless the
  enum says `allow_undecided`. A generic enum's pair holds its
  parameters' kinds, so the check is made where the parameters are
  known: a generic enum is checked under `cargo build` alone, `cargo
  check` not monomorphizing it. Where the text kind is all a pair
  shares, the language of text each reads tells it apart, or refuses
  it saying the text both read (`` `At` and `Loose` both read "…" ``):
  a `Text<P>` adapter's `LANG`, and an enum of unit variants alone its
  names and aliases, exactly — a keyword beside a length in pixels is
  told apart by name.
- `other` on a unit variant: any name no variant has reads as it.
  Without one, such a name is an error that names the enum and the
  variant nearest, or else every variant: ``unknown variant `Nope` of
  `Shape`, expected `Circle`, `Rect` or `Unit` ``.

```rust
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
#[parso(tag = "type", rename_all = "lowercase")]
enum Shape { Circle { r: f64 }, Rect { w: u32, h: u32 }, #[parso(other)] Unknown }

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
#[parso(untagged)]
enum Id { Num(u64), Text(String) }

let s: Shape = parso::json::read(r#"{"w": 3, "type": "rect", "h": 4}"#).unwrap();
assert_eq!(parso::json::write(&s).unwrap(), r#"{"type":"rect","w":3,"h":4}"#);
assert_eq!(parso::json::read::<Shape>(r#"{"type": "hexagon"}"#).unwrap(), Shape::Unknown);
assert_eq!(parso::json::read::<Vec<Id>>(r#"[7, "x"]"#).unwrap(), [Id::Num(7), Id::Text("x".into())]);
```

## Integer keys and arrays

In MessagePack, CBOR and protobuf `key = n` makes a field's key the
integer `n`, as in COSE and CWT; `index = n` does the same for a
variant's name. Say it in the format's own namespace when other formats
should keep the name. JSON has no integer keys, but under `tag` an
`index` is the tag's value, `{"version":1,…}`; there every variant but
`other` has one. `array` writes a struct as an array of its field
values in order, and such a struct is read from either form.

```rust
use parso::cbor::{ReadCbor, WriteCbor};
use parso::json::{ReadJson, WriteJson};

#[derive(ReadCbor, WriteCbor, ReadJson, WriteJson, Debug, PartialEq)]
struct Claims { #[cbor(key = 1)] iss: String, #[cbor(key = 4)] exp: u64 }

let c = Claims { iss: "a".into(), exp: 10 };
assert_eq!(parso::cbor::write(&c).unwrap(), [0xa2, 0x01, 0x61, b'a', 0x04, 0x0a]);
assert_eq!(parso::json::write(&c).unwrap(), r#"{"iss":"a","exp":10}"#);
```

CBOR writes a struct's keys sorted by their encoded bytes (RFC 8949
§4.2.1); the other formats write fields in declaration order.

`#[msgpack(ext = n)]` on a tuple struct of one byte-string field, with no
other attribute, makes it a MessagePack extension of type `n`, −128 to
127. Said as `#[parso(ext = n)]`, the other formats treat the type as
its plain bytes.

## Conversions

`from`, `try_from` and `into` read or write the whole type as another
type that implements the trait; `into` needs the
type to be `Clone`. A `try_from` error becomes a read error at the
value. A field is read by one conversion — `as`, `from` or `try_from`
— and written by one, `as` or `into`: another's key beside it is
refused where it stands. `transparent` reads and writes a struct of one field (others
`skip`ped) as that field; a tuple struct of one field is already
transparent. One whose field is itself (through `Option`, `Box`, `Rc`, `Arc`) is refused.

```rust
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Clone, Debug, PartialEq)]
#[parso(try_from = String, into = String)]
struct Upper(String);
impl TryFrom<String> for Upper {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, &'static str> {
        if s == s.to_uppercase() { Ok(Upper(s)) } else { Err("not upper case") }
    }
}
impl From<Upper> for String { fn from(u: Upper) -> String { u.0 } }

assert_eq!(parso::json::read::<Upper>(r#""OK""#).unwrap(), Upper("OK".into()));
assert!(parso::json::read::<Upper>(r#""no""#).unwrap_err().to_string().contains("not upper case"));
```

A type with type parameters gets a bound per parameter (`T: Read<'i,
Json>`); `bound = "…"` replaces those bounds with your own.

A type with lifetimes reads the borrows its fields hold from the
input: the lifetime a field names is the input's own. One alone stands
in for it (`struct Borrowed<'a>(&'a str)` is `impl<'a> Read<'a, Json>
for Borrowed<'a>`); two are each said equal to it,
`impl<'i: 'a + 'b, 'a: 'i, 'b: 'i> Read<'i, Json> for Two<'a, 'b>`, so
`Two<'a, 'b> { a: &'a str, b: &'b str }` reads from one input. A
lifetime no field names is `PhantomData`'s, bound by the input's alone
(`'b: 'i`): a `Marks<'static, 'static>` of such lifetimes reads from
any input. A `&'static` reference a read would hold outlives every
input, and is refused at expansion:

```compile_fail
use parso::json::ReadJson;

#[derive(ReadJson)]
struct Static { name: &'static str }
```

## Adapters

`as = A` reads and writes one field through an adapter, a type of your
own implementing `parso::format::ReadAs` and `WriteAs` of the field's
type — generic over the format, so one is written once and every
format reads through it, and the field's own type needs no `Read` and
`Write`: it may be another crate's. `Option`, `Vec`, `Box` and the maps
of an adapter are the adapters of those of its type, `as =
BTreeMap<String, Vec<Option<Text<Rfc3339>>>>`, and what most adapters
are is a text parsed: `Text<P>` of a `TextAdapter`, whose error is said
where in the input the byte it is about stands; `Parsed` is
`Text<ByFromStr>`, any `FromStr` and `Display` type. An `Option`
field's adapter is one of an `Option` (a null is `None`), a `Vec`
field's one of a `Vec`. XML takes one of the text kind — its fields are
an attribute's value, an element's text or a child, each a text the
adapter parses and shows — so there `A` is a `TextAdapter` of the
field's type. Each format crate re-exports the set beside its
traits.

```rust
use parso::json::{Error, Json, Read, ReadAs, ReadJson, Reader, Write, WriteAs, WriteJson};
use std::time::Duration;

/// The adapter a `Duration` is read and written by: seconds.
struct Secs;
impl<'i> ReadAs<'i, Json, Duration> for Secs {
    fn read_as(cur: &mut Reader<'i>) -> Result<Duration, Error> {
        <u64 as Read<'_, Json>>::read(cur).map(Duration::from_secs)
    }
}
impl WriteAs<Json, Duration> for Secs {
    fn write_as(d: &Duration, out: &mut String) -> Result<(), Error> {
        Write::<Json>::write(&d.as_secs(), out)
    }
}

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct Job { #[parso(as = Secs)] timeout: Duration }

let j: Job = parso::json::read(r#"{"timeout": 30}"#).unwrap();
assert_eq!(j.timeout, Duration::from_secs(30));
assert_eq!(parso::json::write(&j).unwrap(), r#"{"timeout":30}"#);
```

## XML

`ReadXml` reads a struct of named fields or an enum from one element,
and `WriteXml` writes what `ReadXml` reads back. The caller names the
document element: `parso::xml::read(text, "feed")`,
`parso::xml::write(&value, "feed")`. On a struct's fields:

- `#[xml(attr)]` is an attribute; an `Option` attribute may be missing.
- `#[xml(text)]` is the element's own text, CDATA included, parsed as
  the field's type. A struct has at most one; without one, text in the
  element is an error.
- Every other field is a child element of the field's name. A `Vec<T>`
  takes every child of that name, wherever it appears among the others,
  in document order; an `Option<T>` is a child that may be missing; any
  other type is a required child that may appear once. `Box<T>` reads
  as `T`, which lets a type contain itself (`Option<Box<Node>>`).
- `#[parso(as = A)]` on any of the three reads and writes the field
  through the text adapter `A` of its type — `Text<P>`, `Parsed` — the
  value's text parsed by `A` on the read, `A`'s text of it written. An
  error of the parse is said at the byte of the document the byte it is
  about stood at, the attribute's value, the text and the child's each
  with its references walked; at the attribute's name or the element's
  `<` over a streaming source, which holds no bytes of the document.
  An `Option` field's adapter is one of an `Option`, a `Vec` one's of
  a `Vec`.
- Children are read by name in any order. A child or attribute no field
  names is skipped, unless the struct is `deny_unknown`; `xmlns` and
  `xmlns:…` declarations are always accepted.
- Two attributes of one name are refused, and so are two children one
  element could be read as, a field's name or a variant's of its type
  (at compile time, at the later field).

An enum is one of several elements, one per variant: `Variant(T)` reads
that element as `T`, a unit variant reads it empty. A variant's element
is its `name`, its name under `rename_all`, or else its Rust name with
the first letter lower-cased. A `Vec` of an enum reads a run of mixed
elements in document order.

`#[xml(ns = "uri")]` on a struct or an enum matches its element by
namespace URI, whatever prefix the document uses; fields whose types say
no namespace are in the parent's. The writer declares the default
namespace (`xmlns="…"`) where it changes and never writes a prefix.
Attributes are matched by the name as written. The writer escapes `&`,
`<` and `>` in text and also `"`, tab, line feed and carriage return in
attributes; a character XML 1.0 does not allow is an error.

```rust
use parso::xml::{ReadXml, WriteXml};

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
#[xml(ns = "http://www.w3.org/2005/Atom")]
struct Feed { title: String, #[parso(name = "entry")] entries: Vec<Entry> }

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
struct Entry { #[xml(attr)] id: u32, #[xml(text)] body: String }

let doc = r#"<a:feed xmlns:a="http://www.w3.org/2005/Atom"><a:entry id="1">x &amp; y</a:entry><a:title>t</a:title></a:feed>"#;
let feed: Feed = parso::xml::read(doc, "feed").unwrap();
assert_eq!(feed.entries, [Entry { id: 1, body: "x & y".into() }]);
assert_eq!(
    parso::xml::write(&feed, "feed").unwrap(),
    r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>t</title><entry id="1">x &amp; y</entry></feed>"#
);
```

`parso::xml::each` reads a large document's records one at a time,
keeping none.

## DER and protobuf

DER reads a struct as a `SEQUENCE` of its fields in order and an enum as
a `CHOICE`. `#[der(explicit = n)]` and `#[der(implicit = n)]` on a field
or variant are `[n] EXPLICIT` and `[n] IMPLICIT`. An `Option` field is
`OPTIONAL`; a `default` field is `DEFAULT`, left out when equal to the
default (and refused on read if present with that value).
`#[der(oid = "1.2.840.113549.1.1.11")]` on variants makes a choice by
object identifier; `parso::der::x509` is built this way.

Protobuf reads a struct as a message, its fields numbered by
`#[parso(key = n)]` on every field or else by position from 1.
`#[proto(oneof)]` on an `Option` of an enum makes a `oneof`, each variant
numbered by `#[proto(key = n)]`; `#[proto(unpacked)]` writes a repeated
number as one field per element. `parso::protobuf`'s crate page lists
how each Rust type is encoded.

## Writing

Every format but XML has these writing functions; protobuf's writes
cannot fail:

| | JSON, TOML | MessagePack, CBOR, BSON, DER | protobuf |
|---|---|---|---|
| into a new buffer | `write(&v) -> Result<String>` | `write(&v) -> Result<Vec<u8>>` | `write(&v) -> Vec<u8>` |
| appended to yours | `write_into(&v, &mut String)` | `write_into(&v, &mut Vec<u8>)` | `write_into(&v, &mut Vec<u8>)`, no `Result` |
| into an `io::Write` | `write_to(&v, sink)` | `write_to(&v, sink)` | `write_to(&v, sink)` |
| the encoded length | | `encoded_len(&v) -> Result<usize>` | `encoded_len(&v) -> usize` |

`write_into` leaves the buffer unchanged if the write fails, so one
buffer can be reused. `write_to` writes into a buffer the thread keeps,
then to the sink in one call; a sink error is `ErrorKind::Io`.
`encoded_len` costs a write. JSON also has `write_pretty(&v, "  ")`,
the same text as `serde_json::to_string_pretty`.

## Compared with deser

Armin Ronacher's deser follows serde's attributes and was the floor
these derives were measured against: 61 small programs, one per deser
attribute or type and per format, run on 2026-11-22. What deser has
and these derives do too: renaming (one convention each way too),
aliases (`alias_all`, `tag_alias`, `content_alias`), `default` (on a
field, a struct and a variant), `skip` in either direction, `skip_if`,
`required`, `flatten` (of a struct, an `Option`, a map, a tagged enum,
and inside a struct variant), `deny_unknown`, `transparent`,
`from`/`try_from`/`into`, `validate`, `bound` (and of one direction),
`crate`, `expecting`, `repr`, all four enum representations, `other`
(holding the name or not), variant `skip`, integer variant tags,
missing against null, errors at a path (``at `listeners[1].port` ``)
and unknown variants listed. Where they differ:

- **Not buffered.** deser buffers an internally tagged or untagged
  value to read it; these derives read it again from where it stands.
- **An untagged enum's order is checked.** A variant that an
  earlier one would always swallow is refused in every format by an
  inline `const` over `Read::WRITTEN` and `Read::KINDS` in the read
  (E0080, under `cargo build`) — (`allow_undecided` to
  accept one the check cannot decide); deser takes the first that reads.
- **Adapters are types, one of both directions.** `as = A` stands
  where deser has `as = Adapter`, `serialize_as` and
  `deserialize_as`: one type implementing `ReadAs` and `WriteAs`, not
  a module of a function each, and no adapter of one direction alone;
  a field's `try_from` still needs `TryFrom` (a `Uuid` from its text
  takes `as = Parsed`).
- **Not taken:** a name given as a constant or macro (`name = ID`):
  names are known at expansion, where CBOR's key order and the checks
  of two names alike are worked out; and a variant's `untagged`, a
  variant tried by its payload where no name matches: an enum is
  tagged or untagged as a whole. serde's `skip_serializing` and
  `skip_deserializing` are `skip_write` and `skip_read` here.
- **Types:** a `u128` past 64 bits is refused in MessagePack and
  CBOR. Not read or written: `Result` and `Bound` (an enum
  of your own, derived, holds them), `RangeFrom`/`RangeTo`,
  `ManuallyDrop`, the atomics, `CString`; nor `OsString`, `OnceLock`,
  which deser lacks too.
- **Refused, by design.** XML, DER and protobuf refuse the keys they
  cannot read (`tag`, `default`, `alias`); deser has no such formats.
  A `Limits::depth` raised far past its default can overflow the stack
  (`Limits::depth` says what holds).
- **Depth: what is read is bounded; what you build is yours.** Every
  reader stops at `Limits::depth` (128 by default), so no input makes a
  value deeper than that. A value your program builds deeper is yours to
  bound, as with serde: MessagePack's and CBOR's `Value` writes, the
  TOML, DER and XML writers, and a derived JSON, MessagePack or CBOR
  write of a type that holds itself directly refuse nesting past the
  depth their reader reads (`Error` of kind `Limit`), but a JSON `Value`
  write, the BSON writer, protobuf writes, a type that holds itself
  through another, and drop, `Clone`, `Debug` and `PartialEq` of any
  `Value` recurse, and 100,000 levels on a small stack overflow it.
  deser keeps nesting on the heap and has no such bound; here the
  readers stay recursive for speed, and the checks that would cover the
  rest cost the `Value` reads and writes up to tens of percent.

## What a derive emits

`ReadX` implements `parso::format::Read<'i, X>` and `WriteX`
`parso::format::Write<X>` (XML: the traits `ReadXml` and `WriteXml`), so
a derived type is also a field, a `Vec` element or an `Option` in
another. A type with one lifetime may borrow from the input. When an
attribute is refused, the derive emits the error and an impl whose body
is `unimplemented!()`, so no further errors follow from it. A derive for
a format of your own can start from the `parso_derive` crate, which
parses these attributes into one model.
