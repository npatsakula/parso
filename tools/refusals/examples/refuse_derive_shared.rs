// The shared attributes, refused where they say what cannot be done:
// each item is one refusal, said at the key.
use parso::cbor::ReadCbor;
use parso::json::{ByFromStr, ReadJson, Serde, Text};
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

// One conversion a direction: a field is read by one of `as`, `from`
// and `try_from`, and written by one of `as` and `into` — the other
// key refused where it stands.
#[derive(ReadJson)]
struct AsBesideFrom {
    #[parso(as = secs, from = u16)]
    a: i64,
}

#[derive(ReadJson)]
struct AsBesideInto {
    #[parso(as = secs, into = u16)]
    a: i64,
}

#[derive(ReadJson)]
struct FromBesideTryFrom {
    #[parso(from = u16, try_from = i64)]
    a: i64,
}

// An adapter reads and writes a field alone: not beside `validate`,
// `flatten` or `rest`.
#[derive(ReadJson)]
struct AsBesideValidate {
    #[parso(as = secs, validate = v)]
    a: i64,
}

// An `Option` field's adapter is one of an `Option`.
#[derive(ReadJson)]
struct AsOfOption {
    #[parso(as = secs)]
    a: Option<i64>,
}

// A `Vec` field's adapter is one of a `Vec`.
#[derive(ReadJson)]
struct AsOfVec {
    #[parso(as = secs)]
    a: Vec<i64>,
}

// `as` takes a type.
#[derive(ReadJson)]
struct AsNoType {
    #[parso(as)]
    a: i64,
}

// An adapter the field's type has no `ReadAs` for: the trait's own
// refusal, E0277 at the field.
#[derive(ReadJson)]
struct AsWrong {
    #[parso(as = Vec<Text<ByFromStr>>)]
    a: u32,
}

// A field of a type serde does not deserialize: the `Serde` adapter's
// own refusal, E0277 at the field.
#[derive(ReadJson)]
struct SerdeOfNone {
    #[parso(as = Serde)]
    a: Plain,
}

/// A type of no serde impl, for the row above.
struct Plain;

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
