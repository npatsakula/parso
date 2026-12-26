//! The untagged order check of the record formats: a pair of variants
//! no leaf of which tells apart by kind — what the later one writes may
//! read back as the earlier one — is refused in the read itself, an
//! inline `const`'s `assert!` (E0080) at the later variant, unless the
//! enum says `#[parso(allow_undecided)]`. The parent compiled every
//! one of these and what the later variant wrote read back as the
//! earlier one: `B { b: Some(1) }` as `A { a: None }`.

use parso::bson::ReadBson;
use parso::cbor::ReadCbor;
use parso::msgpack::ReadMsgpack;
use parso::toml::ReadToml;

// MessagePack: two struct variants with no key both always have — their
// objects may be empty, which both read (mu_14_optA_optB).
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum Opt {
    A { a: Option<u8> },
    B { b: Option<u8> },
}

// MessagePack: an integer and a float are one kind, NUMBER, until
// `Read::WRITTEN` splits it (mu_05).
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum Num {
    U(u64),
    F(f64),
}

// MessagePack: an `Option` reads everything its plain does (mu_11).
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum Maybe {
    A(Option<u64>),
    B(u64),
}

// TOML: the map of one is the map of the other — nothing required
// that the other does not write (tu_14).
#[derive(ReadToml)]
#[parso(untagged)]
enum Map {
    A { x: Option<u8> },
    B { y: Option<u8> },
}

// CBOR: two variants of one kind of value (c_u_cbor).
#[derive(ReadCbor)]
#[parso(untagged)]
enum Counted {
    A(u8),
    B(i16),
}

// BSON: an array both read, item by item (b_u_bson).
#[derive(ReadBson)]
#[parso(untagged)]
enum Pairs {
    A(u8, u8),
    B(u16, i64),
}

fn main() {}
