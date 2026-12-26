//! What the shared attributes refuse beside refuse_derive_shared.rs, each
//! at the key that says it.

use parso::cbor::ReadCbor;
use parso::json::{ReadJson, WriteJson};
use parso::msgpack::ReadMsgpack;
use parso::protobuf::ReadProto;
use parso::toml::ReadToml;

// A format's own namespace is held to the same keys.
#[derive(ReadJson)]
struct OwnName {
    #[json(name = 3)]
    a: i64,
}

// `prefix` is of a `flatten`.
#[derive(ReadJson)]
struct Prefixed {
    #[parso(prefix = "x_")]
    a: i64,
}

// TOML keeps no raw bytes for `rest`.
#[derive(ReadToml)]
struct TomlRest<'i> {
    #[parso(rest)]
    a: parso::format::Rest<'i>,
}

// Two fields of one name.
#[derive(ReadCbor)]
struct SameName {
    #[parso(name = "x")]
    a: i64,
    x: i64,
}

// An enum both untagged and tagged.
#[derive(ReadMsgpack)]
#[parso(untagged, tag = "t")]
enum Both {
    B(i64),
}

// A tagged enum's variant with no fields to write beside the tag.
#[derive(WriteJson)]
#[parso(tag = "t")]
enum Tagged {
    B(i64, i64),
}

// A tagged enum's variant of one value that has no fields.
#[derive(WriteJson)]
#[parso(tag = "t")]
enum TaggedOne {
    B(i64),
}

// The bare attributes of before are gone.
#[derive(ReadJson)]
struct Bare {
    #[field = "x"]
    a: i64,
}

// A struct written as an array has no keys to flatten.
#[derive(ReadMsgpack)]
#[parso(array)]
struct Array {
    #[parso(flatten)]
    b: Inner,
}
#[derive(ReadMsgpack)]
struct Inner {
    c: i64,
}

// Protobuf: numbered all or none.
#[derive(ReadProto)]
struct Numbered {
    #[proto(key = 1)]
    a: u32,
    b: u32,
}

// JSON has no byte string.
#[derive(ReadJson)]
struct JsonBytes {
    #[parso(bytes)]
    a: Vec<u8>,
}

// A variant named by an integer, in a format whose names are text.
#[derive(WriteJson)]
enum JsonIndex {
    #[parso(index = 1)]
    A,
}

// `allow_undecided` is JSON's.
#[derive(ReadToml)]
#[parso(untagged, allow_undecided)]
enum TomlUndecided {
    A(i64),
}

// A variant that holds what an earlier one holds is never read.
#[derive(ReadCbor)]
#[parso(untagged)]
enum Twice {
    A(i64),
    B(String),
    C(i64),
}

// JSON: a later variant whose values an earlier one reads.
#[derive(ReadJson)]
#[parso(untagged)]
enum Shadowed {
    F(f64),
    U(u64),
}

fn main() {}

// A field read by its place skipped one way alone would move the places
// after it: `S { a: 1, b: 2, c: 3 }` would read back `S { a: 1, b: 0, c: 2 }`.
#[derive(ReadMsgpack)]
#[parso(array)]
struct OneWay {
    a: u32,
    #[parso(skip_read)]
    b: u32,
    c: u32,
}

#[derive(ReadJson)]
struct OneWayTuple(u32, #[parso(skip_write)] u32, u32);

// TOML has no null: `V(None)` would be written as an empty table, which
// its own reader refuses.
#[derive(ReadToml)]
enum NoNull {
    V(Option<i64>),
}

// A newtype read as what it holds, which is itself: a read of any value
// but null would call itself, reading nothing, until the stack ran out.
#[derive(ReadMsgpack)]
struct Itself(Option<Box<Itself>>);
