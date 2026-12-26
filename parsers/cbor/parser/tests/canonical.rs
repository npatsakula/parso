//! The core deterministic encoding (RFC 8949 §4.2.1) against
//! `ciborium`: what `canonical` and `write_canonical` make of any way of
//! writing a document is `ciborium`'s bytes of it with each map's pairs
//! sorted by their keys' bytes, and `read_canonical` takes exactly those
//! bytes; where `ciborium`'s own order, `CanonicalValue`'s, is RFC 7049
//! §3.9's length-first one (RFC 8949 §4.2.3), the two differ, pinned.

use ciborium::value::{CanonicalValue, Value as Theirs};
use parso_cbor::grammar::{half, put};
use parso_cbor::{canonical, read, read_canonical, write, write_canonical, Embedded, ErrorKind, Required, Value};
use proptest::prelude::*;
use std::collections::{BTreeMap, HashMap};

mod common;
use common::*;

/// `ciborium`'s value with each map's pairs in the order of their keys'
/// bytes as `ciborium` writes them, or `None` where a map has a key twice.
fn sorted(value: &Theirs) -> Option<Theirs> {
    Some(match value {
        Theirs::Array(items) => Theirs::Array(items.iter().map(sorted).collect::<Option<_>>()?),
        Theirs::Tag(n, v) => Theirs::Tag(*n, Box::new(sorted(v)?)),
        Theirs::Map(pairs) => {
            let mut pairs: Vec<(Vec<u8>, Theirs, Theirs)> = pairs
                .iter()
                .map(|(k, v)| Some((theirs_written(&sorted(k)?), sorted(k)?, sorted(v)?)))
                .collect::<Option<_>>()?;
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            if pairs.windows(2).any(|w| w[0].0 == w[1].0) {
                return None;
            }
            Theirs::Map(pairs.into_iter().map(|(_, k, v)| (k, v)).collect())
        }
        other => other.clone(),
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// Any way of writing a document, made deterministic, is `ciborium`'s
    /// bytes of it sorted; a key twice is refused; and the strict reading
    /// takes those bytes and no other way of writing it.
    #[test]
    fn canonical_is_ciborium_sorted_by_key_bytes(
        doc in document(),
        hows in proptest::collection::vec(any::<u8>(), 1..40),
    ) {
        let mut bytes = Vec::new();
        encode(&doc, &mut hows.iter().copied().cycle(), &mut bytes);
        let ours = canonical(&bytes);
        match sorted(&doc) {
            None => {
                let e = ours.expect_err("a key twice");
                prop_assert!(matches!(e.kind(), ErrorKind::Duplicate { what: "map key", .. }), "{e}");
                prop_assert!(read_canonical::<Value<'_>>(&bytes).is_err());
            }
            Some(theirs) => {
                let theirs = theirs_written(&theirs);
                let ours = ours.expect("deterministic");
                prop_assert_eq!(&ours, &theirs, "{:02x?}", bytes);
                // Made so twice, the same; through a value, the same.
                prop_assert_eq!(&canonical(&ours).expect("one item"), &ours);
                let value = read::<Value<'_>>(&bytes).expect("reads");
                prop_assert_eq!(&write_canonical(&value).expect("writes"), &ours);
                prop_assert!(read_canonical::<Value<'_>>(&ours).is_ok());
                prop_assert_eq!(read_canonical::<Value<'_>>(&bytes).is_ok(), bytes == ours, "{:02x?}", bytes);
            }
        }
    }

    /// Text keys alone: `ciborium`'s length-first order is the bytewise
    /// one, a string's encoding starting with its length.
    #[test]
    fn text_keys_sort_as_ciborium_canonical_value_does(
        map in proptest::collection::hash_map(".{0,30}", any::<i64>(), 0..30),
    ) {
        let theirs: BTreeMap<CanonicalValue, Theirs> = map
            .iter()
            .map(|(k, v)| (CanonicalValue::from(Theirs::Text(k.clone())), Theirs::Integer((*v).into())))
            .collect();
        prop_assert_eq!(write_canonical(&map).expect("writes"), theirs_written(&theirs));
    }

    /// `Required` is `ciborium::tag::Required`, both ways.
    #[test]
    fn required_is_ciborium_s(n in any::<u64>(), v in any::<i64>(), s in ".{0,20}") {
        let ours = write(&Required::<1, i64>(v)).expect("writes");
        prop_assert_eq!(&ours, &theirs_written(&ciborium::tag::Required::<i64, 1>(v)));
        prop_assert_eq!(read::<Required<1, i64>>(&ours).expect("reads"), Required(v));
        let theirs = theirs_written(&Theirs::Tag(n, Box::new(Theirs::Text(s.clone()))));
        prop_assert_eq!(read::<Required<0x1_0000_0000, String>>(&theirs).is_ok(), n == 0x1_0000_0000);
        // An embedded item is a byte string of its bytes under tag 24.
        let ours = write(&Embedded((s.as_str(), v))).expect("writes");
        let inner = theirs_written(&(s.as_str(), v));
        prop_assert_eq!(&ours, &theirs_written(&Theirs::Tag(24, Box::new(Theirs::Bytes(inner)))));
        prop_assert_eq!(read::<Embedded<(&str, i64)>>(&ours).expect("reads"), Embedded((s.as_str(), v)));
    }
}

/// Where keys of two major types have encodings of two lengths, RFC 8949
/// §4.2.1 (bytewise, ours) and §4.2.3 / RFC 7049 §3.9 (length-first,
/// `ciborium`'s `CanonicalValue`) order them apart: `24` is `18 18`,
/// `-1` is `20`; `100` is `18 64`, `""` is `60`.
#[test]
fn bytewise_and_length_first_orders_differ_where_rfc_8949_says() {
    let ours = write_canonical(&Value::Map(vec![
        (Value::Int(-1), Value::Int(0)),
        (Value::Int(24), Value::Int(0)),
        (Value::Text("".into()), Value::Int(0)),
        (Value::Int(100), Value::Int(0)),
    ]))
    .unwrap();
    assert_eq!(ours, b"\xa4\x18\x18\x00\x18\x64\x00\x20\x00\x60\x00");
    let theirs: BTreeMap<CanonicalValue, Theirs> = [Theirs::Integer((-1).into()), Theirs::Integer(24.into()), Theirs::Text("".into()), Theirs::Integer(100.into())]
        .into_iter()
        .map(|k| (CanonicalValue::from(k), Theirs::Integer(0.into())))
        .collect();
    assert_eq!(theirs_written(&theirs), b"\xa4\x20\x00\x60\x00\x18\x18\x00\x18\x64\x00");
    assert!(read_canonical::<Value<'_>>(&ours).is_ok());
    let e = read_canonical::<Value<'_>>(&theirs_written(&theirs)).unwrap_err();
    assert_eq!(e.offset(), Some(5), "{e}");
}

/// Each way of not being deterministic, refused at its byte.
#[test]
fn what_is_not_deterministic_is_refused_where_it_is() {
    let cases: [(&[u8], usize, &str); 11] = [
        (b"\x18\x17", 0, "an argument in its fewest bytes"),
        (b"\x19\x00\xff", 0, "an argument in its fewest bytes"),
        (b"\x3a\x00\x00\xff\xff", 0, "an argument in its fewest bytes"),
        (b"\x82\x01\x7b\x00\x00\x00\x00\x00\x00\x00\x01a", 2, "an argument in its fewest bytes"),
        (b"\x98\x01\x00", 0, "an argument in its fewest bytes"),
        (b"\xd8\x01\x00", 0, "an argument in its fewest bytes"),
        (b"\x9f\x01\xff", 0, "a length or a count"),
        (b"\x81\x7f\x61a\xff", 1, "a length or a count"),
        (b"\xfa\x3f\x80\x00\x00", 0, "a float in the narrowest width"),
        (b"\xa2\x61b\x01\x61a\x02", 4, "a key after the one before it"),
        (b"\xa2\x61a\x01\x61a\x02", 4, "map key"),
    ];
    for (bytes, at, says) in cases {
        let e = read_canonical::<Value<'_>>(bytes).unwrap_err();
        assert_eq!(e.offset(), Some(at), "{bytes:02x?}: {e}");
        assert!(e.to_string().contains(says), "{bytes:02x?}: {e}");
        // Read as written, each is a value; made deterministic, read so.
        if !says.contains("map key") {
            let value = read::<Value<'_>>(bytes).unwrap();
            let fixed = canonical(bytes).unwrap();
            assert_eq!(write_canonical(&value).unwrap(), fixed);
            assert!(read_canonical::<Value<'_>>(&fixed).is_ok());
        }
    }
    // Two-byte simple values under 32 are ill-formed (RFC 8949 §3.3) and refused everywhere.
    for bad in [&b"\xf8\x05"[..], b"\xf8\x14"] {
        assert_eq!(read::<Value<'_>>(bad).unwrap_err().offset(), Some(0), "{bad:02x?}");
        assert_eq!(read_canonical::<Value<'_>>(bad).unwrap_err().offset(), Some(0), "{bad:02x?}");
    }
    // Invalid UTF-8 in a text string is refused by read_canonical.
    assert!(read_canonical::<Value<'_>>(b"\x62\xff\xfe").is_err());
    // A float as narrow as its value, and every NaN in two bytes.
    for (f, bytes) in [(1.5f64, &b"\xf9\x3e\x00"[..]), (0.1, b"\xfb\x3f\xb9\x99\x99\x99\x99\x99\x9a"), (f64::NAN, b"\xf9\x7e\x00")] {
        assert_eq!(write_canonical(&f).unwrap(), bytes);
        assert!(read_canonical::<f64>(bytes).is_ok());
    }
    assert!(read_canonical::<u8>(b"\x01\x02").is_err());
    // Indefinite and out of order, nested: counted and sorted at each
    // depth, the bytes after each moved into place.
    let nested = b"\xbf\x61b\x9f\x01\xff\x61a\xbf\x61d\x02\x61c\x03\xff\xff";
    assert_eq!(canonical(nested).unwrap(), b"\xa2\x61a\xa2\x61c\x03\x61d\x02\x61b\x81\x01");
    let twice = canonical(b"\xa1\x61z\xbf\x61a\x01\x61a\x02\xff").unwrap_err();
    assert!(twice.to_string().contains("\"a\""), "{twice}");
}

/// A required tag, absent or another, is refused naming both; an
/// embedded item's error is at its byte in the outer input.
#[test]
fn a_tag_required_and_an_item_embedded() {
    let e = read::<Required<1, u8>>(b"\x01").unwrap_err();
    assert_eq!(e.to_string(), "expected tag 1, found no tag at byte 0");
    let e = read::<Required<1, u8>>(b"\xc2\x01").unwrap_err();
    assert_eq!(e.to_string(), "expected tag 1, found tag 2 at byte 0");
    // A tag after the one required is passed over, as any is.
    assert_eq!(read::<Required<1, u8>>(b"\xc1\xc2\x07").unwrap(), Required(7));
    // `[1, "x"]` where `[1, 2]` is wanted: the `"x"` is byte 5 of the whole.
    let e = read::<Embedded<(u8, u8)>>(b"\xd8\x18\x43\x82\x01\x61x").unwrap_err();
    assert_eq!(e.offset(), Some(5), "{e}");
    let e = read::<Embedded<u8>>(b"\xd8\x18\x5f\x41\x01\xff").unwrap_err();
    assert!(e.to_string().contains("bytes that say their length"), "{e}");
    let e = read::<Embedded<u8>>(b"\xd8\x18\x42\x01\x02").unwrap_err();
    assert_eq!(e.offset(), Some(4), "{e}");
    // Nested: an item embedded in one embedded.
    let twice = write(&Embedded(Embedded(7u8))).unwrap();
    assert_eq!(twice, b"\xd8\x18\x44\xd8\x18\x41\x07");
    assert_eq!(read::<Embedded<Embedded<u8>>>(&twice).unwrap(), Embedded(Embedded(7)));
    // Written deterministically, the embedded bytes are the item's as written.
    let m = HashMap::from([("b", 1u8), ("a", 2)]);
    assert_eq!(write_canonical(&Required::<55799, _>(m)).unwrap(), b"\xd9\xd9\xf7\xa2\x61a\x02\x61b\x01");
    let _ = (half(0), put::null);
}

#[test]
fn reader_key_validates_utf8_and_untags() {
    use parso_cbor::Format as _;
    let mut bad = parso_cbor::Reader::new(b"\xa1\x62\xff\xfe\x01");
    let mut items = bad.begin_map().unwrap();
    assert!(bad.more(&mut items).unwrap());
    assert!(bad.key().is_err());

    let mut tagged = parso_cbor::Reader::new(b"\xa1\xc1\x61a\x07");
    let mut items = tagged.begin_map().unwrap();
    assert!(tagged.more(&mut items).unwrap());
    assert_eq!(tagged.key().unwrap(), parso_format::Key::Text(b"a"));
    assert_eq!(tagged.value::<u8>().unwrap(), 7);
    let _ = parso_cbor::Cbor::LIMITS;
}

#[test]
fn regression_canonical_rejects_f32_snan_and_text_at_untags() {
    // f32 signaling NaN (0xfa 0x7f 0x80 0x00 0x01) is not canonical (RFC 8949 §4.2.1).
    let snan = [0xfa, 0x7f, 0x80, 0x00, 0x01];
    assert!(parso_cbor::read_canonical::<f32>(&snan).is_err());

    // Tagged text decoded as TextAt records the untagged string position.
    let tagged_text = b"\xc1\x62hi";
    let t = read::<parso_cbor::TextAt<'_>>(tagged_text).unwrap();
    assert_eq!(t.text, "hi");
    assert_eq!(t.span.start, 1);

    // Adapted Option<T> reads CBOR null as None.
    assert_eq!(read::<Option<u32>>(b"\xf6").unwrap(), None);
}
