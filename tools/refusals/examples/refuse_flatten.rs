// What a `flatten` is refused for, at compile time and at the flattened
// field: a `rest` of the flattened struct's own, which no key would
// reach, and a key two fields would read, which the writer would write
// twice and the reader refuse as given twice.
use parso::json::{ReadJson, WriteJson};
use parso::msgpack::ReadMsgpack;

#[derive(ReadJson, ReadMsgpack)]
struct Kept<'i> {
    a: i64,
    #[parso(rest)]
    rest: parso::format::Rest<'i>,
}

#[derive(ReadJson)]
struct KeepsRest<'i> {
    b: i64,
    #[parso(flatten)]
    kept: Kept<'i>,
}

#[derive(ReadJson, ReadMsgpack)]
struct Inner {
    x: i64,
}

// `a_x` is the field's own name and the flattened `x` after `a_`.
#[derive(ReadMsgpack)]
struct OwnAndPrefixed {
    a_x: i64,
    #[parso(flatten, prefix = "a_")]
    a: Inner,
}

#[derive(ReadJson)]
struct Twice {
    #[parso(flatten)]
    a: Inner,
    #[parso(flatten)]
    b: Inner,
}

#[derive(ReadJson)]
struct Middle {
    #[parso(flatten, prefix = "in_")]
    inner: Inner,
}

// Two levels down: `in_x`.
#[derive(ReadJson)]
struct Deep {
    in_x: i64,
    #[parso(flatten)]
    middle: Middle,
}

#[derive(ReadMsgpack)]
struct One {
    #[parso(key = 1)]
    b: i64,
}

// An integer key is written with no prefix, so `1` is the outer `a`'s too.
#[derive(ReadMsgpack)]
struct Keyed {
    #[parso(key = 1)]
    a: i64,
    #[parso(flatten, prefix = "p_")]
    one: One,
}

fn main() {}

// A flattened map takes every key offered to it, so a field flattened
// after it would see none.
#[derive(ReadJson)]
struct MapFirst {
    #[parso(flatten)]
    extra: std::collections::BTreeMap<String, i64>,
    #[parso(flatten)]
    inner: Inner,
}

// The write's keys are checked as the read's (j2h): the `x` is written
// but never read, so the read's keys would not hold it, and each
// flattened field writes it too — the writer put it three times over,
// `{"x":1,"x":2,"x":3}`.
#[derive(ReadJson, WriteJson)]
struct WroteOnlyX {
    #[parso(skip_read)]
    x: i64,
    #[parso(flatten)]
    a: WroteInner,
    #[parso(flatten)]
    b: InnerWrote,
}

#[derive(ReadJson, WriteJson)]
struct WroteInner {
    x: i64,
}

#[derive(ReadJson, WriteJson)]
struct InnerWrote {
    #[parso(skip_read)]
    x: i64,
}

// A flattened field of a variant is checked against the variant's own
// fields, the variant's keys alone (j2p): `V`'s `x` took the key the
// flattened `Inner`'s `x` needed, so the read ended missing it.
#[derive(ReadJson)]
enum FlatInVariant {
    V {
        x: i64,
        #[parso(flatten)]
        inner: Inner,
    },
}

// A variant of one value under a `tag` has that value's fields beside
// the tag, so a key of theirs that is the tag's would be read where
// the tag is and written twice (j3c).
#[derive(ReadJson)]
#[parso(tag = "t")]
enum TagNewtype {
    N(TagInner),
}

#[derive(ReadJson)]
struct TagInner {
    t: i64,
}

// The tag's aliases are among the keys a flattened tagged enum is read
// by, so a field of the struct it is flattened into is refused one:
// this `k` would take the key where the tag's alias stands (j3y).
#[derive(ReadJson)]
#[parso(tag = "t", tag_alias = "k")]
enum TagAliased {
    A { a: i64 },
}

#[derive(ReadJson)]
struct AliasField {
    k: i64,
    #[parso(flatten)]
    e: TagAliased,
}
