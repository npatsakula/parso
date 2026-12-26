//! The derives: a struct is a `SEQUENCE` of its fields in order and an
//! enum a `CHOICE`, held to the `der` crate's derives of the same
//! shapes, and to a certificate, read into types and written back as
//! the bytes it was.

use der::{Decode, Encode};
use parso_der::{
    read, write, BitString, GeneralizedTime, Implicit, Integer, Der, OctetString, Oid, Raw, Read, ReadDer, SetOf, UtcTime,
    WriteDer,
};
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

// A certificate, as RFC 5280 has it.

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Certificate<'a> {
    /// What the signature is over, whole.
    tbs: Raw<'a>,
    algorithm: Algorithm<'a>,
    signature: BitString<'a>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Tbs<'a> {
    #[der(explicit = 0)]
    version: Option<u8>,
    serial: Integer<'a>,
    signature: Algorithm<'a>,
    issuer: Vec<SetOf<Attribute<'a>>>,
    validity: Validity<'a>,
    subject: Vec<SetOf<Attribute<'a>>>,
    key: PublicKey<'a>,
    #[der(implicit = 1)]
    issuer_id: Option<BitString<'a>>,
    #[der(implicit = 2)]
    subject_id: Option<BitString<'a>>,
    #[der(explicit = 3)]
    extensions: Option<Vec<Extension<'a>>>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Algorithm<'a> {
    id: Oid<'a>,
    parameters: Option<Raw<'a>>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Attribute<'a> {
    kind: Oid<'a>,
    /// A string of one kind or another: kept whole, to be written back.
    value: Raw<'a>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Validity<'a> {
    not_before: Time<'a>,
    not_after: Time<'a>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
enum Time<'a> {
    Utc(UtcTime<'a>),
    General(GeneralizedTime<'a>),
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct PublicKey<'a> {
    algorithm: Algorithm<'a>,
    key: BitString<'a>,
}

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Extension<'a> {
    id: Oid<'a>,
    critical: Option<bool>,
    value: OctetString<'a>,
}

#[test]
fn a_certificate_is_read_and_written_back() {
    let bytes = include_bytes!("fixtures/cert.der");
    let cert: Certificate<'_> = read(bytes).unwrap();
    assert_eq!(write(&cert).unwrap(), bytes);
    assert_eq!(cert.algorithm.id.to_string(), "1.2.840.113549.1.1.11");
    assert_eq!((cert.signature.unused(), cert.signature.bytes().len()), (0, 256));

    let tbs: Tbs<'_> = read(cert.tbs.0).unwrap();
    assert_eq!(write(&tbs).unwrap(), cert.tbs.0);
    assert_eq!(tbs.version, Some(2));
    assert_eq!(tbs.serial.as_bytes(), [0x00, 0x95, 0x30, 0xB3, 0x5E, 0x7C, 0x25, 0x22, 0xDA]);
    assert_eq!(tbs.signature, cert.algorithm);
    assert_eq!(tbs.issuer, tbs.subject);
    // Each name is a set of one attribute, its value text of some kind.
    let subject: Vec<(String, &str)> = tbs
        .subject
        .iter()
        .map(|set| (set.0[0].kind.to_string(), read::<&str>(set.0[0].value.0).unwrap()))
        .collect();
    assert_eq!(
        subject,
        [("2.5.4.6".to_string(), "NL"), ("2.5.4.10".to_string(), "parso tests"), ("2.5.4.3".to_string(), "parso.example")]
    );
    assert_eq!(tbs.validity.not_before, Time::Utc(UtcTime::new("261114230538Z").unwrap()));
    assert_eq!(tbs.validity.not_after, Time::Utc(UtcTime::new("361111230538Z").unwrap()));
    assert_eq!(tbs.key.algorithm.id.to_string(), "1.2.840.113549.1.1.1");
    // An RSA key is a sequence of two integers in the bits.
    let (modulus, exponent): (Integer<'_>, u32) = read(tbs.key.key.bytes()).unwrap();
    assert_eq!((modulus.as_bytes().len(), exponent), (257, 65537));
    assert_eq!((tbs.issuer_id, tbs.subject_id), (None, None));

    let extensions = tbs.extensions.unwrap();
    let said: Vec<(String, Option<bool>)> = extensions.iter().map(|e| (e.id.to_string(), e.critical)).collect();
    assert_eq!(
        said,
        [
            ("2.5.29.19".to_string(), Some(true)),
            ("2.5.29.15".to_string(), Some(true)),
            ("2.5.29.14".to_string(), None),
            ("2.5.29.17".to_string(), None),
        ]
    );
    // What an extension holds is a value of its own in the bytes.
    assert_eq!(read::<(bool,)>(&extensions[0].value.0).unwrap(), (true,));
    assert_eq!(read::<BitString<'_>>(&extensions[1].value.0).unwrap(), BitString::new(1, &[0x06][..]).unwrap());
    assert_eq!(read::<OctetString<'_>>(&extensions[2].value.0).unwrap().0.len(), 20);
    let names: Vec<Implicit<2, &str>> = read(&extensions[3].value.0).unwrap();
    assert_eq!(names.iter().map(|name| name.0).collect::<Vec<_>>(), ["parso.example", "www.parso.example"]);

    // And every cut of it is refused.
    for cut in 0..bytes.len() {
        assert!(read::<Certificate<'_>>(&bytes[..cut]).is_err(), "cut at {cut}");
    }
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
