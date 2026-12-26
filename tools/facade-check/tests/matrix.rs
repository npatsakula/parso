//! The shared derive, one struct a feature, read and written in every
//! map format: JSON, TOML, MessagePack, CBOR and BSON. Where serde can
//! say the same thing the bytes are serde's crate's for that format
//! (TOML's held as a value, its tables' order being the writer's), and
//! each side reads what the other wrote.

use parso::format::{Read, Rest, Write};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;

/// A type deriving every map format's read and write, and serde's.
macro_rules! every {
    ($($item:item)*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[derive(parso::json::ReadJson, parso::json::WriteJson)]
        #[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        $item
    )*};
}

/// The same without TOML, for what TOML cannot hold (a null).
macro_rules! no_toml {
    ($($item:item)*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[derive(parso::json::ReadJson, parso::json::WriteJson)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        $item
    )*};
}

fn cbor<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).unwrap();
    out
}

/// `ours` written in the four byte formats is `theirs` written by
/// serde's crates, and reads back as `ours`.
fn bytes_alike<T, S>(ours: &T, theirs: &S)
where
    T: Debug + PartialEq + Write<parso::json::Json> + Write<parso::msgpack::Msgpack> + Write<parso::cbor::Cbor> + Write<parso::bson::Bson>,
    T: for<'i> Read<'i, parso::json::Json> + for<'i> Read<'i, parso::msgpack::Msgpack> + for<'i> Read<'i, parso::cbor::Cbor> + for<'i> Read<'i, parso::bson::Bson>,
    S: Serialize,
{
    let json = parso::json::write(ours).unwrap();
    assert_eq!(json, serde_json::to_string(theirs).unwrap(), "JSON");
    assert_eq!(&parso::json::read::<T>(&json).unwrap(), ours, "JSON back");
    let mp = parso::msgpack::write(ours).unwrap();
    assert_eq!(mp, rmp_serde::to_vec_named(theirs).unwrap(), "MessagePack");
    assert_eq!(&parso::msgpack::read::<T>(&mp).unwrap(), ours, "MessagePack back");
    // CBOR: a struct's keys in the order of their bytes (RFC 8949
    // §4.2.1), serde's in the fields'; made deterministic, alike.
    let cb = parso::cbor::write(ours).unwrap();
    assert_eq!(parso::cbor::canonical(&cb).unwrap(), parso::cbor::canonical(&cbor(theirs)).unwrap(), "CBOR");
    assert_eq!(&parso::cbor::read::<T>(&cb).unwrap(), ours, "CBOR back");
    let bs = parso::bson::write(ours).unwrap();
    assert_eq!(bs, bson::serialize_to_vec(theirs).unwrap(), "BSON");
    assert_eq!(&parso::bson::read::<T>(&bs).unwrap(), ours, "BSON back");
}

/// The same in TOML, as values.
fn toml_alike<T, S>(ours: &T, theirs: &S)
where
    T: Debug + PartialEq + Write<parso::toml::Toml> + for<'t> Read<'t, parso::toml::Toml>,
    S: Serialize,
{
    let text = parso::toml::write(ours).unwrap();
    let got: toml::Value = toml::from_str(&text).unwrap();
    assert_eq!(got, toml::Value::try_from(theirs).unwrap(), "TOML:\n{text}");
    assert_eq!(&parso::toml::read::<T>(&text).unwrap(), ours, "TOML back:\n{text}");
}

/// A value whose serde twin is itself: every format alike, serde reading ours.
fn alike<T>(v: &T)
where
    T: Debug + PartialEq + Serialize + DeserializeOwned,
    T: Write<parso::json::Json> + Write<parso::msgpack::Msgpack> + Write<parso::cbor::Cbor> + Write<parso::bson::Bson> + Write<parso::toml::Toml>,
    T: for<'i> Read<'i, parso::json::Json> + for<'i> Read<'i, parso::msgpack::Msgpack> + for<'i> Read<'i, parso::cbor::Cbor> + for<'i> Read<'i, parso::bson::Bson>,
    T: for<'t> Read<'t, parso::toml::Toml>,
{
    bytes_alike(v, v);
    toml_alike(v, v);
    assert_eq!(&serde_json::from_str::<T>(&parso::json::write(v).unwrap()).unwrap(), v);
    assert_eq!(&rmp_serde::from_slice::<T>(&parso::msgpack::write(v).unwrap()).unwrap(), v);
    assert_eq!(&ciborium::from_reader::<T, _>(&parso::cbor::write(v).unwrap()[..]).unwrap(), v);
    assert_eq!(&bson::deserialize_from_slice::<T>(&parso::bson::write(v).unwrap()).unwrap(), v);
}

/// What serde's crates write of `small`, read by ours as `T` and by
/// serde as `T`: the same value, or both refuse.
fn read_alike<S, T>(small: &S)
where
    S: Serialize,
    T: Debug + PartialEq + DeserializeOwned,
    T: for<'i> Read<'i, parso::json::Json> + for<'i> Read<'i, parso::msgpack::Msgpack> + for<'i> Read<'i, parso::cbor::Cbor> + for<'i> Read<'i, parso::bson::Bson>,
    T: for<'t> Read<'t, parso::toml::Toml>,
{
    let json = serde_json::to_string(small).unwrap();
    assert_eq!(parso::json::read::<T>(&json).ok(), serde_json::from_str::<T>(&json).ok(), "JSON {json}");
    let text = toml::to_string(small).unwrap();
    assert_eq!(parso::toml::read::<T>(&text).ok(), toml::from_str::<T>(&text).ok(), "TOML {text}");
    let mp = rmp_serde::to_vec_named(small).unwrap();
    assert_eq!(parso::msgpack::read::<T>(&mp).ok(), rmp_serde::from_slice::<T>(&mp).ok(), "MessagePack");
    let cb = cbor(small);
    assert_eq!(parso::cbor::read::<T>(&cb).ok(), ciborium::from_reader::<T, _>(&cb[..]).ok(), "CBOR");
    let bs = bson::serialize_to_vec(small).unwrap();
    assert_eq!(parso::bson::read::<T>(&bs).ok(), bson::deserialize_from_slice::<T>(&bs).ok(), "BSON");
}

every! {
    #[parso(rename_all = "camelCase")]
    #[serde(rename_all = "camelCase")]
    struct Renamed {
        user_id: i64,
        #[parso(name = "full-name", alias = "fullName")]
        #[serde(rename = "full-name", alias = "fullName")]
        full_name: String,
    }

    struct Aliased {
        #[serde(rename = "fullName")]
        full_name: String,
        #[serde(rename = "userId")]
        user_id: i64,
    }

    struct Defaults {
        id: i64,
        #[parso(default = 7)]
        #[serde(default = "seven")]
        level: i64,
        #[parso(default)]
        #[serde(default)]
        tags: Vec<String>,
    }

    struct OnlyId {
        id: i64,
    }

    #[parso(default)]
    #[serde(default)]
    struct Config {
        host: String,
        port: i64,
    }

    struct OnlyPort {
        port: i64,
    }

    struct Skips {
        id: i64,
        #[parso(skip)]
        #[serde(skip)]
        cache: i64,
        #[parso(skip_if = Vec::is_empty, default)]
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        notes: Vec<String>,
    }

    struct Optional {
        id: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    }

    #[parso(deny_unknown)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        id: i64,
    }

    struct Extra {
        id: i64,
        idd: i64,
    }

    #[parso(transparent)]
    #[serde(transparent)]
    struct Meters {
        value: i64,
    }

    struct Holds {
        length: Meters,
        shape: Shape,
        event: Event,
        either: Either,
    }

    enum Shape {
        Dot,
        Circle { r: i64 },
    }

    #[parso(tag = "type")]
    #[serde(tag = "type")]
    enum Event {
        Start,
        Click { x: i64, y: i64 },
    }

    #[parso(untagged)]
    #[serde(untagged)]
    enum Either {
        Number(i64),
        Text(String),
    }

    struct Db {
        host: String,
        port: i64,
    }

    struct Server {
        name: String,
        #[parso(flatten, prefix = "db_")]
        #[serde(skip)]
        db: Db,
    }

    /// What `Server` is written as, said by hand for serde, which has no prefix.
    struct ServerFlat {
        name: String,
        db_host: String,
        db_port: i64,
    }

    #[parso(deny_unknown)]
    #[serde(deny_unknown_fields)]
    struct StrictServer {
        name: String,
        #[parso(flatten, prefix = "db_")]
        #[serde(skip)]
        db: Db,
    }
}

every! {
    /// A type with a parameter of its own: the derives bound it.
    struct Page<T> {
        title: String,
        items: Vec<T>,
    }
}

/// A type deriving the writes alone may carry the attributes its read
/// twin takes; they were not registered and it did not compile.
#[derive(parso::toml::WriteToml, parso::msgpack::WriteMsgpack, parso::cbor::WriteCbor, parso::bson::WriteBson)]
#[parso(deny_unknown)]
struct OnlyWritten {
    #[parso(default)]
    #[parso(alias = "n")]
    name: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { host: "localhost".into(), port: 80 }
    }
}

impl Default for Db {
    fn default() -> Self {
        Db { host: String::new(), port: 0 }
    }
}

fn seven() -> i64 {
    7
}

no_toml! {
    struct KeptNone {
        id: i64,
        #[parso(keep_none)]
        note: Option<String>,
    }
}

#[test]
fn names_and_renames() {
    alike(&Renamed { user_id: 1, full_name: "Ada".into() });
    // `alias` is read and not written.
    read_alike::<Aliased, Renamed>(&Aliased { full_name: "Ada".into(), user_id: 1 });
}

#[test]
fn defaults_are_expressions_and_the_containers() {
    alike(&Defaults { id: 1, level: 2, tags: vec!["a".into()] });
    read_alike::<OnlyId, Defaults>(&OnlyId { id: 1 });
    alike(&Config { host: "h".into(), port: 1 });
    read_alike::<OnlyPort, Config>(&OnlyPort { port: 8080 });
    assert_eq!(parso::json::read::<Config>(r#"{"port":8080}"#).unwrap(), Config { host: "localhost".into(), port: 8080 });
}

#[test]
fn skipped_and_skipped_if() {
    alike(&Skips { id: 1, cache: 0, notes: vec![] });
    alike(&Skips { id: 1, cache: 0, notes: vec!["n".into()] });
    // A skipped field is not written, so it reads as its default.
    let s = Skips { id: 1, cache: 9, notes: vec![] };
    assert_eq!(parso::json::write(&s).unwrap(), r#"{"id":1}"#);
}

#[test]
fn a_none_is_left_out_unless_kept() {
    alike(&Optional { id: 1, note: None });
    alike(&Optional { id: 1, note: Some("n".into()) });
    let kept = KeptNone { id: 1, note: None };
    bytes_alike(&kept, &kept);
    assert_eq!(parso::json::write(&kept).unwrap(), r#"{"id":1,"note":null}"#);
}

#[test]
fn unknown_fields_are_refused_where_denied() {
    read_alike::<Extra, Strict>(&Extra { id: 1, idd: 2 });
    let e = parso::json::read::<Strict>(r#"{"id":1,"idd":2}"#).unwrap_err().to_string();
    assert!(e.contains("unknown field `idd`") && e.contains("`id`"), "{e}");
    let e = parso::msgpack::read::<Strict>(&rmp_serde::to_vec_named(&Extra { id: 1, idd: 2 }).unwrap()).unwrap_err().to_string();
    assert!(e.contains("unknown field `idd`"), "{e}");
}

#[test]
fn a_generic_type_and_a_write_alone_derive() {
    alike(&Page { title: "t".into(), items: vec![Renamed { user_id: 1, full_name: "Ada".into() }] });
    let written = OnlyWritten { name: "a".into() };
    #[derive(Serialize)]
    struct Name {
        name: &'static str,
    }
    let name = Name { name: "a" };
    assert_eq!(parso::toml::write(&written).unwrap(), "name = \"a\"\n");
    assert_eq!(parso::msgpack::write(&written).unwrap(), rmp_serde::to_vec_named(&name).unwrap());
    assert_eq!(parso::cbor::write(&written).unwrap(), cbor(&name));
    assert_eq!(parso::bson::write(&written).unwrap(), bson::serialize_to_vec(&name).unwrap());
}

#[test]
fn enums_newtypes_and_untagged() {
    for (shape, event, either) in [
        (Shape::Dot, Event::Start, Either::Number(3)),
        (Shape::Circle { r: 2 }, Event::Click { x: 1, y: -1 }, Either::Text("t".into())),
    ] {
        alike(&Holds { length: Meters { value: 5 }, shape, event, either });
    }
}

#[test]
fn a_prefixed_flatten_is_written_flat_and_read_without_a_buffer() {
    let s = Server { name: "api".into(), db: Db { host: "pg".into(), port: 5432 } };
    let flat = ServerFlat { name: "api".into(), db_host: "pg".into(), db_port: 5432 };
    bytes_alike(&s, &flat);
    toml_alike(&s, &flat);
    assert_eq!(parso::json::write(&s).unwrap(), r#"{"name":"api","db_host":"pg","db_port":5432}"#);
    assert_eq!(parso::toml::write(&s).unwrap(), "name = \"api\"\ndb_host = \"pg\"\ndb_port = 5432\n");
    // In any order, the prefixed keys among the others.
    let read: Server = parso::json::read(r#"{"db_port":5432,"name":"api","db_host":"pg"}"#).unwrap();
    assert_eq!(read, s);
    let read: Server = parso::toml::read("db_port = 5432\nname = \"api\"\ndb_host = \"pg\"\n").unwrap();
    assert_eq!(read, s);
    // A missing flattened field is said with its prefix.
    let e = parso::json::read::<Server>(r#"{"name":"api","db_host":"pg"}"#).unwrap_err().to_string();
    assert!(e.contains("db_port"), "{e}");
    let e = parso::toml::read::<Server>("name = \"api\"\ndb_host = \"pg\"\n").unwrap_err().to_string();
    assert!(e.contains("db_port"), "{e}");
}

#[test]
fn a_prefixed_flatten_under_deny_unknown() {
    let s = StrictServer { name: "api".into(), db: Db { host: "pg".into(), port: 1 } };
    let flat = ServerFlat { name: "api".into(), db_host: "pg".into(), db_port: 1 };
    bytes_alike(&s, &flat);
    toml_alike(&s, &flat);
    // A key the flattened struct does not take is unknown, its nearest
    // the prefixed field.
    let e = parso::json::read::<StrictServer>(r#"{"name":"api","db_host":"pg","db_prot":1}"#).unwrap_err().to_string();
    assert!(e.contains("unknown field `db_prot`") && e.contains("db_port"), "{e}");
    let e = parso::toml::read::<StrictServer>("name = \"api\"\ndb_host = \"pg\"\ndb_prot = 1\n").unwrap_err().to_string();
    assert!(e.contains("db_prot"), "{e}");
    let e = parso::msgpack::read::<StrictServer>(&rmp_serde::to_vec_named(&Extra { id: 1, idd: 2 }).unwrap()).unwrap_err().to_string();
    assert!(e.contains("unknown field"), "{e}");
}

/// Borrowed text in a prefixed flatten, from the input itself.
#[derive(Debug, PartialEq)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Borrowed<'a> {
    name: &'a str,
    #[parso(flatten, prefix = "db_")]
    db: BorrowedDb<'a>,
}

#[derive(Debug, PartialEq)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct BorrowedDb<'a> {
    host: &'a str,
}

#[test]
fn a_prefixed_flatten_borrows() {
    let json = r#"{"name":"api","db_host":"pg"}"#;
    let b: Borrowed = parso::json::read(json).unwrap();
    assert_eq!(b, Borrowed { name: "api", db: BorrowedDb { host: "pg" } });
    assert!(json.as_bytes().as_ptr_range().contains(&b.db.host.as_ptr()));
    let mp = parso::msgpack::write(&b).unwrap();
    let back: Borrowed = parso::msgpack::read(&mp).unwrap();
    assert!(mp.as_ptr_range().contains(&back.db.host.as_ptr()));
    let cb = parso::cbor::write(&b).unwrap();
    assert_eq!(parso::cbor::read::<Borrowed>(&cb).unwrap(), b);
    let bs = parso::bson::write(&b).unwrap();
    assert_eq!(parso::bson::read::<Borrowed>(&bs).unwrap(), b);
}

/// Keys no field takes, kept as they stood and written back.
#[derive(Debug, PartialEq)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Kept<'i> {
    id: i64,
    #[parso(rest)]
    rest: Rest<'i>,
}

#[derive(Serialize)]
struct Wider {
    id: i64,
    a: Vec<i64>,
    b: &'static str,
}

#[test]
fn the_rest_is_kept_and_written_back() {
    let w = Wider { id: 1, a: vec![1, 2], b: "x" };
    let json = serde_json::to_string(&w).unwrap();
    let k: Kept = parso::json::read(&json).unwrap();
    assert_eq!(k.rest.keys().collect::<Vec<_>>(), [&b"a"[..], b"b"]);
    assert_eq!(parso::json::write(&k).unwrap(), json);
    let mp = rmp_serde::to_vec_named(&w).unwrap();
    assert_eq!(parso::msgpack::write(&parso::msgpack::read::<Kept>(&mp).unwrap()).unwrap(), mp);
    let cb = cbor(&w);
    assert_eq!(parso::cbor::write(&parso::cbor::read::<Kept>(&cb).unwrap()).unwrap(), cb);
    let bs = bson::serialize_to_vec(&w).unwrap();
    assert_eq!(parso::bson::write(&parso::bson::read::<Kept>(&bs).unwrap()).unwrap(), bs);
}

/// A value's bytes and place, as it stood in the input.
#[derive(Debug, PartialEq)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
struct Envelope<'i> {
    kind: parso::format::Spanned<String>,
    body: parso::format::Raw<'i>,
    seen: parso::format::WithRaw<'i, Vec<i64>>,
}

#[derive(Serialize)]
struct EnvelopeOut {
    kind: &'static str,
    body: Wider,
    seen: Vec<i64>,
}

#[test]
fn raw_spanned_and_with_raw() {
    let e = EnvelopeOut { kind: "k", body: Wider { id: 1, a: vec![2], b: "x" }, seen: vec![3, 4] };
    let json = serde_json::to_string(&e).unwrap();
    let got: Envelope = parso::json::read(&json).unwrap();
    assert_eq!(&json[got.kind.span.clone()], "\"k\"");
    assert_eq!(got.body.as_bytes(), serde_json::to_string(&e.body).unwrap().as_bytes());
    assert_eq!((got.seen.value.as_slice(), got.seen.raw.as_bytes()), (&[3, 4][..], &b"[3,4]"[..]));
    assert_eq!(parso::json::write(&got).unwrap(), json);
    let mp = rmp_serde::to_vec_named(&e).unwrap();
    let got: Envelope = parso::msgpack::read(&mp).unwrap();
    assert_eq!(got.body.as_bytes(), rmp_serde::to_vec_named(&e.body).unwrap());
    assert_eq!(&mp[got.kind.span.clone()], rmp_serde::to_vec(&"k").unwrap());
    assert_eq!(parso::msgpack::write(&got).unwrap(), mp);
    let cb = cbor(&e);
    let got: Envelope = parso::cbor::read(&cb).unwrap();
    assert_eq!(got.body.as_bytes(), cbor(&e.body));
    // The keys in the order of their bytes; the raw body as it was.
    assert_eq!(parso::cbor::canonical(&parso::cbor::write(&got).unwrap()).unwrap(), parso::cbor::canonical(&cb).unwrap());
    assert!(parso::cbor::write(&got).unwrap().windows(cbor(&e.body).len()).any(|w| w == cbor(&e.body)));
}

every! {
    struct Pt {
        x: u32,
        y: u32,
    }

    /// A `Pt` held where an array of it stands.
    struct Held {
        pt: Pt,
    }

    #[parso(tag = "t", content = "c", deny_unknown)]
    #[serde(tag = "t", content = "c", deny_unknown_fields)]
    enum Adj {
        N(u32),
    }
}

/// A `Pt` as an array and a key an adjacent enum's map does not take.
#[derive(Serialize)]
struct Beyond {
    pt: Vec<u32>,
    t: &'static str,
    c: u32,
    x: u32,
}

/// A struct is read from a map, an array only under `array` — before,
/// the shared derive took any struct's fields by place out of one and
/// passed the items after them over (the review's pb-B1, pb-B4;
/// MessagePack's own row is its tests/derive.rs).
#[test]
fn a_struct_is_read_from_an_array_only_under_array() {
    let array = parso::cbor::write(&vec![7u32, 8, 9]).unwrap();
    assert!(parso::cbor::read::<Pt>(&array).is_err());
    let beyond = Beyond { pt: vec![7, 8, 9], t: "N", c: 7, x: 9 };
    let bs = bson::serialize_to_vec(&beyond).unwrap();
    assert!(parso::bson::read::<Held>(&bs).is_err());
    assert!(parso::toml::read::<Held>("pt = [7, 8, 9]\n").is_err());
}

/// A key an adjacently tagged enum's map does not take — neither its
/// tag nor its content — is refused under `deny_unknown`, where before
/// it was passed over (the review's pc-G7; MessagePack's own row is
/// its tests/derive.rs).
#[test]
fn an_unknown_key_on_an_adjacent_enum_is_refused() {
    let beyond = Beyond { pt: vec![7, 8, 9], t: "N", c: 7, x: 9 };
    assert!(parso::cbor::read::<Adj>(&cbor(&beyond)).is_err());
    assert!(parso::bson::read::<Adj>(&bson::serialize_to_vec(&beyond).unwrap()).is_err());
    assert!(parso::toml::read::<Adj>("t = \"N\"\nc = 7\nx = 9\n").is_err());
}

