// The shared attributes, refused where they say what cannot be done:
// each item is one refusal, said at the key.
use parso::cbor::ReadCbor;
use parso::json::ReadJson;
use parso::msgpack::ReadMsgpack;
use parso::toml::WriteToml;

// A key no derive reads, the nearest one offered.
#[derive(ReadJson)]
struct Misspelt {
    #[parso(nmae = "x")]
    a: i64,
}

// TOML has no null.
#[derive(WriteToml)]
struct KeptNone {
    #[parso(keep_none)]
    a: Option<i64>,
}

// TOML has no null to tell `Some(None)` from a key left out.
#[derive(WriteToml)]
struct Twice {
    a: Option<Option<i64>>,
}

// A required `None` is written as null, read back as `Some(None)`.
#[derive(ReadJson)]
struct RequiredTwice {
    #[parso(required)]
    a: Option<Option<i64>>,
}

// `required` is of an `Option`.
#[derive(ReadJson)]
struct RequiredPlain {
    #[parso(required)]
    a: i64,
}

// One format's key in another's own namespace.
#[derive(ReadJson)]
#[json(ext = 7)]
struct JsonExt(Vec<u8>);

// `crate` is every format's own key, none's in the shared namespace:
// one crate path would be every format's at once.
#[derive(ReadJson)]
#[parso(crate = "x")]
struct CrateShared(i64);

// A newtype's key on a field.
#[derive(ReadJson)]
struct ExtOnField {
    #[parso(ext = 7)]
    a: Vec<u8>,
}

#[derive(ReadMsgpack)]
#[parso(transparent)]
struct Two {
    a: i64,
    b: i64,
}

#[derive(ReadJson)]
#[parso(from = i64, try_from = u64)]
struct Both(i64);

#[derive(ReadCbor)]
enum Others {
    #[parso(other)]
    B,
    #[parso(other)]
    C,
}

fn main() {}

// `repr` is of an enum of unit variants, each its discriminant.
#[derive(ReadJson)]
#[parso(repr)]
enum ReprOfFields {
    A(i64),
}

// An alias of the tag is said beside the tag.
#[derive(ReadJson)]
#[parso(tag_alias = "kind")]
enum AliasNoTag {
    A { x: i64 },
}

// `validate` checks what a field's type reads, which a `with` module
// does by itself.
#[derive(ReadJson)]
struct ValidateWith {
    #[parso(with = m, validate = m::check)]
    a: i64,
}

// A `Vec` in scope that is not std's, spelt as std's one segment: a
// derive cannot tell it from std's by its spelling, so it inlines
// std's read and write for it, and the compiler says the mismatch at
// the field — the read's built `::std::vec::Vec`, the write's pinned
// `&::std::vec::Vec<_>`.
mod imported {
    use parso::json::{ReadJson, WriteJson};

    mod namesake {
        pub struct Vec<T>(::std::vec::Vec<T>);
    }
    use namesake::Vec;

    #[derive(ReadJson, WriteJson)]
    struct ImportedVec {
        a: Vec<u8>,
    }
}
