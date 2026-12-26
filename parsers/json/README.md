# parso-json

A reader and writer of JSON as RFC 8259 has it, in the crate `parso-json`, with its derives in `parso-json-derive`.

## Reads / writes

- `read::<T>(&str)` reads one value and requires the input to end there; `read_with` does the same under other `Limits`. `read_slice` reads bytes, held to UTF-8, and `read_from` an `io::Read`, into a type that owns what it holds.
- A type read from a `&str` may borrow from it: a `&'i str` field is the input's bytes and refuses a string with an escape in it, a `Cow<'i, str>` owns only the escaped ones.
- `values` reads the values of a buffer one after another and stops at the first error; `lines` reads newline-delimited JSON a line at a time and reads on past a bad line.
- `at(text, "/users/0/name")` reads the value a JSON Pointer (RFC 6901) names and builds nothing else; `Value::pointer` does the same in a value already read.
- `Value` is any document. It borrows from the input, keeps a number as written (`NumText`), and keeps an object's keys in order, duplicates included.
- `write`, `write_into(&v, &mut String)`, `write_to(&v, impl io::Write)` and `write_pretty(&v, indent)` write a value; `pretty` lays out JSON text already written.
- `jsonc::read` reads JSON with `//` and `/* */` comments and trailing commas into the same types.
- `Json::parse` and `Json::to_string` read and write `serde` types.

Containers nest 128 deep by default. Text after the value, `01`, `"a\q"`, a lone surrogate escape and a trailing comma are refused. A repeated key is refused when read into a struct, a `HashMap` or a `BTreeMap`. An error says its byte offset and the path to the value.

## Derive

`ReadJson` and `WriteJson` read the shared keys in `#[parso(...)]`, or in `#[json(...)]` to say them for JSON alone; they are described in [docs/derive.md](../../docs/derive.md). JSON has no keys of its own. It refuses `bytes` (JSON has no byte string) and `index` on a variant. An untagged enum's order is checked as every format's is, by what the variants' `Read`s say: where a later variant writes a kind of value an earlier one reads, the enum is refused (E0080, under `cargo build`), and where that cannot tell, it is refused unless it says `#[parso(allow_undecided)]`.

## Example

```rust
use parso_json::{ReadJson, Value, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct User<'a> {
    name: &'a str,
    age: u32,
    #[parso(default)]
    tags: Vec<String>,
}

fn main() -> Result<(), parso_json::Error> {
    let text = r#"{"name": "Ada", "age": 36, "extra": [1, 2]}"#;
    let user: User = parso_json::read(text)?;
    assert_eq!(user, User { name: "Ada", age: 36, tags: vec![] });
    assert_eq!(parso_json::write(&user)?, r#"{"name":"Ada","age":36,"tags":[]}"#);

    let age: Option<u32> = parso_json::at(text, "/age")?;
    assert_eq!(age, Some(36));
    let v: Value = parso_json::read(text)?;
    assert_eq!(v["extra"][1].as_u64(), Some(2));
    Ok(())
}
```

## Testing

- `tests/json.rs`: against `serde_json` (with `float_roundtrip`): the same documents read to equal values, and round trips through the writer, with property tests.
- `tests/typed.rs`: the derived reader against the `serde` path over a corpus, and the traps: duplicates, missing fields, absent against null, unknown fields, nesting, and the paths errors give.
- `tests/jsonc.rs`: JSONC, and JSON Pointer, `at` against `Value::pointer` and both against `serde_json`'s `pointer`.
- `tests/skip.rs`: the reader that passes over a value against the grammar's LR tables.
- `tools/plan-lab/src/bin/jsonagree.rs` runs the derived struct, the same struct through `serde`, a skip of the whole document, the grammar and `serde_json` over real documents (the simdjson and nativejson-benchmark files in `tools/plan-lab/corpora.txt`) and with damage, and prints where they disagree.
