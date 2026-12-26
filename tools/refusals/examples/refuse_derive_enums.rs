//! What the shared attributes refuse of an enum's variants, each where it
//! stands: `other` of a variant with fields, `default` beside another key,
//! `rename_all` of a variant with fields by place, `flatten` and `rest` in
//! a variant, a `tag` of a variant and an enum's key of one.

use parso::cbor::ReadCbor;
use parso::json::{ReadJson, WriteJson};
use parso::msgpack::ReadMsgpack;
use parso::toml::ReadToml;

// `other` of a variant of two fields: it is said of one with none, or of
// one that holds the name.
#[derive(ReadJson)]
enum OtherOfFields {
    A,
    #[parso(other)]
    B(u8, u8),
}

// `default` beside another key.
#[derive(ReadJson)]
#[parso(tag = "t")]
enum DefaultBeside {
    A,
    #[parso(default, alias = "a")]
    B,
}

// `rename_all` of a variant with fields by place.
#[derive(ReadJson)]
enum RenamedTuple {
    A(u8, u8),
    #[parso(rename_all = "camelCase")]
    B(u8, u8),
}

// `flatten` in a variant.
#[derive(ReadJson)]
enum FlattenedVariant {
    A,
    #[parso(flatten)]
    B,
}

// `rest` in a variant.
#[derive(ReadJson)]
enum RestVariant {
    A,
    #[parso(rest)]
    B,
}

// `tag` of a variant: it is the enum's.
#[derive(ReadJson)]
enum TaggedVariant {
    A,
    #[parso(tag = "t")]
    B,
}

// An enum with no variants has no value to read or write.
#[derive(ReadJson, ReadMsgpack, ReadCbor, ReadToml, WriteJson)]
enum Empty {}

fn main() {}
