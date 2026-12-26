//! What each format is fuzzed through: its `Value`, a derived struct
//! and enum of most field kinds, its prefix and streaming reads. Their
//! fields are read into and never looked at.
#![allow(dead_code)]

use crate::fuzz::fuzz;
use parso_core::stream::Buffered;
use std::collections::{BTreeMap, HashMap};
use std::borrow::Cow;

#[derive(parso_json::ReadJson, parso_json::WriteJson, Debug)]
pub struct J<'a> { a: Option<u64>, b: Vec<f64>, c: Option<Cow<'a, str>>, d: Option<&'a str>, e: Option<HashMap<String, i32>>, f: Option<Box<J<'a>>>, g: Option<JE>, h: Option<(u8, String)>, i: Option<bool>, k: Option<i8> }
#[derive(parso_json::ReadJson, parso_json::WriteJson, Debug)]
pub enum JE { A, B(u32), C { x: String } }
#[derive(parso_json::ReadJson, parso_json::WriteJson, Debug)]
#[parso(untagged, allow_undecided)]
pub enum JU { S(String), N(u64), L(Vec<JU>) }
#[derive(parso_json::ReadJson, Debug)]
#[parso(tag = "t")]
pub enum JT { A { x: u8 }, B { y: Option<String> } }

#[derive(parso_msgpack::ReadMsgpack, parso_cbor::ReadCbor, parso_bson::ReadBson, parso_toml::ReadToml, Debug)]
pub struct R { a: Option<u64>, b: Option<Vec<f64>>, c: Option<String>, e: Option<BTreeMap<String, i32>>, f: Option<Box<R>>, g: Option<RE>, i: Option<bool>, k: Option<i8>, l: Option<f32>, m: Option<i64> }
#[derive(parso_msgpack::ReadMsgpack, parso_cbor::ReadCbor, parso_bson::ReadBson, parso_toml::ReadToml, Debug)]
pub enum RE { A, B(u32), C { x: String } }
#[derive(parso_msgpack::ReadMsgpack, parso_cbor::ReadCbor, Debug)]
#[parso(untagged)]
pub enum RU { S(String), N(u64), L(Vec<RU>) }

#[derive(parso_protobuf::ReadProto, Debug)]
pub struct P<'a> {
    #[parso(key = 1)] a: u64, #[parso(key = 2)] b: i32, #[parso(key = 3)] c: &'a str, #[parso(key = 4)] d: Vec<u32>,
    #[parso(key = 5)] e: Option<Box<P<'a>>>, #[parso(key = 6)] f: Vec<&'a [u8]>, #[parso(key = 7)] g: f64, #[parso(key = 8)] h: parso_protobuf::Sint<i64>,
    #[parso(key = 9)] i: bool, #[parso(key = 10)] j: Vec<String>,
}

#[derive(parso_der::ReadDer, Debug)]
pub struct D<'a> { a: i64, b: Option<bool>, c: Vec<parso_der::Oid<'a>>, d: parso_der::BitString<'a>, #[der(implicit = 0)] e: Option<&'a str>, #[der(explicit = 1)] f: Option<parso_der::GeneralizedTime<'a>>, g: parso_der::SetOf<parso_der::Integer<'a>> }

#[derive(parso_xml::ReadXml, Debug)]
pub struct X { #[xml(attr)] id: Option<u64>, #[parso(name = "t")] title: Option<String>, #[parso(name = "a")] items: Vec<X>, #[xml(attr)] n: Option<String> }

fn s(b: &[u8]) -> &str { std::str::from_utf8(b).unwrap_or("") }
fn lossy(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }
fn txt(v: &[&str]) -> Vec<Vec<u8>> { v.iter().map(|s| s.as_bytes().to_vec()).collect() }

/// The names of the targets, in the order `all` runs them.
pub const ALL: &[&str] = &["json", "msgpack", "cbor", "bson", "der", "protobuf", "toml", "xml", "http"];

/// Fuzzes the reads of format `t` for `secs` seconds from `seed`.
pub fn run(t: &str, secs: u64, seed: u64) -> Option<(String, u64)> {
    Some(match t {
        "json" => fuzz(t, secs, seed, &|b| {
            let x = lossy(b);
            let _ = parso_json::read::<parso_json::Value>(&x).map(|v| { let _ = parso_json::write(&v); format!("{v:?}") });
            let _ = parso_json::read::<J>(&x);
            let _ = parso_json::read::<JU>(&x);
            let _ = parso_json::read::<JT>(&x);
            let _ = parso_json::read::<Vec<JE>>(&x);
            let _ = parso_json::read_slice::<parso_json::Value>(b);
            let _ = parso_json::read_slice::<J>(b);
            let _ = parso_json::read::<HashMap<String, f32>>(&x);
            let _ = parso_json::values::<parso_json::Value>(b).take(50).count();
            let _ = parso_json::lines::<parso_json::Value>(b).take(50).count();
            let _ = parso_json::at::<parso_json::Value>(&x, "/a/0/b~1c");
            let _ = parso_json::jsonc::read::<parso_json::Value>(&x);
            let _ = parso_json::read_from::<HashMap<String, Vec<f64>>>(b);
            if let Some(p) = x.split('\n').next() { let _ = parso_json::Pointer::parse(p); let _ = parso_json::at::<parso_json::Value>("{\"a\":[1]}", p); }
        }, txt(&[r#"{"a":1,"b":[1.5,2e10,-0.0],"c":"xé😀\n","d":"y","e":{"k":-1},"f":{"a":2},"g":{"C":{"x":"q"}},"h":[1,"s"],"i":true,"k":-128}"#, r#"[1,[2,[3,{"a":null}]],"s",1e-400]"#, r#"{"t":"A","x":1}"#, "// c\n{/*x*/\"a\":1,}", "{\"a\":1}\n{\"b\":2}\n", r#""B""#, r#"[{"B":7},"A"]"#]), &[b"\\u", b"1e999", b"-", b"[", b"{\"", b"\":", b"null", b"\\ud800"]),
        "msgpack" => fuzz(t, secs, seed, &|b| {
            let _ = parso_msgpack::read::<parso_msgpack::Value>(b).map(|v| { let _ = parso_msgpack::write(&v); format!("{v:?}") });
            let _ = parso_msgpack::read::<R>(b);
            let _ = parso_msgpack::read::<RU>(b);
            let _ = parso_msgpack::read::<Vec<parso_msgpack::Ext>>(b);
            let _ = parso_msgpack::read::<parso_msgpack::Timestamp>(b);
            let _ = parso_msgpack::read::<HashMap<String, u8>>(b);
            let _ = parso_msgpack::read_prefix::<parso_msgpack::Value>(b);
            let _ = parso_msgpack::read_prefix::<R>(b);
            let mut s = Buffered::new(b); for _ in 0..5 { if !matches!(s.next(|x| parso_msgpack::read_prefix::<Vec<u8>>(x)), Ok(Some(_))) { break } }
        }, vec![parso_msgpack::write(&vec![1u32, 2, 3]).unwrap(), vec![0x82, 0xa1, b'a', 0xcf, 0, 0, 0, 0, 0, 0, 0, 1, 0xa1, b'f', 0x81, 0xa1, b'c', 0xa2, b'h', b'i'], vec![0xd6, 0xff, 0, 0, 0, 1], vec![0xc7, 12, 0xff, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1], vec![0x81, 0xa1, b'g', 0x81, 0xa1, b'C', 0x81, 0xa1, b'x', 0xa1, b'q'], vec![0x92, 0xca, 0x3f, 0x80, 0, 0, 0xcb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0]], &[]),
        "cbor" => fuzz(t, secs, seed, &|b| {
            let _ = parso_cbor::read::<parso_cbor::Value>(b).map(|v| { let _ = parso_cbor::write(&v); let _ = parso_cbor::write_canonical(&v); format!("{v:?}") });
            let _ = parso_cbor::read::<R>(b);
            let _ = parso_cbor::read::<RU>(b);
            let _ = parso_cbor::read::<Cow<str>>(b);
            let _ = parso_cbor::read::<Vec<u8>>(b);
            let _ = parso_cbor::read::<f32>(b);
            let _ = parso_cbor::read::<i128>(b);
            let _ = parso_cbor::read_canonical::<parso_cbor::Value>(b);
            let _ = parso_cbor::read_prefix::<parso_cbor::Value>(b);
            let mut s = Buffered::new(b); for _ in 0..5 { if !matches!(s.next(|x| parso_cbor::read_prefix::<Vec<u8>>(x)), Ok(Some(_))) { break } }
        }, vec![vec![0xa2, 0x61, b'a', 0x1b, 0, 0, 0, 0, 0, 0, 0, 1, 0x61, b'f', 0xa1, 0x61, b'c', 0x62, b'h', b'i'], vec![0x9f, 0x01, 0x5f, 0x41, 0x00, 0x41, 0x01, 0xff, 0x7f, 0x61, b'a', 0xff, 0xff], vec![0xc2, 0x49, 1, 0, 0, 0, 0, 0, 0, 0, 0], vec![0xf9, 0x3c, 0x00], vec![0xfa, 0x3f, 0x80, 0, 0], vec![0xd8, 0x18, 0x43, 0x82, 1, 2], vec![0xa1, 0x61, b'g', 0xa1, 0x61, b'C', 0xa1, 0x61, b'x', 0x61, b'q'], vec![0x3b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]], &[]),
        "bson" => fuzz(t, secs, seed, &|b| {
            let _ = parso_bson::read::<parso_bson::Value>(b).map(|v| { let _ = parso_bson::write(&v); format!("{v:?}") });
            let _ = parso_bson::read::<R>(b);
            let _ = parso_bson::read::<parso_bson::Document>(b);
            let _ = parso_bson::read::<HashMap<String, parso_bson::Value>>(b);
            let _ = parso_bson::read_prefix::<parso_bson::Value>(b);
            let _ = parso_bson::project::<parso_bson::Value>(b, &["a", "f.c", "e.k"]);
            let mut s = Buffered::new(b); for _ in 0..5 { if !matches!(s.next(|x| parso_bson::read_prefix::<HashMap<String, u8>>(x)), Ok(Some(_))) { break } }
        }, { let mut v = Vec::new(); v.push(parso_bson::write(&HashMap::from([("a".to_string(), 1i64)])).unwrap());
             v.push(vec![0x2b, 0, 0, 0, 0x02, b'c', 0, 3, 0, 0, 0, b'h', b'i', 0, 0x03, b'f', 0, 0x0e, 0, 0, 0, 0x10, b'm', 0, 1, 0, 0, 0, 0, 0x05, b'b', 0, 1, 0, 0, 0, 4, 0xaa, 0x07, b'o', 0, 1,2,3,4,5,6,7,8,9,10,11,12, 0]);
             v.push(vec![0x1d, 0, 0, 0, 0x0b, b'r', 0, b'a', b'b', 0, b'i', 0, 0x11, b't', 0, 1, 0, 0, 0, 2, 0, 0, 0, 0x13, b'd', 0, 0]); v }, &[]),
        "der" => fuzz(t, secs, seed, &|b| {
            let _ = parso_der::read::<parso_der::Value>(b).map(|v| { let _ = parso_der::write(&v); format!("{v:?}") });
            let _ = parso_der::read::<D>(b);
            let _ = parso_der::read::<parso_der::x509::Certificate>(b).map(|c| format!("{c:?}"));
            let _ = parso_der::read::<parso_der::Oid>(b).map(|o| o.to_string());
            let _ = parso_der::read::<parso_der::UtcTime>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read::<parso_der::GeneralizedTime>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read::<parso_der::Integer>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read::<i128>(b);
            let _ = parso_der::read::<parso_der::BmpString>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read::<parso_der::UniversalString>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read::<parso_der::TeletexString>(b).map(|o| format!("{o:?}"));
            let _ = parso_der::read_prefix::<parso_der::Value>(b);
            let _ = parso_der::x509::pem::decode(s(b));
        }, { let mut v = vec![std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../parsers/der/parser/tests/fixtures/cert.der")).unwrap()];
             v.push(vec![0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b]); v.push(b"\x17\x0d991231235959Z".to_vec()); v.push(b"\x18\x0f20240101120000Z".to_vec()); v.push(vec![0x1e, 4, 0, b'a', 0xd8, 0x00]); v.push(vec![0x02, 0x09, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]); v.push(vec![0x03, 0x02, 0x07, 0x80]);
             v.push(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../parsers/der/parser/tests/fixtures/cert.pem")).unwrap()); v }, &[]),
        "protobuf" => fuzz(t, secs, seed, &|b| {
            let _ = parso_protobuf::read::<Vec<parso_protobuf::Field>>(b).map(|v| { for f in &v { let _ = f.value.message(); } format!("{v:?}") });
            let _ = parso_protobuf::read::<P>(b);
            let _ = parso_protobuf::read_delimited::<P>(b);
            let mut s = Buffered::new(b); for _ in 0..5 { if !matches!(s.next(|x| parso_protobuf::read_delimited::<Vec<parso_protobuf::Field>>(x).map(|p| p.map(|v| v.len()))), Ok(Some(_))) { break } }
        }, vec![vec![0x08, 0x96, 0x01, 0x10, 0x7f, 0x1a, 0x02, b'h', b'i', 0x22, 0x03, 1, 2, 3, 0x2a, 0x02, 0x08, 0x01, 0x32, 0x00, 0x39, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f, 0x40, 0x03, 0x48, 0x01, 0x52, 0x01, b'z'], vec![0x0b, 0x08, 0x01, 0x0c, 0x15, 1, 2, 3, 4]], &[]),
        "toml" => fuzz(t, secs, seed, &|b| {
            let x = lossy(b);
            if let Ok(d) = parso_toml::Document::parse(&x) { let _ = d.read::<parso_toml::Value>().map(|v| { let _ = parso_toml::write(&v); format!("{v:?}") }); let _ = d.read::<R>(); }
            let _ = parso_toml::read::<R>(&x);
            let _ = parso_toml::read::<HashMap<String, f64>>(&x);
            if let Ok(mut e) = parso_toml::Editor::parse(x.clone()) { let _ = e.set("a.b", &1u32); let _ = e.remove("f"); let _ = e.insert("q", "z", &"s"); let _ = e.read::<R>(); let _ = e.span("a"); }
        }, txt(&["a = 1\nb = [1.5, inf, nan, -0.0, 1e3]\nc = \"x\\u00e9\\n\"\n[e]\nk = -1\n[f]\na = 2\n[[t]]\nx = 1979-05-27T07:32:00Z\n[g.C]\nx = 'q'\n", "a.b.c = {d = [1, {e = 2}], f.g = 3}\n\"q\".'r' = \"\"\"\nml\\\n  x\"\"\"\ns = '''lit'''\n", "d = 1979-05-27\nt = 07:32:00.999\nl = 1979-05-27T00:32:00-07:00\nh = 0xdead_beef\no = 0o777\nbb = 0b101\n"]), &[b"[[", b"]]", b"=", b"\"\"\"", b"'''", b".", b"{", b"}"]),
        "xml" => fuzz(t, secs, seed, &|b| {
            let x = lossy(b);
            let _ = parso_xml::dom(&x).map(|d| format!("{d:?}"));
            let mut e = parso_xml::events(&x); for _ in 0..10000 { match e.next_event() { Ok(Some(_)) => {}, _ => break } }
            let _ = parso_xml::read::<X>(&x, "r");
            let _ = parso_xml::each::<X>(&x, &["r"], "a", |_| Ok(()));
            let xm = parso_xml::Xml::new(); let mut e = xm.events_reader(b).with_window(16).with_max_window(1024); for _ in 0..10000 { match e.next_event() { Ok(Some(_)) => {}, _ => break } }
        }, txt(&["<?xml version=\"1.0\"?><!DOCTYPE r><r id=\"7\" n='q'><t>Du&amp;ne &#x41;&#65;</t><a id=\"1\"><t>x</t></a><![CDATA[c]]><!-- c --><?pi x?></r>", "<r xmlns='u' xmlns:p='v'><p:a p:id='2'/></r>"]), &[b"<", b"</", b">", b"/>", b"&", b";", b"=\"", b"<![CDATA[", b"]]>", b"<!--", b"-->", b"xmlns:"]),
        "http" => fuzz(t, secs, seed, &|b| {
            for p in [parso_http::Profile::Strict, parso_http::Profile::Compatible, parso_http::Profile::Lenient] {
                let ps = parso_http::Parser::new(p);
                if let Ok(parso_core::stream::Prefix::Value(h, _)) = ps.request(b) { let _ = h.body_kind(); let _ = format!("{h:?}"); }
                if let Ok(parso_core::stream::Prefix::Value(h, _)) = ps.response(b) { let _ = h.body_kind("GET"); let _ = h.body_kind("HEAD"); let _ = format!("{h:?}"); }
            }
            let mut c = parso_http::Chunked::new(); let mut at = 0; for _ in 0..1000 { match c.read(&b[at..]) { Ok(parso_core::stream::Prefix::Value(_, t)) if t > 0 => at += t, _ => break } }
        }, txt(&["GET /a?b HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc", "5;a=\"b\\\"\"\r\nhello\r\n0\r\nT: v\r\n\r\n", "POST / HTTP/1.0\nX: a\n b\n\n"]), &[b"\r\n", b": ", b"Content-Length", b"Transfer-Encoding: chunked"]),
        _ => return None,
    })
}
