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

// One format's key in another's own namespace.
#[derive(ReadJson)]
#[json(ext = 7)]
struct JsonExt(Vec<u8>);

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
