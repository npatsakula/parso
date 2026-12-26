//! DER's own rules beside the `der` crate: a `DEFAULT` left out where the
//! value is it (X.690 §11.5), a `SET OF` in the order of its values'
//! bytes (§11.6), and a choice by an object identifier, as
//! AlgorithmIdentifier is one.

use der::asn1::{OctetString as TheirOctets, SetOfVec};
use der::{Decode, Encode};
use parso_der::{oid, read, write, Oid, OctetString, Raw, ReadDer, SetOf, WriteDer};
use proptest::prelude::*;
use std::borrow::Cow;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// `Basic ::= SEQUENCE { ca BOOLEAN DEFAULT FALSE, depth INTEGER DEFAULT 8,
///                       [0] EXPLICIT INTEGER DEFAULT 1 }`
#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
struct Basic {
    #[der(default)]
    ca: bool,
    #[der(default = 8)]
    depth: u32,
    #[der(explicit = 0, default = 1)]
    version: u8,
}

fn eight() -> u32 {
    8
}

#[derive(Debug, Clone, PartialEq, der::Sequence)]
struct TheirBasic {
    #[asn1(default = "Default::default")]
    ca: bool,
    #[asn1(default = "eight")]
    depth: u32,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// A default left out as `der` leaves it out, and read back alike.
    #[test]
    fn a_default_is_left_out_as_der_leaves_it(ca in any::<bool>(), depth in prop_oneof![Just(8u32), any::<u32>()]) {
        #[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
        struct Ours {
            #[der(default)]
            ca: bool,
            #[der(default = 8)]
            depth: u32,
        }
        let ours = write(&Ours { ca, depth }).unwrap();
        let theirs = TheirBasic { ca, depth }.to_der().unwrap();
        prop_assert_eq!(&ours, &theirs);
        prop_assert_eq!(read::<Ours>(&theirs).unwrap(), Ours { ca, depth });
        prop_assert_eq!(TheirBasic::from_der(&ours).unwrap(), TheirBasic { ca, depth });
    }

    /// A `SET OF` is written sorted, as `der` sorts it, and read only
    /// sorted, where `der` sorts what it reads.
    #[test]
    fn a_set_of_is_in_its_bytes_order(items in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..4), 0..8)) {
        let ours = write(&SetOf(items.iter().map(|b| OctetString(Cow::Borrowed(&b[..]))).collect())).unwrap();
        let theirs: SetOfVec<TheirOctets> = items.iter().map(|b| TheirOctets::new(b.clone()).unwrap()).collect::<Vec<_>>().try_into().unwrap();
        prop_assert_eq!(&ours, &theirs.to_der().unwrap());
        prop_assert!(read::<SetOf<OctetString>>(&ours).is_ok());
        // As given, unsorted: what we refuse and `der` reads, sorting it.
        let mut given = vec![0x31, 0];
        for b in &items {
            given.extend([0x04, b.len() as u8]);
            given.extend(b);
        }
        given[1] = (given.len() - 2) as u8;
        let sorted = given == ours;
        prop_assert_eq!(read::<SetOf<OctetString>>(&given).is_ok(), sorted, "{:02x?}", given);
        prop_assert_eq!(SetOfVec::<TheirOctets>::from_der(&given).unwrap().to_der().unwrap(), ours);
    }
}

#[test]
fn a_default_absent_is_it_and_written_is_refused() {
    let b = Basic { ca: false, depth: 8, version: 1 };
    assert_eq!(write(&b).unwrap(), b"\x30\x00");
    assert_eq!(read::<Basic>(b"\x30\x00").unwrap(), b);
    let b = Basic { ca: true, depth: 2, version: 3 };
    let bytes = write(&b).unwrap();
    assert_eq!(bytes, b"\x30\x0b\x01\x01\xff\x02\x01\x02\xa0\x03\x02\x01\x03");
    assert_eq!(read::<Basic>(&bytes).unwrap(), b);
    // Each default written where it equals the default: refused at its
    // value, in its field, X.690 §11.5; `der` takes these (pinned in
    // `der_takes_a_default_written`).
    for (bytes, at, field) in [
        (&b"\x30\x03\x01\x01\x00"[..], 2, "ca"),
        (b"\x30\x03\x02\x01\x08", 2, "depth"),
        (b"\x30\x05\xa0\x03\x02\x01\x01", 2, "version"),
    ] {
        let e = read::<Basic>(bytes).unwrap_err();
        assert_eq!(e.offset(), Some(at), "{e}");
        assert!(e.to_string().contains("X.690 §11.5") && e.to_string().contains(field), "{e}");
    }
}

/// `der` 0.8 reads a component written with its DEFAULT value, which X.690
/// §11.5 says DER does not include ("shall not include an encoding for any
/// component value which is equal to its default value"); we refuse it.
#[test]
fn der_takes_a_default_written() {
    let written = b"\x30\x06\x01\x01\x00\x02\x01\x08";
    assert_eq!(TheirBasic::from_der(written).unwrap(), TheirBasic { ca: false, depth: 8 });
    assert!(read::<Basic>(written).is_err());
}

/// `der` 0.8 reads a `SET OF` out of order and sorts it, where X.690 §11.6
/// says DER has its values "in ascending order"; we refuse it at the value
/// before the one ahead of it.
#[test]
fn der_sorts_a_set_of_read_out_of_order() {
    let given = b"\x31\x06\x04\x01\x02\x04\x01\x01";
    assert_eq!(SetOfVec::<TheirOctets>::from_der(given).unwrap().to_der().unwrap(), b"\x31\x06\x04\x01\x01\x04\x01\x02");
    let e = read::<SetOf<OctetString>>(given).unwrap_err();
    assert_eq!(e.offset(), Some(5), "{e}");
    assert!(e.to_string().contains("X.690 §11.6"), "{e}");
    // Two alike together are in order.
    assert!(read::<SetOf<OctetString>>(b"\x31\x06\x04\x01\x01\x04\x01\x01").is_ok());
}

/// AlgorithmIdentifier: an identifier, and parameters it defines.
#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
enum Algorithm<'a> {
    /// sha256WithRSAEncryption: NULL parameters (RFC 4055 §5).
    #[der(oid = "1.2.840.113549.1.1.11")]
    Sha256WithRsa(()),
    /// ecdsa-with-SHA256: no parameters (RFC 5758 §3.2).
    #[der(oid = "1.2.840.10045.4.3.2")]
    EcdsaSha256,
    /// id-ecPublicKey: the curve's identifier (RFC 5480 §2.1.1).
    #[der(oid = "1.2.840.10045.2.1")]
    EcPublicKey(Oid<'a>),
    /// rsaEncryption, its NULL that some leave out.
    #[der(oid = "1.2.840.113549.1.1.1")]
    Rsa(Option<()>),
    Other(Oid<'a>, Option<Raw<'a>>),
}

/// The same without a way out: an identifier no variant has is refused.
#[derive(Debug, Clone, PartialEq, ReadDer, WriteDer)]
enum Hash {
    #[der(oid = "2.16.840.1.101.3.4.2.1")]
    Sha256,
    #[der(oid = "2.16.840.1.101.3.4.2.3")]
    Sha512,
}

const P256: Oid<'static> = oid!("1.2.840.10045.3.1.7");

#[test]
fn a_choice_by_an_object_identifier() {
    for (a, bytes) in [
        (Algorithm::Sha256WithRsa(()), &b"\x30\x0d\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0b\x05\x00"[..]),
        (Algorithm::EcdsaSha256, b"\x30\x0a\x06\x08\x2a\x86\x48\xce\x3d\x04\x03\x02"),
        (Algorithm::EcPublicKey(P256), b"\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07"),
        (Algorithm::Rsa(None), b"\x30\x0b\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01"),
        (Algorithm::Rsa(Some(())), b"\x30\x0d\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01\x05\x00"),
        (Algorithm::Other(oid!("1.3.101.112"), None), b"\x30\x05\x06\x03\x2b\x65\x70"),
        (Algorithm::Other(oid!("1.3.101.112"), Some(Raw(b"\x02\x01\x05"))), b"\x30\x08\x06\x03\x2b\x65\x70\x02\x01\x05"),
    ] {
        assert_eq!(write(&a).unwrap(), bytes, "{a:?}");
        assert_eq!(read::<Algorithm>(bytes).unwrap(), a);
        // `der`'s AlgorithmIdentifier reads it the same.
        let theirs = spki::AlgorithmIdentifierRef::from_der(bytes).unwrap();
        assert_eq!(theirs.oid.as_bytes(), &bytes[4..4 + bytes[3] as usize]);
    }
    // ecdsa-with-SHA256 with a NULL it has none of: more in it than read.
    assert!(read::<Algorithm>(b"\x30\x0c\x06\x08\x2a\x86\x48\xce\x3d\x04\x03\x02\x05\x00").is_err());
    // NULL parameters where the variant holds an identifier: in the variant's name.
    let e = read::<Algorithm>(b"\x30\x0b\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x05\x00").unwrap_err();
    assert!(e.to_string().contains("1.2.840.10045.2.1"), "{e}");
    let e = read::<Hash>(b"\x30\x0b\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x02").unwrap_err();
    assert!(matches!(e.kind(), parso_der::ErrorKind::Unknown { what: "object identifier", name, .. } if name == "2.16.840.1.101.3.4.2.2"), "{e}");
    assert_eq!(e.offset(), Some(2));
    assert_eq!(read::<Hash>(&write(&Hash::Sha512).unwrap()).unwrap(), Hash::Sha512);
    // A choice by identifier is a SEQUENCE, so it may be tagged IMPLICIT.
    let tagged = write(&parso_der::Implicit::<1, _>(Hash::Sha256)).unwrap();
    assert_eq!(tagged[0], 0xa1);
    assert_eq!(read::<parso_der::Implicit<1, Hash>>(&tagged).unwrap().0, Hash::Sha256);
}

#[test]
fn oid_is_a_constant() {
    const RSA: Oid<'static> = oid!("1.2.840.113549.1.1.1");
    assert_eq!(RSA, Oid::new(&[1, 2, 840, 113549, 1, 1, 1]).unwrap());
    assert_eq!(oid!("2.999.3").to_string(), "2.999.3");
    assert_eq!(oid!("0.0").as_bytes(), [0]);
    assert_eq!(oid!("1.2.18446744073709551615").as_bytes(), Oid::new(&[1, 2, u64::MAX]).unwrap().as_bytes());
    assert_eq!(const_oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1").as_bytes(), RSA.as_bytes());
}
