//! The serde bridge as the facade reads and writes it: `Serde` as a
//! value at the top level — `read::<Serde<T>>` — and as a field's
//! adapter, `as = Serde`, in the five formats whose DOM speaks for
//! it: a field of another crate's type, beyond every derive of the
//! format's own (an `IpAddr`); the adapter composed, `as = Vec<Serde>`
//! of a serde-derived enum and `as = Option<Serde>`. JSON is held to
//! serde_json's own words wherever it has one — an enum's shape, an
//! `IpAddr`'s spelling, an integer's map key — and the kinds a format
//! alone has are refused at the bytes of the value they stand in, none
//! of them with a serde form: MessagePack's ext, CBOR's simple values,
//! BSON's object ids, TOML's null.

use parso::format::serde::Serde;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// A field of another crate's type — no `Read` of any format's own
/// reaches an `IpAddr` — read and written as its serde, in the five
/// formats the bridge speaks.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Peer {
    #[parso(as = Serde)]
    addr: IpAddr,
}

/// An enum of every serde shape: a unit, a newtype, a tuple and a
/// struct variant.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Shape {
    Unit,
    Newtype(u8),
    Tuple(u8, u8),
    Struct { a: u8 },
}

/// The field's adapter composed: `as = Vec<Serde>` of a serde-derived
/// enum, and `as = Option<Serde>`.
#[derive(Debug, PartialEq)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Held {
    #[parso(as = Vec<Serde>)]
    shapes: Vec<Shape>,
    #[parso(as = Option<Serde>)]
    gate: Option<IpAddr>,
}

mod json {
    use crate::{Held, Peer, Shape};
    use parso::json;
    use parso::json::Serde;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    #[test]
    fn a_field_of_serde_round_trips_as_serde_json_writes_it() {
        let peer = Peer { addr: "127.0.0.1".parse().unwrap() };
        let text = json::write(&peer).unwrap();
        // serde_json's spelling of an `IpAddr`, ours the same
        assert_eq!(text, r#"{"addr":"127.0.0.1"}"#);
        assert_eq!(json::read::<Peer>(&text).unwrap(), peer);
    }

    #[test]
    fn a_vec_of_a_serde_enum_round_trips() {
        let held = Held {
            shapes: vec![Shape::Unit, Shape::Newtype(1), Shape::Tuple(1, 2), Shape::Struct { a: 1 }],
            gate: Some("::1".parse().unwrap()),
        };
        let text = json::write(&held).unwrap();
        // the enum's shapes exactly as serde_json writes them
        let want = format!(r#"{{"shapes":{},"gate":"::1"}}"#, serde_json::to_string(&held.shapes).unwrap());
        assert_eq!(text, want);
        assert_eq!(json::read::<Held>(&text).unwrap(), held);

        // a `None` is a key left out, as a field's `None` is
        let none = Held { shapes: Vec::new(), gate: None };
        assert_eq!(json::write(&none).unwrap(), r#"{"shapes":[]}"#);
        assert_eq!(json::read::<Held>(r#"{"shapes":[]}"#).unwrap(), none);
    }

    #[test]
    fn any_serde_value_reads_and_writes_at_the_top_level() {
        let doc = r#"{"a":[1,2.5,"x",null,true]}"#;
        let v: Serde<serde_json::Value> = json::read(doc).unwrap();
        assert_eq!(v.0, serde_json::from_str::<serde_json::Value>(doc).unwrap());
        // and writes back as serde_json does
        assert_eq!(json::write(&v).unwrap(), serde_json::to_string(&v.0).unwrap());
    }

    /// The serde walk's own error, its path built by the bridge — each
    /// field name, each index — at the bytes of the value the type was
    /// read from.
    #[test]
    fn an_error_of_the_serde_walk_carries_the_path_and_the_bytes() {
        #[derive(Debug, Deserialize)]
        struct Peers {
            #[allow(dead_code)] // read to fail, never looked at
            peers: Vec<Peer>,
        }
        #[derive(Debug, Deserialize)]
        struct Peer {
            #[allow(dead_code)] // read to fail, never looked at
            addr: Addr,
        }
        #[derive(Debug, Deserialize)]
        struct Addr {
            #[allow(dead_code)] // read to fail, never looked at
            port: u16,
        }

        let doc = r#"{"peers":[{"addr":{"port":80}},{"addr":{"port":"eighty"}}]}"#;
        let e = json::read::<Serde<Peers>>(doc).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (
                Some(0..59),
                "at `peers[1].addr.port`: expected u16, found string \"eighty\" (byte 0)".to_string(),
            ),
        );
    }

    /// A map's integer key writes as its digits, as serde_json writes it.
    #[test]
    fn an_integers_map_key_writes_as_its_digits() {
        let map = BTreeMap::from([(1u8, 2u8), (10u8, 20u8)]);
        assert_eq!(json::write(&Serde(&map)).unwrap(), serde_json::to_string(&map).unwrap());
        assert_eq!(json::write(&Serde(&map)).unwrap(), r#"{"1":2,"10":20}"#);
    }

    /// An `f32` through the bridge is written by its own shortest text,
    /// as the format's own `f32` write has it — the bridge once widened
    /// one to its `f64` spelling.
    #[test]
    fn an_f32_is_written_as_the_format_writes_one() {
        assert_eq!(json::write(&Serde(0.1f32)).unwrap(), "0.1");
        assert_eq!(json::write(&Serde(0.1f32)).unwrap(), json::write(&0.1f32).unwrap());
    }
}

mod msgpack {
    use crate::{Held, Peer, Shape};
    use parso::msgpack;
    use parso::msgpack::Serde;
    use serde::{Deserialize, Serialize};

    #[test]
    fn a_field_of_serde_round_trips() {
        let peer = Peer { addr: "127.0.0.1".parse().unwrap() };
        assert_eq!(msgpack::read::<Peer>(&msgpack::write(&peer).unwrap()).unwrap(), peer);

        let held = Held {
            shapes: vec![Shape::Unit, Shape::Newtype(1), Shape::Tuple(1, 2), Shape::Struct { a: 1 }],
            gate: Some("::1".parse().unwrap()),
        };
        assert_eq!(msgpack::read::<Held>(&msgpack::write(&held).unwrap()).unwrap(), held);

        // a `None` is a nil, as a field's `None` is
        let none = Held { shapes: Vec::new(), gate: None };
        assert_eq!(msgpack::read::<Held>(&msgpack::write(&none).unwrap()).unwrap(), none);
    }

    #[test]
    fn any_serde_type_reads_and_writes_at_the_top_level() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Rec {
            name: String,
            port: u16,
        }
        let rec = Serde(Rec { name: "parso".to_string(), port: 8080 });
        assert_eq!(msgpack::read::<Serde<Rec>>(&msgpack::write(&rec).unwrap()).unwrap(), rec);
    }

    /// The serde walk's own error, its path built by the bridge — each
    /// field name, each index — at the bytes of the value the type was
    /// read from.
    #[test]
    fn an_error_of_the_serde_walk_carries_the_path_and_the_bytes() {
        #[derive(Serialize)]
        struct Peers {
            peers: Vec<Peer>,
        }
        #[derive(Serialize)]
        struct Peer {
            addr: Addr,
        }
        #[derive(Serialize)]
        struct Addr {
            port: Port,
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Port {
            Num(u16),
            Text(String),
        }
        #[derive(Debug, Deserialize)]
        struct Read {
            #[allow(dead_code)] // read to fail, never looked at
            peers: Vec<ReadPeer>,
        }
        #[derive(Debug, Deserialize)]
        struct ReadPeer {
            #[allow(dead_code)] // read to fail, never looked at
            addr: ReadAddr,
        }
        #[derive(Debug, Deserialize)]
        struct ReadAddr {
            #[allow(dead_code)] // read to fail, never looked at
            port: u16,
        }

        let doc = Peers {
            peers: vec![
                Peer { addr: Addr { port: Port::Num(80) } },
                Peer { addr: Addr { port: Port::Text("eighty".to_string()) } },
            ],
        };
        let bytes = msgpack::write(&Serde(&doc)).unwrap();
        let e = msgpack::read::<Serde<Read>>(&bytes).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (
                Some(0..bytes.len()),
                "at `peers[1].addr.port`: expected u16, found string \"eighty\" (byte 0)".to_string(),
            ),
        );
    }

    /// An ext is refused — it has no serde form — at the bytes of it.
    #[test]
    fn an_ext_is_refused() {
        let e = msgpack::read::<Serde<u64>>(b"\xd4\x01\x2a").unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (Some(0..3), "MessagePack ext has no serde form at byte 0".to_string()),
        );
    }

    /// Bytes are bytes: a `bin` reads as serde's borrowed byte array,
    /// and a sequence of its own items as a `Vec<u8>` — serde's
    /// `Vec<u8>` is a sequence, not a byte array, so a `bin` does not
    /// read as one.
    #[test]
    fn bytes_read_as_bytes() {
        assert_eq!(msgpack::read::<Serde<&[u8]>>(b"\xc4\x03abc").unwrap().0, b"abc".to_vec());
        assert_eq!(msgpack::read::<Serde<Vec<u8>>>(b"\x93\x01\x02\x03").unwrap().0, vec![1, 2, 3]);
    }

    /// An `f32` through the bridge is the `f32` code, as the format's
    /// own write has it — the bridge once widened one to the `f64`
    /// code. (The read back as one is a pin, not a measure: the parent
    /// read one back too, its widening exact both ways.)
    #[test]
    fn an_f32_is_written_as_the_format_writes_one() {
        assert_eq!(msgpack::write(&Serde(0.1f32)).unwrap(), vec![0xCA, 0x3D, 0xCC, 0xCC, 0xCD]);
        assert_eq!(msgpack::write(&Serde(0.1f32)).unwrap(), msgpack::write(&0.1f32).unwrap());
        assert_eq!(msgpack::read::<Serde<f32>>(&[0xCA, 0x3D, 0xCC, 0xCC, 0xCD]).unwrap().0, 0.1f32);
    }
}

mod cbor {
    use crate::{Held, Peer, Shape};
    use parso::cbor;
    use parso::cbor::Serde;
    use serde::{Deserialize, Serialize};

    #[test]
    fn a_field_of_serde_round_trips() {
        let peer = Peer { addr: "127.0.0.1".parse().unwrap() };
        assert_eq!(cbor::read::<Peer>(&cbor::write(&peer).unwrap()).unwrap(), peer);

        let held = Held {
            shapes: vec![Shape::Unit, Shape::Newtype(1), Shape::Tuple(1, 2), Shape::Struct { a: 1 }],
            gate: Some("::1".parse().unwrap()),
        };
        assert_eq!(cbor::read::<Held>(&cbor::write(&held).unwrap()).unwrap(), held);

        // a `None` is a null, as a field's `None` is
        let none = Held { shapes: Vec::new(), gate: None };
        assert_eq!(cbor::read::<Held>(&cbor::write(&none).unwrap()).unwrap(), none);
    }

    #[test]
    fn any_serde_type_reads_and_writes_at_the_top_level() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Rec {
            name: String,
            port: u16,
        }
        let rec = Serde(Rec { name: "parso".to_string(), port: 8080 });
        assert_eq!(cbor::read::<Serde<Rec>>(&cbor::write(&rec).unwrap()).unwrap(), rec);
    }

    /// The serde walk's own error, its path built by the bridge — each
    /// field name, each index — at the bytes of the value the type was
    /// read from.
    #[test]
    fn an_error_of_the_serde_walk_carries_the_path_and_the_bytes() {
        #[derive(Serialize)]
        struct Peers {
            peers: Vec<Peer>,
        }
        #[derive(Serialize)]
        struct Peer {
            addr: Addr,
        }
        #[derive(Serialize)]
        struct Addr {
            port: Port,
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Port {
            Num(u16),
            Text(String),
        }
        #[derive(Debug, Deserialize)]
        struct Read {
            #[allow(dead_code)] // read to fail, never looked at
            peers: Vec<ReadPeer>,
        }
        #[derive(Debug, Deserialize)]
        struct ReadPeer {
            #[allow(dead_code)] // read to fail, never looked at
            addr: ReadAddr,
        }
        #[derive(Debug, Deserialize)]
        struct ReadAddr {
            #[allow(dead_code)] // read to fail, never looked at
            port: u16,
        }

        let doc = Peers {
            peers: vec![
                Peer { addr: Addr { port: Port::Num(80) } },
                Peer { addr: Addr { port: Port::Text("eighty".to_string()) } },
            ],
        };
        let bytes = cbor::write(&Serde(&doc)).unwrap();
        let e = cbor::read::<Serde<Read>>(&bytes).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (
                Some(0..bytes.len()),
                "at `peers[1].addr.port`: expected u16, found string \"eighty\" (byte 0)".to_string(),
            ),
        );
    }

    /// A tag is what it holds: an epoch time's tag reads as the integer
    /// under it.
    #[test]
    fn a_tag_is_what_it_holds() {
        assert_eq!(cbor::read::<Serde<u64>>(b"\xc1\x01").unwrap().0, 1);
    }

    /// A simple value is refused — it has no serde form — at the bytes
    /// of it.
    #[test]
    fn a_simple_value_is_refused() {
        let e = cbor::read::<Serde<u64>>(b"\xf8\x20").unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (Some(0..2), "a CBOR simple value has no serde form at byte 0".to_string()),
        );
    }

    /// An `f32` through the bridge is widened, as CBOR's own `f32`
    /// write has it — the shortest width holding the value, five
    /// bytes for `0.1f32`.
    #[test]
    fn an_f32_is_written_as_the_format_writes_one() {
        assert_eq!(cbor::write(&Serde(0.1f32)).unwrap(), vec![0xFA, 0x3D, 0xCC, 0xCC, 0xCD]);
        assert_eq!(cbor::write(&Serde(0.1f32)).unwrap(), cbor::write(&0.1f32).unwrap());
    }
}

mod bson {
    use crate::{Held, Peer, Shape};
    use parso::bson;
    use parso::bson::Serde;
    use parso::bson::WriteBson;
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;

    #[test]
    fn a_field_of_serde_round_trips() {
        let peer = Peer { addr: "127.0.0.1".parse().unwrap() };
        assert_eq!(bson::read::<Peer>(&bson::write(&peer).unwrap()).unwrap(), peer);

        let held = Held {
            shapes: vec![Shape::Unit, Shape::Newtype(1), Shape::Tuple(1, 2), Shape::Struct { a: 1 }],
            gate: Some("::1".parse().unwrap()),
        };
        assert_eq!(bson::read::<Held>(&bson::write(&held).unwrap()).unwrap(), held);

        // a `None` is a null, as a field's `None` is
        let none = Held { shapes: Vec::new(), gate: None };
        assert_eq!(bson::read::<Held>(&bson::write(&none).unwrap()).unwrap(), none);
    }

    #[test]
    fn any_serde_type_reads_and_writes_at_the_top_level() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Rec {
            name: String,
            port: u16,
        }
        let rec = Serde(Rec { name: "parso".to_string(), port: 8080 });
        assert_eq!(bson::read::<Serde<Rec>>(&bson::write(&rec).unwrap()).unwrap(), rec);
    }

    /// The serde walk's own error, its path built by the bridge — each
    /// field name, each index — at the bytes of the value the type was
    /// read from.
    #[test]
    fn an_error_of_the_serde_walk_carries_the_path_and_the_bytes() {
        #[derive(Serialize)]
        struct Peers {
            peers: Vec<Peer>,
        }
        #[derive(Serialize)]
        struct Peer {
            addr: Addr,
        }
        #[derive(Serialize)]
        struct Addr {
            port: Port,
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Port {
            Num(u16),
            Text(String),
        }
        #[derive(Debug, Deserialize)]
        struct Read {
            #[allow(dead_code)] // read to fail, never looked at
            peers: Vec<ReadPeer>,
        }
        #[derive(Debug, Deserialize)]
        struct ReadPeer {
            #[allow(dead_code)] // read to fail, never looked at
            addr: ReadAddr,
        }
        #[derive(Debug, Deserialize)]
        struct ReadAddr {
            #[allow(dead_code)] // read to fail, never looked at
            port: u16,
        }

        let doc = Peers {
            peers: vec![
                Peer { addr: Addr { port: Port::Num(80) } },
                Peer { addr: Addr { port: Port::Text("eighty".to_string()) } },
            ],
        };
        let bytes = bson::write(&Serde(&doc)).unwrap();
        let e = bson::read::<Serde<Read>>(&bytes).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (
                Some(0..bytes.len()),
                "at `peers[1].addr.port`: expected u16, found string \"eighty\" (byte 0)".to_string(),
            ),
        );
    }

    /// An object id is refused — it has no serde form — at the bytes of
    /// the document it stands in.
    #[test]
    fn a_bson_kind_with_no_serde_form_is_refused() {
        // one document, `b` an object id of twelve zero bytes
        let mut doc = Vec::new();
        doc.extend(20i32.to_le_bytes());
        doc.push(0x07);
        doc.extend(b"b\0");
        doc.extend([0u8; 12]);
        doc.push(0x00);
        let e = bson::read::<Serde<u64>>(&doc).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (Some(0..doc.len()), "a BSON object id has no serde form at byte 0".to_string()),
        );
    }

    /// Bytes are bytes: a binary reads as serde's own lenient bytes — a
    /// `String` takes UTF-8 ones — its subtype not kept on the way
    /// back.
    #[test]
    fn bytes_read_as_bytes() {
        #[derive(WriteBson)]
        struct Raw {
            b: parso::bson::Binary<'static>,
        }
        #[derive(Debug, Deserialize, PartialEq)]
        struct Rec {
            b: String,
        }
        let bytes = bson::write(&Raw { b: parso::bson::Binary { subtype: 2, bytes: Cow::Borrowed(&b"abcd"[..]) } }).unwrap();
        assert_eq!(bson::read::<Serde<Rec>>(&bytes).unwrap().0, Rec { b: "abcd".to_string() });
    }

    /// An `f32` through the bridge is widened: BSON has a double alone,
    /// as its own `f32` write has it. A document is a map, so the
    /// comparison stands in one.
    #[test]
    fn an_f32_is_written_as_the_format_writes_one() {
        let map = std::collections::BTreeMap::from([("x", 0.1f32)]);
        let bytes = bson::write(&Serde(&map)).unwrap();
        assert_eq!(bytes, bson::write(&map).unwrap());
        // the double is `f64::from(0.1f32)`, as the typed write of that
        assert_eq!(
            bytes,
            [0x10, 0x00, 0x00, 0x00, 0x01, b'x', 0x00, 0x00, 0x00, 0x00, 0xA0, 0x99, 0x99, 0xB9, 0x3F, 0x00]
        );
        assert_eq!(bytes, bson::write(&std::collections::BTreeMap::from([("x", f64::from(0.1f32))])).unwrap());
    }
}

mod toml {
    use crate::{Held, Peer, Shape};
    use parso::toml;
    use parso::toml::Serde;
    use parso::toml::ReadToml;
    use serde::{Deserialize, Serialize};

    #[test]
    fn a_field_of_serde_round_trips() {
        let peer = Peer { addr: "127.0.0.1".parse().unwrap() };
        assert_eq!(toml::read::<Peer>(&toml::write(&peer).unwrap()).unwrap(), peer);

        let held = Held {
            shapes: vec![Shape::Unit, Shape::Newtype(1), Shape::Tuple(1, 2), Shape::Struct { a: 1 }],
            gate: Some("::1".parse().unwrap()),
        };
        assert_eq!(toml::read::<Held>(&toml::write(&held).unwrap()).unwrap(), held);

        // a `None` is a key left out, as a field's `None` is
        let none = Held { shapes: Vec::new(), gate: None };
        assert_eq!(toml::read::<Held>(&toml::write(&none).unwrap()).unwrap(), none);
    }

    #[test]
    fn any_serde_type_reads_and_writes_at_the_top_level() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Rec {
            name: String,
            port: u16,
        }
        let rec = Serde(Rec { name: "parso".to_string(), port: 8080 });
        assert_eq!(toml::read::<Serde<Rec>>(&toml::write(&rec).unwrap()).unwrap(), rec);
    }

    /// The serde walk's own error, its path built by the bridge — each
    /// field name, each index. A TOML document is read from its tree,
    /// which keeps where each value starts, so the span is that byte
    /// and not the value's extent.
    #[test]
    fn an_error_of_the_serde_walk_carries_the_path() {
        #[derive(Serialize)]
        struct Peers {
            peers: Vec<Peer>,
        }
        #[derive(Serialize)]
        struct Peer {
            addr: Addr,
        }
        #[derive(Serialize)]
        struct Addr {
            port: Port,
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Port {
            Num(u16),
            Text(String),
        }
        #[derive(Debug, Deserialize)]
        struct Read {
            #[allow(dead_code)] // read to fail, never looked at
            peers: Vec<ReadPeer>,
        }
        #[derive(Debug, Deserialize)]
        struct ReadPeer {
            #[allow(dead_code)] // read to fail, never looked at
            addr: ReadAddr,
        }
        #[derive(Debug, Deserialize)]
        struct ReadAddr {
            #[allow(dead_code)] // read to fail, never looked at
            port: u16,
        }

        let doc = Peers {
            peers: vec![
                Peer { addr: Addr { port: Port::Num(80) } },
                Peer { addr: Addr { port: Port::Text("eighty".to_string()) } },
            ],
        };
        let text = toml::write(&Serde(&doc)).unwrap();
        let e = toml::read::<Serde<Read>>(&text).unwrap_err();
        assert_eq!(
            (e.span(), e.to_string()),
            (Some(0..0), "at `peers[1].addr.port`: expected u16, found string \"eighty\" (byte 0)".to_string()),
        );
    }

    /// A datetime is its text, RFC 3339 where it carries an offset, the
    /// format's own words where it does not — so a `String` field reads
    /// one whole.
    #[test]
    fn a_datetime_is_its_text() {
        #[derive(ReadToml, Debug, PartialEq)]
        struct When {
            #[parso(as = Serde)]
            at: String,
        }
        assert_eq!(
            toml::read::<When>("at = 2026-11-22T10:00:00Z\n").unwrap(),
            When { at: "2026-11-22T10:00:00Z".to_string() },
        );
    }

    /// Null is refused: TOML has none.
    #[test]
    fn null_is_refused() {
        let e = toml::write(&Serde(None::<u8>)).unwrap_err();
        assert_eq!(e.to_string(), "TOML has no null");
    }

    /// An `f32` through the bridge is widened: TOML's float is an
    /// `f64`, as its own `f32` write has it — the `f64`'s text. A
    /// document is a table, so the comparison stands in one.
    #[test]
    fn an_f32_is_written_as_the_format_writes_one() {
        let map = std::collections::BTreeMap::from([("x", 0.1f32)]);
        let text = toml::write(&Serde(&map)).unwrap();
        assert_eq!(text, toml::write(&map).unwrap());
        // the `f64`'s text, as the typed write of `f64::from(0.1f32)`
        assert_eq!(text, "x = 0.10000000149011612\n");
        assert_eq!(text, toml::write(&std::collections::BTreeMap::from([("x", f64::from(0.1f32))])).unwrap());
    }
}
