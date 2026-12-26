# parso-cbor

CBOR (RFC 8949) read into Rust types and written from them, on the parso engine: the crate `parso-cbor`.

## Reads and writes

- `read::<T>(&[u8])` reads one item and requires the input to end there; `read_with` takes `Limits`.
- `read_prefix` and `read_prefix_with` read one item off the front of a buffer and return `Prefix::Value(v, used)` or `Prefix::Needed(n)` where the buffer ends inside it. `Buffered` runs that over an `std::io::Read`, refusing an item past 64 MiB by default (`with_max_message`).
- `write` returns a `Vec<u8>`; `write_into` appends to a buffer you keep, `write_to` writes into an `io::Write`, `encoded_len` counts the bytes.
- `write_canonical`, `read_canonical` and `canonical` are the core deterministic encoding (RFC 8949 §4.2.1), kept apart so `read` and `write` do not pay for it.
- `&str`, `&[u8]` and `Value` borrow from the input where a string stands whole in it; a string in chunks is joined by `String` or `Cow` and refused by `&str`.
- `Tagged` reads and writes a tag with its value, `Required` is a value that must stand under one tag, `Embedded` an item encoded in a byte string under tag 24.

## What it accepts and refuses

- What is written is the preferred form: an integer or a length in the fewest bytes, a float in the narrowest of the three widths that holds it, every container with its count.
- What is read is any form: a wider count, a container with no count that runs to a break, a string in chunks. A tag before a value is passed over unless the type asks for it.
- A map with a key twice is refused. A number read into an `f32` or `f64` must be one it holds exactly.
- `read_canonical` refuses input that is not in the deterministic encoding, at the first byte that is not.
- A tuple or an enum variant with no count is refused. Bignums (tags 2 and 3) are a tag and bytes. The length-first order of RFC 8949 §4.2.3 is not provided.
- Containers nest 512 deep by default (`Limits::COUNTED`); `read_with(input, Limits::depth(n))` changes it.

## Derive

`ReadCbor` and `WriteCbor` are re-exported from `parso-record-derive` (core/record-derive), the derive crate CBOR shares with MessagePack, BSON and TOML; this format has none of its own. A struct is a map of its fields by name, or an array under `array`, and is read from either; an enum is as `serde` writes it, so a type that derives both ways reads what `ciborium` wrote. A struct's keys are written in the order of their encoded bytes, sorted when the derive expands. The keys CBOR reads that most formats do not: `key = n` (an integer key, as COSE and CWT have them), `index = n` (an integer naming a variant), and `bytes`. The shared attributes are in [docs/derive.md](../../docs/derive.md).

```rust
use parso_cbor::{ReadCbor, WriteCbor};

#[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
struct Player<'a> {
    name: &'a str,
    #[parso(name = "pts")]
    points: u32,
}

fn main() -> Result<(), parso_cbor::Error> {
    let ada = Player { name: "ada", points: 9 };
    let bytes = parso_cbor::write(&ada)?;
    // `pts` sorts before `name`: its encoding is shorter.
    assert_eq!(bytes, b"\xa2\x63pts\x09\x64name\x63ada");
    assert_eq!(parso_cbor::read::<Player>(&bytes)?, ada);
    Ok(())
}
```

## Tests

`tests/cbor.rs` holds the readers and writers to `ciborium` on values `proptest` makes: the same bytes out, the same values in, the same refusals, and every other way of writing a value read as that value. `tests/canonical.rs` holds the deterministic encoding to `ciborium`'s bytes with each map sorted. `tests/derive.rs` pins the derive's bytes and refusals, and `tools/facade-check/tests/record.rs` holds a record of every shape the derive takes to `ciborium`. `tools/plan-lab`'s `typed` bin checks both crates agree before it times them.
