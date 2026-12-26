//! `validate = path`: a field's value, or a whole value, checked once
//! read, a refusal said at its span and under its path.

#![cfg(all(feature = "json", feature = "msgpack"))]

use parso::{json, msgpack};

fn port(p: &u16) -> Result<(), String> {
    if *p == 0 { Err("must be between 1 and 65535".into()) } else { Ok(()) }
}

fn short(s: &String) -> Result<(), &'static str> {
    if s.len() <= 3 { Ok(()) } else { Err("longer than 3") }
}

fn ordered(r: &Range) -> Result<(), String> {
    if r.lo <= r.hi { Ok(()) } else { Err(format!("{} is past {}", r.lo, r.hi)) }
}

#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
struct Listener {
    #[parso(validate = port)]
    port: u16,
    #[parso(validate = short)]
    name: Option<String>,
    #[parso(try_from = u32, validate = port)]
    backup: u16,
}

#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson, msgpack::ReadMsgpack, msgpack::WriteMsgpack)]
#[parso(validate = ordered)]
struct Range {
    lo: u32,
    hi: u32,
}

#[derive(Debug, PartialEq, json::ReadJson, json::WriteJson)]
struct Config {
    listeners: Vec<Listener>,
    range: Range,
}

#[test]
fn a_value_that_fails_its_check_is_refused_at_its_span() {
    let ok = Listener { port: 80, name: Some("web".into()), backup: 81 };
    assert_eq!(json::read::<Listener>(r#"{"port":80,"name":"web","backup":81}"#).unwrap(), ok);
    assert_eq!(msgpack::read::<Listener>(&msgpack::write(&ok).unwrap()).unwrap(), ok);

    let e = json::read::<Config>(r#"{"listeners":[{"port":80,"backup":1},{"port":0,"backup":1}],"range":{"lo":1,"hi":2}}"#).unwrap_err();
    assert_eq!(e.to_string(), "at `listeners[1].port`: must be between 1 and 65535 (byte 45)");
    let e = json::read::<Listener>(r#"{"port":1,"name":"long","backup":1}"#).unwrap_err();
    assert!(e.to_string().contains("at `name`: longer than 3"), "{e}");
    let e = json::read::<Listener>(r#"{"port":1,"backup":70000}"#).unwrap_err();
    assert!(e.to_string().contains("at `backup`"), "{e}");
    let e = json::read::<Listener>(r#"{"port":1,"backup":0}"#).unwrap_err();
    assert!(e.to_string().contains("at `backup`: must be between"), "{e}");

    let e = json::read::<Config>(r#"{"listeners":[],"range":{"lo":3,"hi":2}}"#).unwrap_err();
    assert!(e.to_string().contains("at `range`: 3 is past 2"), "{e}");
    assert_eq!(e.span().map(|s| s.len()), Some(15));
    let bytes = msgpack::write(&Range { lo: 3, hi: 2 }).unwrap();
    assert!(msgpack::read::<Range>(&bytes).unwrap_err().to_string().contains("3 is past 2"));
    let bytes = msgpack::write(&Listener { port: 0, name: None, backup: 1 }).unwrap();
    assert!(msgpack::read::<Listener>(&bytes).unwrap_err().to_string().contains("at `port`: must be between"));
}
