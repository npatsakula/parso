# parso-bson

BSON, MongoDB's binary document format, read into Rust types and written from them on the parso engine: the crate `parso-bson`.

## Reads and writes

- `read::<T>(&[u8])` reads one document and requires the input to end there; `read_with` takes `Limits`. At the top a value is a document: a struct, a map, `Document` or `Value`.
- `read_prefix` and `read_prefix_with` read one document off the front of a buffer and return `Prefix::Value(v, used)` or `Prefix::Needed(n)`, exact once the document's length is there. `Buffered` runs that over an `std::io::Read`, refusing a document past 64 MiB by default (`with_max_message`).
- `write` returns a `Vec<u8>`; `write_into` appends to a buffer you keep, `write_to` writes into an `io::Write`, `encoded_len` counts the bytes.
- `project::<T>(&bytes, &["name", "last.ip"])` reads only the fields named, passing over the rest by their lengths and stopping once every field asked for is found.
- `&str`, `&[u8]` and `Value` borrow from the input. `doc!` and `bson!` build a `Value` as `serde_json::json!` builds JSON.
- `ObjectId`, `DateTime`, `Timestamp`, `Binary`, `Decimal128`, `Regex` and `Uuid` are BSON's own values. `ObjectId::new` and `Uuid::new` are unique, not unguessable: do not use them as secrets.
- With the feature `extjson`, `Value::to_extjson_string(Mode::Canonical | Mode::Relaxed)` and `Value::parse_extjson` are MongoDB Extended JSON version 2, through `parso-json`. The legacy forms of version 1 are not read as types.

## What it accepts and refuses

- An integer is written as int32 where its type is 32 bits or narrower and as int64 where it is wider, and is read from either. One that does not fit an `i64` is refused when written.
- A struct's fields are read in any order. An array's element names are written as their indices and not checked when read.
- Writing refuses a value that is no document at the top, a name that holds a zero byte, and a length past 2^31 - 1.
- Not checked: the scope of code with scope until it is asked for, and the inner length of binary subtype 2. `Decimal128` has no arithmetic.
- Documents nest 512 deep by default (`Limits::COUNTED`); `read_with(input, Limits::depth(n))` changes it.

## Derive

`ReadBson` and `WriteBson` are re-exported from `parso-record-derive` (core/record-derive), the derive crate BSON shares with MessagePack, CBOR and TOML; this format has none of its own. A struct is a document of its fields by name; an enum is written as `serde` writes one, a unit variant as its name and any other as a document of one element. `bytes` writes a field as binary; `key = n` is the key spelled as the digits of `n`; `index` is refused. The shared attributes are in [docs/derive.md](../../docs/derive.md).

```rust
use parso_bson::{ReadBson, WriteBson};

#[derive(ReadBson, WriteBson, Debug, PartialEq)]
struct User<'a> {
    name: &'a str,
    logins: Vec<u32>,
    email: Option<String>,
}

fn main() -> Result<(), parso_bson::Error> {
    let user = User { name: "ada", logins: vec![3, 9], email: None };
    let bytes = parso_bson::write(&user)?;
    assert_eq!(parso_bson::read::<User>(&bytes)?, user);
    Ok(())
}
```

## Tests

`tests/bson.rs` holds the readers and writers to the `bson` crate on values `proptest` makes: the same bytes out, the same values in, the same refusals. `tests/own.rs` (feature `extjson`) holds BSON's own values, `doc!`, `project` and Extended JSON to `bson`, with texts from the BSON spec's corpus. `tests/ids.rs` checks `ObjectId::new` against the spec's layout and `Uuid::new` as version 4. `tests/derive.rs` pins the derive's bytes and refusals, and `tools/facade-check/tests/record.rs` holds a record of every shape the derive takes to `bson`. `tools/plan-lab`'s `typed` bin checks both crates agree before it times them.
