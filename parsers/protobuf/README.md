# parso-protobuf

The Protocol Buffers wire format read into Rust structs and written from them, with or without a `.proto` file: the crates `parso-protobuf`, `parso-protobuf-derive` (its derives, re-exported) and `parso-protobuf-schema` (the `.proto` reader behind `include_proto!`).

## Reads and writes

- `read::<T>(&[u8])` reads the input as one message; `read_with` takes `Limits`.
- `read_delimited` reads a message under its varint length off the front of a buffer and returns `Prefix::Value(v, used)` or `Prefix::Needed(n)`; `write_delimited` writes one so. `Buffered` runs that over an `std::io::Read`, refusing a message past 64 MiB by default (`with_max_message`).
- `write` returns a `Vec<u8>` and cannot fail; `write_into` appends to a buffer you keep, `write_to` writes into an `io::Write`, `encoded_len` counts the bytes.
- `&str` and `&[u8]` fields borrow from the input.
- `Field` and `Value` read a message with no schema: each field's number and what its bytes say it is.
- `wkt` holds the well-known types (`google.protobuf.*`), borrowing and, in `wkt::owned`, owning.
- With the feature `tonic`, `tonic::ProtoCodec` is a gRPC codec for types that own what they hold.

## A message is a struct

A field's protobuf type is its Rust type's: `i32` is `int32`, `Sint<i32>` is `sint32`, `Fixed<u32>` is `fixed32`, `Option<T>` is `optional`, `Vec<T>` is `repeated` (numbers packed), a `HashMap` or `BTreeMap` is a `map`. A field that is not an `Option` is written where it is not zero or empty and read as zero where it is absent. Fields are written in the order of their numbers. A number the struct has no field for is passed over, not kept. A repeated number is read packed or not; a message that occurs twice is merged, a scalar keeps the last.

`include_proto!("path.proto")` reads a `.proto` file and its imports at compile time with a parso parser, no `protoc` and no build script, and makes a struct of each message and a module of each package. It takes `include = ["dir", ...]` for import directories and `owned` for `String` and `Vec<u8>` in place of borrows. Groups and editions are not read; options other than `packed` are read and ignored; `extend` makes nothing. A refused file is reported at the macro as `file:line:col`.

Messages nest 512 deep by default (`Limits::COUNTED`); `read_with(input, Limits::depth(n))` changes it. A varint is at most ten bytes.

## Derive

`ReadProto` and `WriteProto` come from `parso-protobuf-derive`. Of the shared attributes only `key = n` on a field is read: the field number, said on every field or on none, and then the fields are numbered by place from 1. Protobuf's own, in `#[proto(...)]`: `oneof` on an `Option` of an enum whose variants hold one value each, `key = n` on such a variant, and `unpacked` on a repeated number, written one field per element as proto2 does. An enum of unit variants is a protobuf `enum`, each variant its discriminant; a variant `Unknown(i32)` keeps numbers that are no other variant. See [docs/derive.md](../../docs/derive.md).

```rust
use parso_protobuf::{ReadProto, WriteProto};

#[derive(ReadProto, WriteProto, Debug, PartialEq)]
struct Person<'a> {
    #[parso(key = 1)]
    name: &'a str,
    #[parso(key = 2)]
    age: i32,
    #[parso(key = 3)]
    emails: Vec<&'a str>,
}

fn main() -> Result<(), parso_protobuf::Error> {
    let ada = Person { name: "ada", age: 36, emails: vec![] };
    let bytes = parso_protobuf::write(&ada);
    assert_eq!(bytes, [0x0A, 3, b'a', b'd', b'a', 0x10, 36]);
    assert_eq!(parso_protobuf::read::<Person>(&bytes)?, ada);
    Ok(())
}
```

## Tests

Everything is held to `prost`. `tests/protobuf.rs` checks the lexer, the reader and schemaless reads against `prost`'s tag decoding and field skipping, with errors pinned at their bytes. `tests/derive.rs` derives one struct both ways and requires the same bytes, the same values and the same verdict on damaged input, with `proptest`. `tests/include_proto.rs` reads the files in `tests/proto` and requires the generated types to read and write `prost`'s bytes byte for byte. `parso-protobuf-schema` has unit tests of what a `.proto` is read as and refused for. `tools/plan-lab`'s `protobuf` bin checks both crates agree on generated documents before it times them.
