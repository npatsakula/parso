//! The readers and writers against the `der` crate: the same bytes
//! out, the same values in, the same refusals; and the errors pinned
//! at their bytes.

use der::asn1::AnyRef;
use der::{Decode, Encode, Tagged};
use parso_der::grammar::der as grammar;
use parso_der::grammar::der::token;
use parso_der::x509::{KeyUsage, Time};
use parso_der::{
    read, write, BitString, Class, Explicit, GeneralizedTime, Implicit, Integer, OctetString, Oid, Raw, Der, Read,
    Reader, SetOf, Tag, UtcTime, Value, Write,
};
use proptest::prelude::*;
use std::borrow::Cow;
use std::fmt::Debug;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// One value four ways: both writers give the same bytes, and each
/// reader gives the value back from them.
fn both_ways<T>(value: &T) -> Result<(), TestCaseError>
where
    T: Write<Der> + for<'i> Read<'i, Der> + Encode + for<'a> Decode<'a> + PartialEq + Debug,
{
    let ours = write(value).expect("writes");
    let theirs = value.to_der().expect("writes");
    prop_assert_eq!(&ours, &theirs);
    prop_assert_eq!(&read::<T>(&theirs).expect("reads"), value);
    let back = T::from_der(&ours).ok();
    prop_assert_eq!(back.as_ref(), Some(value));
    Ok(())
}

/// Whether `der` takes these bytes as one value and, where a value is
/// constructed, what is in it as values, all the way down.
fn theirs_takes(bytes: &[u8]) -> bool {
    fn all(mut rest: &[u8]) -> bool {
        while !rest.is_empty() {
            let Ok((any, tail)) = AnyRef::from_der_partial(rest) else { return false };
            if any.tag().is_constructed() && !all(any.value()) {
                return false;
            }
            rest = tail;
        }
        true
    }
    AnyRef::from_der(bytes).is_ok_and(|any| !any.tag().is_constructed() || all(any.value()))
}

/// Whether every universal tag in the tree is one `der` has a type
/// for, in the form that type has.
fn der_has_its_tags(value: &Value<'_>) -> bool {
    match value {
        Value::Primitive(tag, _) => {
            tag.class != Class::Universal || [1, 2, 3, 4, 5, 6, 9, 10, 12, 18, 19, 20, 21, 22, 23, 24, 26, 27, 30].contains(&tag.number)
        }
        Value::Constructed(tag, values) => {
            (tag.class != Class::Universal || [16, 17].contains(&tag.number)) && values.iter().all(der_has_its_tags)
        }
    }
}

fn tag_of(primitive: bool) -> impl Strategy<Value = Tag> {
    let universal = if primitive {
        prop::sample::select(vec![1u32, 2, 3, 4, 5, 6, 10, 12, 19, 22, 23, 24])
    } else {
        prop::sample::select(vec![16u32, 17])
    };
    prop_oneof![
        3 => universal.prop_map(Tag::universal),
        2 => (0u32..40).prop_map(Tag::context),
        1 => (prop::sample::select(vec![Class::Application, Class::Private]), prop_oneof![0u32..40, 100u32..70_000])
            .prop_map(|(class, number)| Tag { class, number }),
    ]
}

fn tree() -> impl Strategy<Value = Value<'static>> {
    // Lengths on both sides of 128, where a length is one byte or more.
    let body = prop_oneof![
        4 => proptest::collection::vec(any::<u8>(), 0..12),
        1 => proptest::collection::vec(any::<u8>(), 120..140),
        1 => proptest::collection::vec(any::<u8>(), 250..300),
    ];
    let leaf = (tag_of(true), body).prop_map(|(tag, body)| Value::Primitive(tag, Cow::Owned(body)));
    leaf.prop_recursive(5, 40, 5, |inner| {
        (tag_of(false), proptest::collection::vec(inner, 0..5)).prop_map(|(tag, values)| Value::Constructed(tag, values))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn numbers_and_text_go_both_ways(
        i in any::<i128>(), u in any::<u128>(), long in any::<i64>(), word in any::<u32>(), small in any::<i16>(),
        byte in any::<u8>(), b in any::<bool>(), s in ".{0,200}",
    ) {
        both_ways(&i)?;
        both_ways(&u)?;
        both_ways(&long)?;
        both_ways(&(long as u64))?;
        both_ways(&word)?;
        both_ways(&(word as i32))?;
        both_ways(&small)?;
        both_ways(&(small as u16))?;
        both_ways(&byte)?;
        both_ways(&(byte as i8))?;
        both_ways(&b)?;
        both_ways(&s)?;
        both_ways(&())?;
        // Any number is the bytes an integer of any size keeps.
        let wide = write(&i).unwrap();
        let kept: Integer<'_> = read(&wide).unwrap();
        prop_assert_eq!(write(&kept).unwrap(), wide.clone());
        prop_assert_eq!(kept.as_bytes(), &wide[2..]);
    }

    #[test]
    fn containers_go_both_ways(
        list in proptest::collection::vec(any::<i32>(), 0..60),
        words in proptest::collection::vec(".{0,8}", 0..8),
        nested in proptest::collection::vec(proptest::collection::vec(any::<u16>(), 0..4), 0..6),
    ) {
        both_ways(&list)?;
        both_ways(&words)?;
        both_ways(&nested)?;
    }

    #[test]
    fn the_formats_own_values_are_what_der_writes(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        unused in 0u8..8,
        arcs in (0u64..3, 0u64..40, proptest::collection::vec(prop_oneof![0u64..200, any::<u32>().prop_map(u64::from)], 0..8)),
        set in proptest::collection::vec(any::<i64>(), 0..12),
        n in any::<i64>(),
    ) {
        let octets = OctetString(Cow::Borrowed(&bytes));
        let theirs = der::asn1::OctetStringRef::new(&bytes).unwrap().to_der().unwrap();
        prop_assert_eq!(&write(&octets).unwrap(), &theirs);
        prop_assert_eq!(read::<OctetString<'_>>(&theirs).unwrap(), octets);

        // Bits: the last byte's unused ones are zero.
        let mut whole = bytes.clone();
        let unused = if whole.is_empty() { 0 } else { unused };
        if let Some(last) = whole.last_mut() {
            *last &= 0xFF << unused;
        }
        let bits = BitString::new(unused, &whole[..]).unwrap();
        let theirs = der::asn1::BitStringRef::new(unused, &whole).unwrap().to_der().unwrap();
        prop_assert_eq!(&write(&bits).unwrap(), &theirs);
        prop_assert_eq!(read::<BitString<'_>>(&theirs).unwrap(), bits);

        let numbers: Vec<u64> = [arcs.0, arcs.1].into_iter().chain(arcs.2).collect();
        let oid = Oid::new(&numbers).expect("an identifier");
        let dotted = numbers.iter().map(u64::to_string).collect::<Vec<_>>().join(".");
        prop_assert_eq!(oid.to_string(), dotted.clone());
        prop_assert_eq!(oid.arcs().collect::<Vec<_>>(), numbers);
        if let Ok(theirs) = der::asn1::ObjectIdentifier::new(&dotted) {
            let theirs = theirs.to_der().unwrap();
            prop_assert_eq!(&write(&oid).unwrap(), &theirs);
            prop_assert_eq!(read::<Oid<'_>>(&theirs).unwrap(), oid);
        }

        // A set is written in the order of its values' bytes.
        let theirs = der::asn1::SetOfVec::try_from(set.clone()).unwrap().to_der().unwrap();
        let ours = write(&SetOf(set.clone())).unwrap();
        prop_assert_eq!(&ours, &theirs);
        let mut back = read::<SetOf<i64>>(&ours).unwrap().0;
        let mut sorted = set.clone();
        back.sort_unstable();
        sorted.sort_unstable();
        sorted.dedup();
        back.dedup();
        prop_assert_eq!(back, sorted);

        // A tag around a value, and one in place of its own.
        let explicit = der::asn1::ContextSpecific { tag_number: der::TagNumber(5), tag_mode: der::TagMode::Explicit, value: n };
        prop_assert_eq!(write(&Explicit::<5, i64>(n)).unwrap(), explicit.to_der().unwrap());
        let implicit = der::asn1::ContextSpecific { tag_number: der::TagNumber(31), tag_mode: der::TagMode::Implicit, value: n };
        let theirs = implicit.to_der().unwrap();
        prop_assert_eq!(&write(&Implicit::<31, i64>(n)).unwrap(), &theirs);
        prop_assert_eq!(read::<Implicit<31, i64>>(&theirs).unwrap().0, n);
        prop_assert_eq!(read::<Explicit<5, i64>>(&explicit.to_der().unwrap()).unwrap().0, n);
    }

    #[test]
    fn a_tree_is_written_and_read_back(value in tree()) {
        let bytes = write(&value).expect("writes");
        prop_assert_eq!(&read::<Value<'_>>(&bytes).expect("reads"), &value);
        prop_assert!(theirs_takes(&bytes), "{:02x?}", bytes);
        // Whole, it is its own bytes; skipped, it is read to the end.
        prop_assert_eq!(read::<Raw<'_>>(&bytes).expect("reads").0, &bytes[..]);
        let mut cur = Reader::new(&bytes);
        cur.skip_value().expect("skips");
        prop_assert!(cur.is_done().unwrap());
        prop_assert!(grammar::parse(&bytes).is_ok());
        // The emitted scan's tokens are the reference lexer's.
        let reference: Vec<(u8, u32, u32)> = reference_lexer()
            .lex(&bytes)
            .expect("lexes")
            .iter()
            .map(|s| (s.kind as u8, s.start as u32, (s.start + s.len) as u32))
            .collect();
        let emitted = token::lex(&bytes).expect("lexes");
        let emitted: Vec<(u8, u32, u32)> =
            emitted.kinds.iter().zip(&emitted.spans).map(|(kind, span)| (*kind, span.0, span.1)).collect();
        prop_assert_eq!(emitted, reference);
    }

    #[test]
    fn damage_is_refused_where_der_refuses_it(
        value in tree(),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = write(&value).expect("writes");
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
        }
        let ours = read::<Value<'_>>(&bytes);
        let mut cur = Reader::new(&bytes);
        let skipped = cur.skip_value().is_ok() && cur.is_done().unwrap_or(false);
        prop_assert_eq!(skipped, grammar::parse(&bytes).is_ok(), "{:02x?}", bytes);
        prop_assert_eq!(skipped, ours.is_ok(), "{:02x?}", bytes);
        prop_assert_eq!(reference_lexer().lex(&bytes).is_ok(), token::lex(&bytes).is_ok());
        // What `der` takes we take; and it takes what we do but for a
        // universal tag it has no type for, or one in the other form.
        let theirs = theirs_takes(&bytes);
        prop_assert!(!theirs || ours.is_ok(), "{:?} of {:02x?}", ours, bytes);
        if let Ok(read) = ours {
            prop_assert!(theirs || !der_has_its_tags(&read), "{:?} of {:02x?}", read, bytes);
            prop_assert_eq!(write(&read).expect("writes"), bytes);
        }
    }
}

fn refusal<'i, T: Read<'i, Der> + Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

/// Where an error is and what it says, its path first: "at `id`: 2: …".
fn placed<'i, T: Read<'i, Der> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    let e = read::<T>(bytes).unwrap_err();
    let path = if e.path().is_empty() { String::new() } else { format!("at `{}`: ", e.path_text()) };
    format!("{path}{}: {}", e.offset().unwrap(), e.message())
}

/// Each refusal at its byte, and each one `der`'s too.
#[test]
fn the_traps() {
    let traps: Vec<(Vec<u8>, &str)> = vec![
        (vec![], "0: expected a value, found end of input"),
        (vec![0x02], "0: expected '\\x00'..='\\x7f' or '\\x81'..='\\x84', found end of input"),
        (vec![0x02, 0x01], "0: the input ends 1 byte short of this token's length"),
        // A length is written one way: no long form of what a short one
        // holds, no length left open, no zero byte before one, none in
        // more than four bytes.
        (vec![0x02, 0x81, 0x01, 0x00], "0: expected '\\x80'..='\\xff', found `\\x01`"),
        (vec![0x02, 0x80], "0: expected '\\x00'..='\\x7f' or '\\x81'..='\\x84', found `\\x80`"),
        ([&[0x04u8, 0x82, 0x00, 0x80][..], &[0; 128]].concat(), "0: expected '\\x01'..='\\xff', found `\\x00`"),
        (vec![0x04, 0x85, 1, 0, 0, 0, 0], "0: expected '\\x00'..='\\x7f' or '\\x81'..='\\x84', found `\\x85`"),
        // And so is a tag's number: under 31 in the first byte, and no
        // zero before a longer one.
        (vec![0x1F, 0x1E, 0x00], "0: expected '\\x1f'..='\\x7f' or '\\x81'..='\\xff', found `\\x1e`"),
        (vec![0x1F, 0x80, 0x1F, 0x00], "0: expected '\\x1f'..='\\x7f' or '\\x81'..='\\xff', found `\\x80`"),
        // Nor one past 32 bits.
        (vec![0x7F, 0x90, 0x80, 0x80, 0x80, 0x00, 0x00], "0: expected '\\x00'..='\\x7f', found `\\x80`"),
        // A value past the one it is in, and a header cut by it.
        (vec![0x30, 0x03, 0x02, 0x02, 0x00], "2: the input ends 1 byte short of this token's length"),
        (vec![0x30, 0x01, 0x02, 0x01, 0x00], "2: expected a value inside its container, found one past the container's end"),
        (vec![0x30, 0x00, 0x00], "2: expected the end of the input, found more bytes"),
        (vec![0x30, 0x05, 0x02, 0x01, 0x00], "0: the input ends 2 bytes short of this token's length"),
    ];
    for (bytes, said) in &traps {
        assert_eq!(placed::<Value<'_>>(bytes), *said);
        assert!(!theirs_takes(bytes), "{bytes:02x?}");
    }

    fn typed<'i, T: Read<'i, Der> + Debug>(bytes: &'i [u8], said: &str) {
        assert_eq!(placed::<T>(bytes), said);
    }
    typed::<u8>(&[0x02, 0x02, 0x01, 0x00], "0: 256 does not fit u8");
    typed::<u8>(&[0x02, 0x01, 0xFF], "0: -1 does not fit u8");
    typed::<u8>(&[0x02, 0x02, 0x00, 0x01], "0: expected an INTEGER in the fewest bytes that say it, found one in more");
    typed::<i8>(&[0x02, 0x02, 0xFF, 0x80], "0: expected an INTEGER in the fewest bytes that say it, found one in more");
    typed::<u8>(&[0x02, 0x00], "0: expected an INTEGER of one byte at least, found one of no bytes");
    typed::<u64>(&[&[0x02u8, 0x12][..], &[1; 18]].concat(), "0: bytes of an INTEGER past the limit of 16");
    typed::<bool>(&[0x01, 0x01, 0x01], "0: expected a BOOLEAN of one byte, 0x00 or 0xFF, found another");
    typed::<()>(&[0x05, 0x01, 0x00], "0: expected a NULL of no bytes, found one of bytes");
    typed::<u8>(&[0x01, 0x01, 0xFF], "0: expected INTEGER, found BOOLEAN");
    typed::<&str>(&[0x0C, 0x01, 0xFF], "0: expected UTF-8 text, found bytes that are not UTF-8");
    let printable = "0: expected a PrintableString: letters, digits, space and ' ( ) + , - . / : = ? (X.680 §41.4), found another character";
    typed::<&str>(&[0x13, 0x02, 0xC3, 0xA9], printable);
    // Not ASCII alone: a wildcard, an at sign, a control.
    typed::<&str>(&[0x13, 0x03, b'*', b'.', b'a'], printable);
    typed::<String>(&[0x13, 0x01, b'@'], printable);
    typed::<&str>(&[0x13, 0x02, b'a', b'\n'], printable);
    typed::<&str>(&[0x16, 0x01, 0xC3], "0: expected a IA5String in ASCII, found bytes that are not ASCII");
    assert_eq!(read::<&str>(&[0x16, 0x03, b'*', b'@', b'_']).unwrap(), "*@_");
    typed::<Vec<u8>>(&[0x31, 0x00], "0: expected SEQUENCE, found SET");
    typed::<(u8, u8)>(&[0x30, 0x09, 2, 1, 1, 2, 1, 2, 2, 1, 3], "8: expected the end of a value's bytes, found more in it");
    typed::<(u8, u8)>(&[0x30, 0x03, 2, 1, 1], "5: expected INTEGER, found the end of a value's bytes");
    // Twelve is the most a tuple is, a SEQUENCE of them (four before),
    // and its end is exact as a two's is.
    type Twelve = (u8, u16, u32, u64, i8, i16, i32, i64, bool, String, (), Vec<u8>);
    let twelve: Twelve = (1, 2, 3, 4, -5, -6, -7, -8, true, "ten".to_string(), (), vec![11, 12]);
    assert_eq!(read::<Twelve>(&write(&twelve).unwrap()).unwrap(), twelve);
    // Thirteen in the sequence, twelve wanted: the end is not where the
    // tuple's fields end.
    let mut thirteen = write(&twelve).unwrap();
    assert_eq!(thirteen[0], 0x30);
    let end = 2 + thirteen[1] as usize;
    thirteen[1] += 3;
    thirteen.extend_from_slice(&[0x02, 0x01, 0x0d]);
    assert_eq!(placed::<Twelve>(&thirteen), format!("{end}: expected the end of a value's bytes, found more in it"));
    // The same tag in the other form.
    typed::<OctetString<'_>>(&[0x24, 0x00], "0: expected OCTET STRING primitive, found it constructed");
    typed::<Vec<u8>>(&[0x10, 0x00], "0: expected SEQUENCE constructed, found it primitive");
    let bits = "0: expected a BIT STRING: a count of unused bits, 0 to 7, and bytes whose unused bits are zero, found another";
    typed::<BitString<'_>>(&[0x03, 0x02, 0x01, 0x01], bits);
    typed::<BitString<'_>>(&[0x03, 0x00], bits);
    let numbers = "0: expected an OBJECT IDENTIFIER's numbers as they are written, found bytes that are not";
    typed::<Oid<'_>>(&[0x06, 0x02, 0x2A, 0x80], numbers);
    typed::<Oid<'_>>(&[0x06, 0x03, 0x2A, 0x80, 0x01], numbers);
    typed::<Oid<'_>>(&[0x06, 0x00], numbers);
    // A number past 64 bits: ten bytes are seventy, the first six zero.
    typed::<Oid<'_>>(&[&[0x06u8, 0x0B, 0x2A][..], &[0xFF; 9], &[0x7F]].concat(), numbers);
    typed::<Oid<'_>>(&[&[0x06u8, 0x0B, 0x2A, 0x83][..], &[0x80; 8], &[0x7F]].concat(), numbers);
    let widest = [&[0x06u8, 0x0B, 0x2A, 0x81][..], &[0x80; 8], &[0x7F]].concat();
    assert_eq!(read::<Oid<'_>>(&widest).unwrap().to_string(), format!("1.2.{}", (1u64 << 63) + 127));
    typed::<Explicit<0, u8>>(&[0xA0, 0x06, 2, 1, 1, 2, 1, 2], "5: expected the end of a value's bytes, found more in it");
    typed::<Explicit<0, u8>>(&[0xA1, 0x03, 2, 1, 1], "0: expected [0], found [1]");
    typed::<Implicit<0, u8>>(&[0x02, 0x01, 0x01], "0: expected [0], found INTEGER");
    // `Implicit<0, Raw>` is neither read nor written: a `Raw` has no `OwnTag`.
    typed::<UtcTime<'_>>(&[0x18, 0x01, b'Z'], "0: expected UTCTime, found GeneralizedTime");
    let generalized = "0: expected a GeneralizedTime of a date, YYYYMMDDHHMMSS[.f]Z with no trailing zero (X.690 §11.7), found another";
    typed::<GeneralizedTime<'_>>(&[0x18, 0x01, 0xFF], generalized);
    typed::<GeneralizedTime<'_>>(&[&[0x18u8, 0x0F][..], b"2050010100000Z!"].concat(), generalized);
    let utc = "0: expected a UTCTime of a date, YYMMDDHHMMSSZ (X.690 §11.8), found another";
    typed::<UtcTime<'_>>(&[0x17, 0x01, b'x'], utc);
    typed::<UtcTime<'_>>(&[&[0x17u8, 0x0B][..], b"7001010000Z"].concat(), utc);
    typed::<UtcTime<'_>>(&[&[0x17u8, 0x0D][..], b"700132000000Z"].concat(), utc);
    assert_eq!(read::<UtcTime<'_>>(&[&[0x17u8, 0x0D][..], b"700101000000Z"].concat()).unwrap(), UtcTime::new("700101000000Z").unwrap());
    // A time is read where the moment it says is made, damaged anywhere.
    for text in ["700101000000Z", "000229000000Z", "20500101000000.25Z", "99991231235959Z"] {
        let utc = text.len() == 13;
        for at in 0..text.len() {
            for c in *b"0129Z.+a" {
                let mut damaged = text.as_bytes().to_vec();
                damaged[at] = c;
                let damaged = String::from_utf8(damaged).unwrap();
                let tag = if utc { 0x17 } else { 0x18 };
                let bytes = [&[tag, damaged.len() as u8][..], damaged.as_bytes()].concat();
                let (read, moment) = match utc {
                    true => (read::<UtcTime<'_>>(&bytes).is_ok(), UtcTime::new(&damaged).and_then(|t| t.to_system_time()).is_some()),
                    false => (read::<GeneralizedTime<'_>>(&bytes).is_ok(), GeneralizedTime::new(&damaged).and_then(|t| t.to_system_time()).is_some()),
                };
                assert_eq!(read, moment, "{damaged}");
            }
        }
    }
    // DER drops a named bit list's trailing zero bits: digitalSignature is
    // `07 80`, and `00 80` is not DER.
    typed::<KeyUsage>(&[0x03, 0x02, 0x00, 0x80], "0: expected a KeyUsage of nine bits at most, its last bit set (X.690 §11.2.2), found another");
    assert!(read::<KeyUsage>(&[0x03, 0x02, 0x07, 0x80]).unwrap().has(KeyUsage::DIGITAL_SIGNATURE));

    // What is not written.
    let unwritten = |made: parso_der::Result<Vec<u8>>| made.unwrap_err().to_string();
    // What is not made: an INTEGER in more bytes than say it, or none;
    // bits past a byte's, or unused ones set; a time not of a date.
    assert!(Integer::new(&[0, 1][..]).is_none() && Integer::new(&[0xFF, 0x80][..]).is_none() && Integer::new(&[][..]).is_none());
    for n in [0, 1, -1, 127, 128, -128, -129, i64::MAX, i64::MIN] {
        assert_eq!(read::<i64>(&write(&Integer::from_i64(n)).unwrap()).unwrap(), n);
    }
    assert!(BitString::new(8, &[0][..]).is_none() && BitString::new(1, &[1][..]).is_none() && BitString::new(1, &[][..]).is_none());
    assert!(UtcTime::new("x").is_none() && UtcTime::new("700132000000Z").is_none() && GeneralizedTime::new("20500101000000.50Z").is_none());
    // A year a GeneralizedTime has no four digits for.
    let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_800);
    assert_eq!(unwritten(write(&Time::Generalized(past))), "a GeneralizedTime holds the years 1 to 9999");
}

/// An optional value is there if its tag is, and the values a time and
/// an identifier are read as text and numbers.
#[test]
fn a_reader_is_driven_by_hand() {
    // SEQUENCE { [0] EXPLICIT INTEGER OPTIONAL, OBJECT IDENTIFIER, UTCTime, SET OF INTEGER }
    let bytes = [
        &[0x30u8, 0x1E][..],
        &[0x06, 0x03, 0x55, 0x04, 0x03],
        &[0x17, 0x0D],
        b"261114230538Z",
        &[0x31, 0x06, 2, 1, 1, 2, 1, 2],
        &[0x05, 0x00],
    ]
    .concat();
    let mut cur = Reader::new(&bytes);
    cur.begin(Tag::SEQUENCE).unwrap();
    assert_eq!(cur.value::<Option<Explicit<0, u8>>>().unwrap(), None);
    assert!(cur.at(Tag::OBJECT_IDENTIFIER));
    let oid: Oid<'_> = cur.value().unwrap();
    assert_eq!((oid.to_string().as_str(), oid.as_bytes()), ("2.5.4.3", &[0x55, 0x04, 0x03][..]));
    assert_eq!(cur.value::<UtcTime<'_>>().unwrap().as_str(), "261114230538Z");
    assert_eq!(cur.peek_tag(), Some((Tag::SET, true)));
    cur.begin(Tag::SET).unwrap();
    let mut set = Vec::new();
    while cur.more() {
        set.push(cur.value::<u8>().unwrap());
    }
    cur.end().unwrap();
    assert_eq!(set, [1, 2]);
    // Whatever is left is passed over whole, and is where it stood.
    let rest: parso_der::WithRaw<'_, parso_der::Spanned<Raw<'_>>> = cur.value().unwrap();
    assert_eq!((rest.raw.0, rest.value.span.clone(), rest.value.value), (&[0x05, 0x00][..], 30..32, Raw(&[0x05, 0x00])));
    assert!(!cur.more());
    cur.end().unwrap();
    assert!(cur.is_done().unwrap());

    assert_eq!(Oid::new(&[2, 999, 3]).unwrap().to_string(), "2.999.3");
    assert!(Oid::new(&[1, 40]).is_none() && Oid::new(&[3, 1]).is_none() && Oid::new(&[1]).is_none());
    assert_eq!(Tag { class: Class::Application, number: 70_000 }.to_string(), "[APPLICATION 70000]");
}

/// Values in values: read as deep as the lexer's limit, off the call
/// stack when passed over, and refused past it.
#[test]
fn nesting_is_read_to_the_limit_and_refused_past_it() {
    let nested = |depth: usize| {
        let mut bytes = Vec::new();
        for _ in 0..depth {
            let mut around = vec![0x30];
            parso_der::grammar::put::length(&mut around, bytes.len()).unwrap();
            around.extend_from_slice(&bytes);
            bytes = around;
        }
        bytes
    };
    let shallow = nested(100);
    assert!(read::<Value<'_>>(&shallow).is_ok() && theirs_takes(&shallow));
    let mut cur = Reader::new(&shallow);
    cur.skip_value().unwrap();
    assert!(cur.is_done().unwrap());

    let deep = nested(3000);
    let said = refusal::<Value<'_>>(&deep);
    assert!(said.starts_with("nesting past the limit of 512"), "{said}");
    assert_eq!(Reader::new(&deep).skip_value().unwrap_err().to_string(), said);
}

/// A `SEQUENCE OF`/`SET OF` item that reads no bytes is refused at it,
/// not read again forever. A type that says it may be absent, as an
/// `Option`, is refused as an item when the program is built; one
/// written by hand may still read nothing and say it is never absent.
#[test]
fn an_item_that_reads_nothing_is_refused() {
    #[derive(Debug)]
    struct Nothing;
    impl<'i> Read<'i, Der> for Nothing {
        fn read(_: &mut Reader<'i>) -> Result<Self, parso_der::Error> {
            Ok(Nothing)
        }
    }
    impl<'i> parso_der::At<'i> for Nothing {
        const FIRST: parso_der::Tags = parso_der::Tags::of(&[Tag::NULL]);
    }
    let said = "at `[0]`: 2: expected an item of the sequence, found a value that is none of them";
    assert_eq!(placed::<Vec<Nothing>>(&[0x30, 0x02, 0x05, 0x00]), said);
    assert_eq!(placed::<SetOf<Nothing>>(&[0x31, 0x02, 0x05, 0x00]), said);
}

/// The reference lexer, built once: `token::lexer()` builds and checks it
/// on each call.
fn reference_lexer() -> &'static parso_core::counted::CountedLexer {
    static LEXER: std::sync::LazyLock<parso_core::counted::CountedLexer> = std::sync::LazyLock::new(token::lexer);
    &LEXER
}
