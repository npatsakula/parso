//! The untagged order check of the record formats by what a variant
//! writes: a pair of variants no leaf of which tells apart — the kinds
//! of value the later one writes, its `Read::WRITTEN`, being none the
//! earlier one reads, its `Read::KINDS` — is refused in the read
//! itself, an inline `const`'s `assert!` (E0080) at the later variant,
//! unless the enum says `#[parso(allow_undecided)]`. What a type reads
//! and what it writes are said apart here: integers read and write the
//! integer kind, floats read any number and write only the float kind,
//! an `Option` writes its `T`'s kinds and a null — so a float before
//! an integer is refused (the float reads the integer's own kind) and
//! an integer before a float is not (the float writes no kind the
//! integer reads), which is the check the earlier order check could
//! not make, one NUMBER saying nothing of the pair.

use parso::msgpack::ReadMsgpack;

// A float first, an integer second: `F` reads any number, so what `I`
// writes — the integer kind — reads back as `F` (`7` as `7.0`).
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum FI {
    F(f64),
    I(u64),
}

// Alike kinds: a `char` writes a one-character text, which a `String`
// reads whole.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum Al {
    A(String),
    B(char),
}

// A `NonZero` integer writes the integer kind an unsigned reads.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum U {
    A(u64),
    B(std::num::NonZeroU64),
}

// An `Option` after its plain: it writes what the plain does and a
// null, so the plain reads every value it writes.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum OptAfter {
    A(String),
    B(Option<String>),
}

// The kinds are shallow: a `u64` writes the integer kind a `u8` reads,
// and what `Big` writes that does not fit a `u8` is refused at the
// read, not told apart here.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum SmallBig {
    Small(u8),
    Big(u64),
}

fn main() {}
