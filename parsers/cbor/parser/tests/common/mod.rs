//! What the CBOR suites share: the case count, `ciborium`'s bytes, and
//! documents written every way the format allows.

#![allow(dead_code)]

use ciborium::value::Value as Theirs;
use parso_cbor::grammar::{half, put};
use proptest::prelude::*;

pub fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

pub fn theirs_written<T: serde::Serialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("writes");
    out
}

pub fn document() -> impl Strategy<Value = Theirs> {
    let leaf = prop_oneof![
        Just(Theirs::Null),
        any::<bool>().prop_map(Theirs::Bool),
        any::<i64>().prop_map(|n| Theirs::Integer(n.into())),
        any::<u64>().prop_map(|n| Theirs::Integer(n.into())),
        // Below `i64`, the format's own range.
        any::<u64>().prop_map(|n| Theirs::Integer((-1 - i128::from(n)).try_into().unwrap())),
        (-40i64..300).prop_map(|n| Theirs::Integer(n.into())),
        any::<f64>().prop_map(float),
        any::<f32>().prop_map(|f| float(f.into())),
        any::<u16>().prop_map(|bits| float(half(bits))),
        ".{0,40}".prop_map(Theirs::Text),
        proptest::collection::vec(any::<u8>(), 0..40).prop_map(Theirs::Bytes),
    ];
    leaf.prop_recursive(5, 96, 30, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..30).prop_map(Theirs::Array),
            proptest::collection::vec((inner.clone(), inner.clone()), 0..30).prop_map(Theirs::Map),
            // 2 and 3 are big numbers, which `ciborium` reads as integers.
            (prop_oneof![4u64..30, any::<u64>().prop_filter("a big number", |n| *n > 3)], inner)
                .prop_map(|(number, value)| Theirs::Tag(number, Box::new(value))),
        ]
    })
}

/// A float, every NaN the one of no payload: `ciborium` writes one
/// with a payload in eight bytes, whatever width holds it.
pub fn float(f: f64) -> Theirs {
    Theirs::Float(if f.is_nan() { f64::NAN } else { f })
}

/// A header in a form `wider` steps past the shortest, as far as there are.
pub fn head(out: &mut Vec<u8>, major: u8, n: u64, wider: u8) {
    let least = match n {
        0..=0x17 => 0,
        0x18..=0xFF => 1,
        0x100..=0xFFFF => 2,
        0x1_0000..=0xFFFF_FFFF => 3,
        _ => 4,
    };
    match (least + wider).min(4) {
        0 => out.push(major | n as u8),
        1 => out.extend_from_slice(&[major | 0x18, n as u8]),
        2 => {
            out.push(major | 0x19);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        3 => {
            out.push(major | 0x1A);
            out.extend_from_slice(&(n as u32).to_be_bytes());
        }
        _ => {
            out.push(major | 0x1B);
            out.extend_from_slice(&n.to_be_bytes());
        }
    }
}

/// A string whole, or in chunks cut where `cut` allows.
pub fn string(out: &mut Vec<u8>, major: u8, bytes: &[u8], how: u8, cut: impl Fn(usize) -> bool) {
    if how % 4 != 3 {
        head(out, major, bytes.len() as u64, how % 4);
        return out.extend_from_slice(bytes);
    }
    out.push(major | 0x1F);
    let mut from = 0;
    for at in (1..=bytes.len()).filter(|&at| at == bytes.len() || (at % 3 == 0 && cut(at))) {
        head(out, major, (at - from) as u64, how / 4 % 2);
        out.extend_from_slice(&bytes[from..at]);
        from = at;
    }
    out.push(0xFF);
}

/// `value` in one of the ways the format has of writing it, by `hows`
/// in turn: counts wider than they need be, containers that say none,
/// strings in chunks.
pub fn encode(value: &Theirs, hows: &mut impl Iterator<Item = u8>, out: &mut Vec<u8>) {
    let how = hows.next().expect("endless");
    let open = how % 4 == 3;
    match value {
        Theirs::Integer(n) => match i128::from(*n) {
            n @ 0.. => head(out, 0x00, n as u64, how % 4),
            n => head(out, 0x20, (-1 - n) as u64, how % 4),
        },
        Theirs::Bytes(bytes) => string(out, 0x40, bytes, how, |_| true),
        Theirs::Text(text) => string(out, 0x60, text.as_bytes(), how, |at| text.is_char_boundary(at)),
        Theirs::Array(items) => {
            match open {
                true => out.push(0x9F),
                false => head(out, 0x80, items.len() as u64, how % 4),
            }
            items.iter().for_each(|item| encode(item, hows, out));
            out.extend(open.then_some(0xFF));
        }
        Theirs::Map(pairs) => {
            match open {
                true => out.push(0xBF),
                false => head(out, 0xA0, pairs.len() as u64, how % 4),
            }
            for (key, value) in pairs {
                encode(key, hows, out);
                encode(value, hows, out);
            }
            out.extend(open.then_some(0xFF));
        }
        Theirs::Tag(number, value) => {
            head(out, 0xC0, *number, how % 4);
            encode(value, hows, out);
        }
        Theirs::Float(f) => match how % 2 {
            // The width it has, or all eight bytes.
            0 => put::f64(out, *f),
            _ => {
                out.push(0xFB);
                out.extend_from_slice(&f.to_be_bytes());
            }
        },
        scalar => ciborium::into_writer(scalar, out).expect("writes"),
    }
}
