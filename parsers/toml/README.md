# parso-toml

A reader and writer of TOML, version 1.1.0 of the format, in the crate `parso-toml`.

## Reads / writes

- `read::<T>(&str)` reads a whole document into a type that keeps nothing of it; `read_with` does the same under other `Limits`.
- `Document::parse` puts a document together once, to read more than one type from it (`doc.read()`, `doc.get("server")`) or a type that borrows its strings (`&'a str`).
- `write(&v) -> Result<String>`, `write_into(&v, &mut String)` and `write_to(&v, impl io::Write)` write a value. A table's plain values come first and each table in it goes under its own header; a key that holds `None` is not written.
- `Editor` edits a document where it stands: `set`, `insert` and `remove` by dotted path, and every byte an edit does not touch (comments, blank lines, the keys' order) is kept.
- `Overlay` is a document with environment variables over it (`APP_SERVER__PORT=8080`); `source(path)` says whether the file or a variable gave a value.
- `Value` is any value; `Datetime` is the format's four kinds of date and time.

A document is read whole: its tables may be written in pieces a file apart, so nothing is read before it is put together.

Tables nest 128 deep by default; past that a document is refused. Not here: an integer past 64 bits, and a table's keys in the order written when read into a type or a `Value` (the `Editor` keeps them).

## Derive

`ReadToml` and `WriteToml` come from `parso-record-derive`, the derive shared by the map formats (TOML, MessagePack, CBOR, BSON), and are re-exported here. A struct is a table of its fields by name, an enum a variant's name and what it holds, as `serde` has them. The shared keys go in `#[parso(...)]`, or in `#[toml(...)]` to say them for TOML alone; they are described in [docs/derive.md](../../docs/derive.md).

TOML refuses the keys it cannot honour: `keep_none` (TOML has no null), `rest`, `bytes` (no byte string), `index` on a variant, and `allow_undecided`. `key = n` is the key spelled as the digits of `n`. An untagged enum with two variants that hold the same thing, two unit variants among them, is refused.

## Example

```rust
use parso_toml::{Editor, ReadToml, WriteToml};

#[derive(Debug, PartialEq, ReadToml, WriteToml)]
struct Server {
    host: String,
    port: u16,
}

fn main() -> Result<(), parso_toml::Error> {
    let server: Server = parso_toml::read("host = 'localhost'\nport = 80\n")?;
    assert_eq!(server.port, 80);
    assert_eq!(parso_toml::write(&server)?, "host = \"localhost\"\nport = 80\n");

    let mut doc = Editor::parse("# the server\n[server]\nport = 80 # http\n")?;
    doc.set("server.port", &8080)?;
    assert_eq!(doc.as_str(), "# the server\n[server]\nport = 8080 # http\n");
    Ok(())
}
```

## Testing

- `tests/suite.rs`: the format's own suite, `toml-test` for 1.1.0 (the `toml-test-data` crate). Every valid document reads to what the suite says and to what the `toml` crate reads; every invalid one is refused.
- `tests/toml.rs`: property tests against the `toml` crate. A written document reads back, what `toml` writes is read, arbitrary short texts are read alike or refused alike, and a derived type agrees with `serde`'s. The one known difference: a line's end beside the `=` of an inline table's key, which the grammar has no place for and `toml` takes.
- `tests/edit.rs`: the `Editor` against `toml_edit`, on what an edit makes and the bytes it keeps.
- `tools/plan-lab/src/bin/toml.rs` measures reading and writing beside the `toml` crate, on this workspace's `Cargo.lock` and the JSON corpus written as TOML.
