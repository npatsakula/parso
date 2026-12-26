# parso-msgpack

MessagePack read into Rust types and written from them, on the parso engine: the crate `parso-msgpack`.

## Reads and writes

- `read::<T>(&[u8])` reads one value and requires the input to end there; `read_with` takes `Limits`.
- `read_prefix` and `read_prefix_with` read one value off the front of a buffer and return `Prefix::Value(v, used)` or `Prefix::Needed(n)` where the buffer ends inside it. `Buffered` runs that over an `std::io::Read`, refusing a value past 64 MiB by default (`with_max_message`).
- `write` returns a `Vec<u8>`; `write_into` appends to a buffer you keep, `write_to` writes into an `io::Write`, `encoded_len` counts the bytes.
- `&str`, `&[u8]` and `Value` borrow from the input; `String`, `Vec<u8>` and the other owned types copy.
- `Ext` is any extension, its data borrowed; `Timestamp` is the spec's type -1, and `SystemTime` reads and writes as one.

## What it accepts and refuses

- Integers and lengths are written in the fewest bytes the format has, and read in any width that holds the value. An `f32` is written as float 32, an `f64` as float 64; a number read into an `f32` or `f64` must be one it holds exactly.
- A string must be UTF-8 to be read as a Rust string. The reserved byte `0xc1` starts nothing.
- A map read into a `BTreeMap` or `HashMap` keeps the last pair of a repeated key.
- Containers nest 512 deep by default (`Limits::COUNTED`); `read_with(input, Limits::depth(n))` changes it.
- A string, byte string or container past 2^32 - 1 bytes or items cannot be written.

## Derive

`ReadMsgpack` and `WriteMsgpack` are re-exported from `parso-record-derive` (core/record-derive), the derive crate MessagePack shares with CBOR, BSON and TOML; this format has none of its own. A struct is a map of its fields by name, or an array under `array`, and is read from either. The keys MessagePack adds or reads that most formats do not: `ext = n` on a newtype of bytes (an extension of type `n`), `key = n` (an integer key), `index = n` (an integer naming a variant), and `bytes`. The shared attributes are in [docs/derive.md](../../docs/derive.md).

```rust
use parso_msgpack::{ReadMsgpack, WriteMsgpack};

#[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
struct Player<'a> {
    name: &'a str,
    #[parso(name = "pts")]
    points: u32,
}

fn main() -> Result<(), parso_msgpack::Error> {
    let ada = Player { name: "ada", points: 9 };
    let bytes = parso_msgpack::write(&ada)?;
    assert_eq!(bytes, b"\x82\xa4name\xa3ada\xa3pts\x09");
    assert_eq!(parso_msgpack::read::<Player>(&bytes)?, ada);
    Ok(())
}
```

## Tests

`tests/msgpack.rs` holds the readers and writers to `rmp-serde` and `rmpv` on values `proptest` makes: the same bytes out, the same values in, the same refusals. `tests/ext.rs` holds extensions and timestamps to `rmpv`. `tests/derive.rs` pins the derive's bytes and refusals, and `tools/facade-check/tests/record.rs` holds a record of every shape the derive takes to `rmp-serde`. `tools/plan-lab`'s `typed` bin checks both crates agree before it times them.
