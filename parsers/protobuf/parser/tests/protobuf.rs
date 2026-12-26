//! The lexer, the reader and a message read with no schema, against
//! `prost`'s own reading of a tag and passing over of a field; and the
//! errors pinned at their bytes.

use parso_protobuf::grammar::proto as grammar;
use parso_protobuf::grammar::proto::token;
use parso_protobuf::grammar::{number, put, unzigzag, varint, varint_of, wire, zigzag};
use parso_protobuf::{read, write, Field, Proto, Read, Reader, Value};
use prost::encoding::{decode_key, skip_field, DecodeContext};
use proptest::prelude::*;
use std::borrow::Cow;
use std::fmt::Debug;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// Whether `prost` passes over these bytes as fields, to their end.
fn theirs_takes(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let Ok((number, kind)) = decode_key(&mut bytes) else { return false };
        if skip_field(kind, number, &mut bytes, DecodeContext::default()).is_err() {
            return false;
        }
    }
    true
}

/// The emitted scan's tokens, which are the reference lexer's.
fn lexed(bytes: &[u8]) -> Option<Vec<(u8, u32, u32)>> {
    let reference = reference_lexer()
        .lex(bytes)
        .map(|spans| spans.iter().map(|s| (s.kind as u8, s.start as u32, (s.start + s.len) as u32)).collect::<Vec<_>>());
    let emitted = token::lex(bytes)
        .map(|lexed| lexed.kinds.iter().zip(&lexed.spans).map(|(kind, span)| (*kind, span.0, span.1)).collect::<Vec<_>>());
    assert_eq!(emitted.as_ref().ok(), reference.as_ref().ok(), "{bytes:02x?}");
    assert_eq!(emitted.as_ref().err().map(|e| e.offset()), reference.as_ref().err().map(|e| e.offset()), "{bytes:02x?}");
    emitted.ok()
}

/// A field's number on both sides of every length a tag has.
fn a_number() -> impl Strategy<Value = u32> {
    prop_oneof![1u32..16, 16u32..2048, 2048u32..262_144, 262_144u32..33_554_432, 33_554_432u32..536_870_912]
}

fn a_varint() -> impl Strategy<Value = u64> {
    prop_oneof![0u64..200, any::<u32>().prop_map(u64::from), any::<u64>()]
}

/// Any message: fields of every kind, groups in groups, and bytes
/// that are a message themselves.
fn fields() -> impl Strategy<Value = Vec<Field<'static>>> {
    let leaf = prop_oneof![
        a_varint().prop_map(Value::Varint),
        any::<[u8; 4]>().prop_map(Value::Fixed32),
        any::<[u8; 8]>().prop_map(Value::Fixed64),
        proptest::collection::vec(any::<u8>(), 0..10).prop_map(|bytes| Value::Bytes(Cow::Owned(bytes))),
        proptest::collection::vec(any::<u8>(), 120..140).prop_map(|bytes| Value::Bytes(Cow::Owned(bytes))),
    ];
    let value = leaf.prop_recursive(4, 24, 4, |inner| {
        (proptest::collection::vec((a_number(), inner), 0..4), any::<bool>()).prop_map(|(fields, group)| {
            let fields: Vec<_> = fields.into_iter().map(|(number, value)| Field { number, value }).collect();
            if group { Value::Group(fields) } else { Value::Bytes(Cow::Owned(write(&fields))) }
        })
    });
    proptest::collection::vec((a_number(), value), 0..5)
        .prop_map(|fields| fields.into_iter().map(|(number, value)| Field { number, value }).collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_varint_and_a_tag_are_what_prost_writes(n in a_varint(), field in a_number(), kind in 0u8..6) {
        let (mut ours, mut theirs) = (Vec::new(), Vec::new());
        put::varint(&mut ours, n);
        prost::encoding::encode_varint(n, &mut theirs);
        prop_assert_eq!(&ours, &theirs);
        prop_assert_eq!(varint(&ours), Some((n, ours.len())));
        prop_assert_eq!(varint_of(&ours), (n, ours.len()));
        prop_assert_eq!(varint(&ours[..ours.len() - 1]), None);
        prop_assert_eq!(unzigzag(zigzag(n as i64)), n as i64);

        let mut tag = Vec::new();
        put::tag(&mut tag, field, kind);
        prop_assert_eq!(number(&tag), (field, tag.len()));
        let (theirs, their_kind) = decode_key(&mut &tag[..]).expect("a tag");
        prop_assert_eq!((theirs, their_kind as u8), (field, kind));
    }

    #[test]
    fn a_message_of_any_fields_is_written_and_read_back(message in fields()) {
        let bytes = write(&message);
        prop_assert_eq!(&read::<Vec<Field<'_>>>(&bytes).expect("reads"), &message);
        prop_assert!(theirs_takes(&bytes), "{:02x?}", bytes);
        prop_assert!(lexed(&bytes).is_some());
        prop_assert!(grammar::parse(&bytes).is_ok());
        // Passed over field by field, to the end.
        let mut cur = Reader::new(&bytes);
        while cur.field().is_some() {
            cur.skip().expect("skips");
        }
        prop_assert!(cur.is_done().unwrap());
    }

    #[test]
    fn damage_is_refused_where_prost_refuses_it(
        message in fields(),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let mut bytes = write(&message);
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
        let ours = read::<Vec<Field<'_>>>(&bytes);
        prop_assert_eq!(ours.is_ok(), theirs_takes(&bytes), "{:?} of {:02x?}", ours, bytes);
        // The lexer and the grammar know no group's number: what they
        // refuse is refused, and what is read they take.
        let tokens = lexed(&bytes);
        prop_assert_eq!(tokens.is_some() && grammar::parse(&bytes).is_ok(), {
            let mut cur = Reader::new(&bytes);
            let mut passed = true;
            while passed && cur.field().is_some() {
                passed = cur.skip_field().is_ok();
            }
            passed && cur.is_done().unwrap_or(false)
        });
        if let Ok(fields) = ours {
            prop_assert!(tokens.is_some() && grammar::parse(&bytes).is_ok());
            let back = write(&fields);
            prop_assert_eq!(read::<Vec<Field<'_>>>(&back).expect("reads"), fields);
        }
    }

    #[test]
    fn any_bytes_are_taken_or_refused_as_prost_does(
        bytes in proptest::collection::vec(prop_oneof![0u8..0x30, Just(0x80), any::<u8>()], 0..24),
    ) {
        let ours = read::<Vec<Field<'_>>>(&bytes);
        prop_assert_eq!(ours.is_ok(), theirs_takes(&bytes), "{:?} of {:02x?}", ours, bytes);
        lexed(&bytes);
    }
}

/// Each kind of field written is its token, under a number of every
/// length a tag has.
#[test]
fn what_is_put_lexes_as_its_token() {
    for number in [1u32, 15, 16, 2047, 2048, 262_143, 262_144, 33_554_431, 33_554_432, 536_870_911] {
        let field = |kind: u8, rest: &[u8]| {
            let mut bytes = Vec::new();
            put::tag(&mut bytes, number, kind);
            bytes.extend_from_slice(rest);
            bytes
        };
        let one = |bytes: Vec<u8>, kind: u8| {
            assert_eq!(lexed(&bytes), Some(vec![(kind, 0, bytes.len() as u32)]), "{bytes:02x?}");
        };
        one(field(wire::VARINT, &[0x00]), token::K_Varint);
        one(field(wire::VARINT, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01]), token::K_Varint);
        one(field(wire::FIXED64, &[1, 2, 3, 4, 5, 6, 7, 8]), token::K_Fixed64);
        one(field(wire::FIXED32, &[1, 2, 3, 4]), token::K_Fixed32);
        one(field(wire::LEN, &[0x00]), token::K_Len);
        one(field(wire::LEN, &[0x03, 0xFF, 0x00, 0x80]), token::K_Len);
        one(field(wire::START, &[]), token::K_Start);
        one(field(wire::STOP, &[]), token::K_Stop);
        let mut long = Vec::new();
        put::delimited(&mut long, number, |out| out.extend_from_slice(&[7; 300]));
        one(long, token::K_Len);
    }
    // No scanner is built at run time.
    assert_eq!(std::mem::size_of_val(token::scanner()), 0);
}

fn refusal<'i, T: Read<'i, Proto> + Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

/// Each refusal at its byte, and each one `prost`'s too.
#[test]
fn the_traps() {
    let at = |bytes: &[u8], offset: usize, said: &str| {
        let error = read::<Vec<Field<'_>>>(bytes).unwrap_err();
        assert_eq!(error.offset(), Some(offset), "{bytes:02x?}: {error}");
        assert!(error.message().ends_with(said), "{bytes:02x?}: {error}");
        assert!(!theirs_takes(bytes), "{bytes:02x?}");
    };
    // A field's number is no zero, in one byte or in two.
    at(&[0x00, 0x01], 0, "found `\\x00`");
    at(&[0x80, 0x00, 0x01], 0, "expected '\\x01'..='\\xff', found `\\x00`");
    // Three bits say six kinds.
    at(&[0x0E, 0x01], 0, "found `\\x0e`");
    at(&[0x0F], 0, "found `\\x0f`");
    // A tag is 32 bits.
    at(&[0x88, 0x80, 0x80, 0x80, 0x10, 0x01], 0, "found `\\x10`");
    at(&[0x88, 0x80, 0x80, 0x80, 0x80, 0x01, 0x01], 0, "found `\\x01`");
    at(&[0x88, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00, 0x01], 0, "found `\\x80`");
    // A varint: cut, of eleven bytes, past 64 bits.
    at(&[0x08, 0x80], 0, "expected any byte, found end of input");
    at(&[0x08], 0, "expected any byte, found end of input");
    at(&[0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01], 0, "expected '\\x00'..='\\x01', found `\\xff`");
    at(&[0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x02], 0, "expected '\\x00'..='\\x01', found `\\x02`");
    // Bytes the input has not.
    at(&[0x0D, 1, 2, 3], 0, "the input ends 1 byte short of this token's length");
    at(&[0x09, 1, 2, 3], 0, "the input ends 5 bytes short of this token's length");
    at(&[0x12, 0x05, b'a'], 0, "the input ends 4 bytes short of this token's length");
    at(&[0x12, 0x80], 0, "expected any byte, found end of input");
    // A group: an end with no start, a start with no end, an end under another number.
    at(&[0x0C], 0, "expected a field, found a group's end");
    at(&[0x0B, 0x08, 0x01], 3, "expected a group's end, found end of input");
    at(&[0x0B, 0x14], 1, "expected a group's end under the number of its start, found one under another");
    at(&[0x0B, 0x13, 0x14, 0x14], 3, "expected a group's end under the number of its start, found one under another");

    // What is taken: a length, a varint and a tag in more bytes than say them.
    let padded = [0x12, 0x81, 0x00, b'a', 0x08, 0x81, 0x80, 0x00, 0x98, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00, 0x05];
    assert!(theirs_takes(&padded));
    assert_eq!(
        read::<Vec<Field<'_>>>(&padded).unwrap(),
        [
            Field { number: 2, value: Value::Bytes(Cow::Borrowed(b"a")) },
            Field { number: 1, value: Value::Varint(1) },
            Field { number: 3, value: Value::Varint(5) }
        ]
    );
    assert_eq!(read::<Vec<Field<'_>>>(&[]).unwrap(), []);
}

/// A message read by the reader's own words: a field's number, its
/// value by its kind, a field of bytes entered as a message and left.
#[test]
fn a_reader_is_driven_by_hand() {
    // 1: 150, 2: "hi", 3: { 1: 7, 2: { }, 5: fixed32 }, 4: group { 1: 1 }, 1: 2
    let bytes = [
        0x08, 0x96, 0x01, 0x12, 0x02, b'h', b'i', 0x1A, 0x09, 0x08, 0x07, 0x12, 0x00, 0x2D, 1, 0, 0, 0, 0x23, 0x08,
        0x01, 0x24, 0x08, 0x02,
    ];
    let mut cur = Reader::new(&bytes);
    assert_eq!(cur.field(), Some(1));
    assert_eq!(cur.varint().unwrap(), 150);
    assert_eq!((cur.field(), cur.at_bytes()), (Some(2), true));
    assert_eq!(cur.string().unwrap(), "hi");
    assert_eq!((cur.field(), cur.pos()), (Some(3), 7));
    cur.begin_message().unwrap();
    assert_eq!((cur.field(), cur.pos()), (Some(1), 9));
    assert_eq!(cur.varint().unwrap(), 7);
    // Left before its end, a message is not left.
    assert_eq!(cur.end_message().unwrap_err().to_string(), "syntax error at byte 11: expected a field, found a field of bytes under a length");
    cur.begin_message().unwrap();
    assert_eq!(cur.field(), None);
    assert!(cur.is_done().unwrap());
    cur.end_message().unwrap();
    assert_eq!(cur.field(), Some(5));
    assert_eq!(cur.fixed32().unwrap(), [1, 0, 0, 0]);
    assert_eq!(cur.field(), None);
    cur.end_message().unwrap();
    assert_eq!((cur.field(), cur.pos()), (Some(4), 18));
    assert_eq!(cur.begin_group().unwrap(), 4);
    assert_eq!(cur.varint().unwrap(), 1);
    assert_eq!(cur.field(), None);
    assert_eq!(cur.end_group(5).unwrap_err().to_string(), "syntax error at byte 21: expected a group's end under the number of its start, found one under another");
    cur.end_group(4).unwrap();
    assert_eq!(cur.varint().unwrap(), 2);
    assert!(cur.is_done().unwrap());
    // Outside every message there is none to leave.
    assert_eq!(cur.end_message().unwrap_err().to_string(), "expected a field, found end of input at byte 24");

    // The kind asked for is the kind there.
    let mut cur = Reader::new(&bytes);
    assert_eq!(cur.bytes().unwrap_err().to_string(), "expected a field of bytes under a length, found a varint field at byte 0");
    assert_eq!(cur.fixed64().unwrap_err().to_string(), "expected a field of eight bytes, found a varint field at byte 0");
    assert_eq!(cur.begin_message().unwrap_err().to_string(), "expected a message, found a varint field at byte 0");
    assert_eq!(cur.begin_group().unwrap_err().to_string(), "syntax error at byte 0: expected a group's start, found a varint field");
    // What a message's bytes hold is held to them.
    let over = [0x1A, 0x02, 0x12, 0x05, 0x00];
    let mut cur = Reader::new(&over);
    cur.begin_message().unwrap();
    assert_eq!(cur.field(), None);
    assert_eq!(cur.end_message().unwrap_err().to_string(), "syntax error at byte 2: expected a value inside its container, found one past the container's end");
}

/// A length that overflows 64 bits is refused, not taken wrapped: nine
/// bytes of 0x80 and a tenth of 0x02 are bit 64.
#[test]
fn a_delimited_length_past_64_bits_is_refused() {
    #[derive(Debug, PartialEq, parso_protobuf::ReadProto)]
    struct M {
        a: u32,
    }
    let bytes = [[0x80; 9].as_slice(), &[0x02, 0x08, 0x01]].concat();
    let said = parso_protobuf::read_delimited::<M>(&bytes).map(|_| ()).unwrap_err().to_string();
    assert_eq!(said, "syntax error at byte 9: expected a length of 64 bits, found a varint past them");
}

/// Messages in messages: entered as deep as the lexer's limit and
/// refused past it; passed over, they are bytes.
#[test]
fn nesting_is_read_to_the_limit_and_refused_past_it() {
    fn descend(cur: &mut Reader<'_>) -> Result<usize, parso_protobuf::Error> {
        let mut deepest = 0;
        while cur.field().is_some() {
            cur.begin_message()?;
            deepest = deepest.max(1 + descend(cur)?);
            cur.end_message()?;
        }
        Ok(deepest)
    }
    let nested = |depth: usize| {
        let mut bytes = Vec::new();
        for _ in 0..depth {
            let mut around = Vec::new();
            put::delimited(&mut around, 1, |out| out.extend_from_slice(&bytes));
            bytes = around;
        }
        bytes
    };
    let shallow = nested(500);
    assert_eq!(descend(&mut Reader::new(&shallow)).unwrap(), 500);
    let deep = nested(600);
    let said = descend(&mut Reader::new(&deep)).unwrap_err().to_string();
    assert!(said.starts_with("nesting past the limit of 512"), "{said}");
    assert_eq!(read::<Vec<Field<'_>>>(&deep).unwrap().len(), 1);

    // Groups in groups are the reader's to count.
    let groups = |depth: usize| {
        let mut bytes = vec![0x0B; depth];
        bytes.extend(vec![0x0C; depth]);
        bytes
    };
    assert!(read::<Vec<Field<'_>>>(&groups(100)).is_ok());
    assert_eq!(refusal::<Vec<Field<'_>>>(&groups(101)), "nesting of groups past the limit of 100 at byte 100");
    let many = groups(100_000);
    let mut cur = Reader::new(&many);
    cur.skip().unwrap();
    assert!(cur.is_done().unwrap());
}

/// The reference lexer, built once: `token::lexer()` builds and checks it
/// on each call.
fn reference_lexer() -> &'static parso_core::counted::CountedLexer {
    static LEXER: std::sync::LazyLock<parso_core::counted::CountedLexer> = std::sync::LazyLock::new(token::lexer);
    &LEXER
}
