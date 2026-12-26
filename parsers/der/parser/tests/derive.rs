//! The derives: a struct is a `SEQUENCE` of its fields in order and an
//! enum a `CHOICE`, held to the `der` crate's derives of the same
//! shapes; a certificate's, the crate's own `x509`, is tests/x509.rs.

use der::{Decode, Encode};
use parso_der::{read, write, Der, GeneralizedTime, Read, ReadDer, UtcTime, WriteDer};
use proptest::prelude::*;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
enum Name {
    Text(String),
    #[der(implicit = 2)]
    Number(u32),
    #[der(explicit = 4)]
    Pair((i8, bool)),
}

#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
struct Signed {
    #[der(explicit = 0)]
    version: Option<u8>,
    serial: i64,
    names: Vec<Name>,
    #[der(implicit = 1)]
    flag: Option<bool>,
    note: Option<String>,
    #[der(implicit = 3)]
    count: u16,
}

#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
struct Wrapped(Signed, #[der(explicit = 7)] Vec<Signed>);

#[derive(Debug, Clone, PartialEq, der::Sequence)]
struct TheirPair {
    a: i8,
    b: bool,
}

#[derive(Debug, Clone, PartialEq, der::Choice)]
enum TheirName {
    #[asn1(type = "UTF8String")]
    Text(String),
    #[asn1(context_specific = "2", tag_mode = "IMPLICIT")]
    Number(u32),
    #[asn1(context_specific = "4", tag_mode = "EXPLICIT", constructed = "true")]
    Pair(TheirPair),
}

#[derive(Debug, Clone, PartialEq, der::Sequence)]
struct TheirSigned {
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
    version: Option<u8>,
    serial: i64,
    names: Vec<TheirName>,
    #[asn1(context_specific = "1", tag_mode = "IMPLICIT", optional = "true")]
    flag: Option<bool>,
    #[asn1(optional = "true")]
    note: Option<String>,
    #[asn1(context_specific = "3", tag_mode = "IMPLICIT")]
    count: u16,
}

fn theirs(signed: &Signed) -> TheirSigned {
    TheirSigned {
        version: signed.version,
        serial: signed.serial,
        names: signed
            .names
            .iter()
            .map(|name| match name {
                Name::Text(text) => TheirName::Text(text.clone()),
                Name::Number(n) => TheirName::Number(*n),
                Name::Pair((a, b)) => TheirName::Pair(TheirPair { a: *a, b: *b }),
            })
            .collect(),
        flag: signed.flag,
        note: signed.note.clone(),
        count: signed.count,
    }
}

fn signed() -> impl Strategy<Value = Signed> {
    let name = prop_oneof![
        ".{0,12}".prop_map(Name::Text),
        any::<u32>().prop_map(Name::Number),
        any::<(i8, bool)>().prop_map(Name::Pair),
    ];
    (
        proptest::option::of(any::<u8>()),
        any::<i64>(),
        proptest::collection::vec(name, 0..12),
        proptest::option::of(any::<bool>()),
        proptest::option::of(".{0,150}"),
        any::<u16>(),
    )
        .prop_map(|(version, serial, names, flag, note, count)| Signed { version, serial, names, flag, note, count })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_struct_is_the_sequence_der_writes(signed in signed(), more in proptest::collection::vec(signed(), 0..3)) {
        let ours = write(&signed).expect("writes");
        let their = theirs(&signed);
        prop_assert_eq!(&ours, &their.to_der().expect("writes"));
        prop_assert_eq!(&read::<Signed>(&ours).expect("reads"), &signed);
        prop_assert_eq!(&TheirSigned::from_der(&ours).expect("reads"), &their);
        let wrapped = Wrapped(signed, more);
        prop_assert_eq!(&read::<Wrapped>(&write(&wrapped).expect("writes")).expect("reads"), &wrapped);
    }

    /// Cut anywhere or hit anywhere, a struct is read or refused and
    /// nothing else; what both read, both read alike.
    #[test]
    fn a_damaged_struct_is_read_or_refused(signed in signed(), at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let mut bytes = write(&signed).expect("writes");
        let at = at.index(bytes.len());
        prop_assert!(read::<Signed>(&bytes[..at]).is_err());
        bytes[at] = byte;
        match (read::<Signed>(&bytes), TheirSigned::from_der(&bytes)) {
            (Ok(ours), Ok(their)) => prop_assert_eq!(theirs(&ours), their),
            (Err(_), Err(_)) => {}
            // Text is read from a string of ASCII of two kinds more
            // than the one it is written as, which `der` holds it to.
            (Ok(ours), Err(_)) if write(&ours).expect("writes") != bytes => {}
            (ours, their) => prop_assert!(false, "{ours:?} and {their:?} of {bytes:02x?}"),
        }
    }
}

/// A choice of two times, as RFC 5280's `Time`.
#[derive(Debug, PartialEq, ReadDer, WriteDer)]
enum Time<'a> {
    Utc(UtcTime<'a>),
    General(GeneralizedTime<'a>),
}

/// Where an error is and what it says, its path first: "at `id`: 2: …".
fn placed<'i, T: Read<'i, Der> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    let e = read::<T>(bytes).unwrap_err();
    let path = if e.path().is_empty() { String::new() } else { format!("at `{}`: ", e.path_text()) };
    format!("{path}{}: {}", e.offset().unwrap(), e.message())
}

#[test]
fn fields_in_their_order_and_no_other() {
    #[derive(Debug, PartialEq, ReadDer, WriteDer)]
    struct Two<'a> {
        id: u8,
        name: Option<&'a str>,
        #[der(explicit = 0)]
        level: Option<u8>,
    }
    let two = Two { id: 7, name: Some("n"), level: Some(3) };
    let bytes = write(&two).unwrap();
    assert_eq!(bytes, [0x30, 0x0B, 2, 1, 7, 0x0C, 1, b'n', 0xA0, 3, 2, 1, 3]);
    assert_eq!(read::<Two<'_>>(&bytes).unwrap(), two);
    assert_eq!(read::<Two<'_>>(&[0x30, 3, 2, 1, 7]).unwrap(), Two { id: 7, name: None, level: None });
    let said = |refused: String, what: &str| assert_eq!(refused, what);
    said(placed::<Two<'_>>(&[0x30, 0]), "at `id`: 2: expected INTEGER, found the end of a value's bytes");
    // A field out of its place, and one the type has not.
    said(placed::<Two<'_>>(&[0x30, 8, 0xA0, 3, 2, 1, 3, 2, 1, 7]), "at `id`: 2: expected INTEGER, found [0]");
    said(placed::<Two<'_>>(&[0x30, 6, 2, 1, 7, 1, 1, 0]), "5: expected the end of a value's bytes, found more in it");
    said(placed::<Two<'_>>(&[0x31, 3, 2, 1, 7]), "0: expected SEQUENCE, found SET");
    // A choice none of whose variants stands there says the type.
    said(placed::<Time<'_>>(&[2, 1, 7]), "0: expected `Time`, found INTEGER");
    said(placed::<Time<'_>>(&[]), "0: expected `Time`, found end of input");
    said(placed::<Name>(&[0xA4, 3, 2, 1, 7]), "2: expected SEQUENCE, found INTEGER");
    assert_eq!(read::<Option<Time<'_>>>(&[]).unwrap(), None);
}

/// Tags apart however the types are spelled: a choice in a choice, a
/// `Box`, an alias, each read back as the field or variant written.
#[test]
fn tags_apart_by_type_read_back() {
    type Count = u32;
    #[derive(Debug, PartialEq, ReadDer, WriteDer)]
    enum Inner {
        A(Vec<u32>),
        B(bool),
    }
    #[derive(Debug, PartialEq, ReadDer, WriteDer)]
    enum Outer {
        X(Inner),
        Y(String),
        #[der(implicit = 1)]
        Z(Count),
    }
    #[derive(Debug, PartialEq, ReadDer, WriteDer)]
    struct Loose {
        a: Option<Box<Count>>,
        b: Option<Outer>,
        #[der(explicit = 0)]
        c: Option<Count>,
    }
    assert_eq!(<Outer as parso_der::At<'_>>::FIRST.has(parso_der::Tag::context(1)), true);
    for v in [Outer::X(Inner::B(true)), Outer::Y("y".into()), Outer::Z(5)] {
        assert_eq!(read::<Outer>(&write(&v).unwrap()).unwrap(), v);
    }
    for v in [
        Loose { a: None, b: Some(Outer::X(Inner::B(false))), c: Some(1) },
        Loose { a: Some(Box::new(2)), b: Some(Outer::Z(3)), c: None },
        Loose { a: None, b: Some(Outer::X(Inner::A(vec![6]))), c: Some(4) },
    ] {
        assert_eq!(read::<Loose>(&write(&v).unwrap()).unwrap(), v);
    }
}
