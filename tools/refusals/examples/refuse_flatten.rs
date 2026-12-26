// What a `flatten` is refused for, at compile time and at the flattened
// field: a `rest` of the flattened struct's own, which no key would
// reach, and a key two fields would read, which the writer would write
// twice and the reader refuse as given twice.
use parso::json::ReadJson;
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
