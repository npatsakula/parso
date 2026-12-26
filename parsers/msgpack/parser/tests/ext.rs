//! Extensions against `rmpv`: any one, the timestamp in its three
//! widths, and a newtype under `ext = N`.

use parso_msgpack::{read, write, Ext, ReadMsgpack, Timestamp, WriteMsgpack};
use proptest::prelude::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

fn theirs(v: &rmpv::Value) -> Vec<u8> {
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, v).unwrap();
    out
}

fn their_read(mut bytes: &[u8]) -> rmpv::Value {
    rmpv::decode::read_value(&mut bytes).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn an_extension_is_rmpv_s(kind in any::<i8>(), data in proptest::collection::vec(any::<u8>(), 0..300)) {
        let ours = write(&Ext { kind, data: &data }).unwrap();
        prop_assert_eq!(&ours, &theirs(&rmpv::Value::Ext(kind, data.clone())));
        prop_assert_eq!(read::<Ext>(&ours).unwrap(), Ext { kind, data: &data });
        prop_assert_eq!(their_read(&ours), rmpv::Value::Ext(kind, data.clone()));
        // `Value` reads it alike.
        prop_assert_eq!(read::<parso_msgpack::Value>(&ours).unwrap(), parso_msgpack::Value::Ext(kind, &data));
    }

    #[test]
    fn a_timestamp_is_the_spec_s(secs in any::<i64>(), nanos in 0u32..1_000_000_000, small in any::<bool>()) {
        // Half the cases in the range the narrow widths hold.
        let secs = if small { secs.rem_euclid(1 << 35) } else { secs };
        let t = Timestamp::new(secs, nanos).expect("nanoseconds under a second's");
        let bytes = write(&t).unwrap();
        let rmpv::Value::Ext(kind, data) = their_read(&bytes) else { panic!("an extension") };
        prop_assert_eq!(kind, -1);
        // The narrowest width, laid out as the spec has it.
        let want: Vec<u8> = if nanos == 0 && (0..1 << 32).contains(&secs) {
            (secs as u32).to_be_bytes().to_vec()
        } else if (0..1 << 34).contains(&secs) {
            ((u64::from(nanos) << 34) | secs as u64).to_be_bytes().to_vec()
        } else {
            [nanos.to_be_bytes().to_vec(), secs.to_be_bytes().to_vec()].concat()
        };
        prop_assert_eq!(&data, &want);
        prop_assert_eq!(read::<Timestamp>(&bytes).unwrap(), t);
        // Every wider width it fits reads to it too.
        let wide = theirs(&rmpv::Value::Ext(-1, [nanos.to_be_bytes().to_vec(), secs.to_be_bytes().to_vec()].concat()));
        prop_assert_eq!(read::<Timestamp>(&wide).unwrap(), t);
        if (0..1 << 34).contains(&secs) {
            let mid = theirs(&rmpv::Value::Ext(-1, ((u64::from(nanos) << 34) | secs as u64).to_be_bytes().to_vec()));
            prop_assert_eq!(read::<Timestamp>(&mid).unwrap(), t);
        }
        // And a `SystemTime` is it, where one reaches it.
        if let Some(at) = t.to_system_time() {
            prop_assert_eq!(Timestamp::from_system_time(at), Some(t));
            prop_assert_eq!(write(&at).unwrap(), bytes.clone());
            prop_assert_eq!(read::<SystemTime>(&bytes).unwrap(), at);
        }
    }
}

#[test]
fn timestamps_pinned() {
    for (t, bytes) in [
        (Timestamp::new(1, 0).unwrap(), &b"\xd6\xff\x00\x00\x00\x01"[..]),
        (Timestamp::new(1, 1).unwrap(), b"\xd7\xff\x00\x00\x00\x04\x00\x00\x00\x01"),
        (Timestamp::new(1 << 34, 0).unwrap(), b"\xc7\x0c\xff\x00\x00\x00\x00\x00\x00\x00\x04\x00\x00\x00\x00"),
        (Timestamp::new(-1, 999_999_999).unwrap(), b"\xc7\x0c\xff\x3b\x9a\xc9\xff\xff\xff\xff\xff\xff\xff\xff\xff"),
    ] {
        assert_eq!(write(&t).unwrap(), bytes, "{t:?}");
        assert_eq!(read::<Timestamp>(bytes).unwrap(), t);
    }
    // Just before 1970: a second back and the nanoseconds forward.
    let at = UNIX_EPOCH - Duration::from_nanos(1);
    assert_eq!(Timestamp::from_system_time(at), Timestamp::new(-1, 999_999_999));
    // Refused: nanoseconds past a second's, in either width that has
    // them and at the constructor; a length the spec has none of; another type.
    for (bytes, says) in [
        (theirs(&rmpv::Value::Ext(-1, ((1_000_000_000u64 << 34) | 1).to_be_bytes().to_vec())), "nanoseconds"),
        (theirs(&rmpv::Value::Ext(-1, [1_000_000_000u32.to_be_bytes().to_vec(), 0i64.to_be_bytes().to_vec()].concat())), "nanoseconds"),
        (theirs(&rmpv::Value::Ext(-1, vec![0; 5])), "nanoseconds"),
        (theirs(&rmpv::Value::Ext(3, vec![0; 4])), "type 3"),
        (theirs(&rmpv::Value::Integer(1.into())), "timestamp"),
    ] {
        let e = read::<Timestamp>(&bytes).unwrap_err();
        assert!(e.to_string().contains(says), "{e}");
    }
    assert!(Timestamp::new(0, 1_000_000_000).is_none());
}

#[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
#[msgpack(ext = 7)]
struct Point(Vec<u8>);

#[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
#[parso(ext = -2)]
struct Raw<'a>(&'a [u8]);

#[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
#[msgpack(ext = 127)]
struct Rgba([u8; 4]);

#[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
struct Shape<'a> {
    at: Point,
    raw: Raw<'a>,
    colour: Option<Rgba>,
    when: SystemTime,
}

#[test]
fn a_newtype_under_ext_is_an_extension() {
    let when = UNIX_EPOCH + Duration::new(1_700_000_000, 5);
    let data = [9u8, 9, 9];
    let shape = Shape { at: Point(vec![1, 2]), raw: Raw(&data), colour: Some(Rgba([1, 2, 3, 4])), when };
    let bytes = write(&shape).unwrap();
    let ts = Timestamp::from_system_time(when).unwrap().to_data();
    let theirs_ = rmpv::Value::Map(vec![
        ("at".into(), rmpv::Value::Ext(7, vec![1, 2])),
        ("raw".into(), rmpv::Value::Ext(-2, data.to_vec())),
        ("colour".into(), rmpv::Value::Ext(127, vec![1, 2, 3, 4])),
        ("when".into(), rmpv::Value::Ext(-1, ts)),
    ]);
    assert_eq!(bytes, theirs(&theirs_));
    assert_eq!(read::<Shape>(&bytes).unwrap(), shape);
    // Another type, or data of another length, is refused naming it.
    let e = read::<Point>(&theirs(&rmpv::Value::Ext(8, vec![1]))).unwrap_err();
    assert!(e.to_string().contains("type 7"), "{e}");
    let e = read::<Rgba>(&theirs(&rmpv::Value::Ext(127, vec![1, 2, 3]))).unwrap_err();
    assert!(e.to_string().contains("another length"), "{e}");
}
