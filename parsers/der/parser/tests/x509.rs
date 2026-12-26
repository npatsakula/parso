//! The shipped `x509` module against the `x509-cert` crate, field by
//! field, over the certificates of the system's trust store where there is
//! one (`/etc/ssl/cert.pem`) and the test's own; and PEM against
//! `pem-rfc7468`.

use der::{Decode, Encode};
use parso_der::x509::{pem, AttributeValue, Certificate, GeneralName, KeyUsage, Time};
use parso_der::{read, write, Oid};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn store() -> Vec<(String, Vec<u8>)> {
    let mut texts = vec![include_str!("fixtures/cert.pem").to_string()];
    for path in ["/etc/ssl/cert.pem", "/etc/ssl/certs/ca-certificates.crt"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            texts.push(text);
            break;
        }
    }
    let mut out = Vec::new();
    for text in &texts {
        let ours = pem::decode(text).unwrap();
        // `pem-rfc7468`, block by block, agrees on the labels and bytes.
        let mut rest = text.as_str();
        for (label, bytes) in &ours {
            let at = rest.find("-----BEGIN ").unwrap();
            let end = rest[at..].find("-----END ").unwrap() + at;
            let end = rest[end..].find('\n').map_or(rest.len(), |n| end + n + 1);
            let (their_label, theirs) = pem_rfc7468::decode_vec(rest[at..end].as_bytes()).unwrap();
            assert_eq!((their_label, &theirs), (label.as_str(), bytes));
            rest = &rest[end..];
        }
        out.extend(ours.into_iter().filter(|(l, _)| l == "CERTIFICATE"));
    }
    out
}

fn oid_is(ours: &Oid<'_>, theirs: &const_oid::ObjectIdentifier) -> bool {
    ours.as_bytes() == theirs.as_bytes()
}

fn their_time(t: &x509_cert::time::Time) -> SystemTime {
    UNIX_EPOCH + t.to_unix_duration()
}

#[test]
fn every_certificate_reads_as_x509_cert_reads_it() {
    let certs = store();
    assert!(!certs.is_empty());
    let (mut names, mut sans, mut constraints, mut usages, mut generalized, mut plain_names, mut trailing_zero) = (0, 0, 0, 0, 0, 0, 0);
    for (n, (_, bytes)) in certs.iter().enumerate() {
        let ours: Certificate<'_> = read(bytes).unwrap_or_else(|e| panic!("certificate {n}: {e}"));
        let theirs = x509_cert::Certificate::from_der(bytes).unwrap();
        let (tbs, their_tbs) = (&ours.tbs, theirs.tbs_certificate());
        // Written back to its exact bytes, and the signed part to the
        // exact tbsCertificate TLV sliced from the input.
        assert_eq!(&write(&ours).unwrap(), bytes, "certificate {n}");
        let (raw_tbs, _, _): (parso_der::Raw<'_>, parso_der::Raw<'_>, parso_der::Raw<'_>) =
            read(bytes).unwrap_or_else(|e| panic!("certificate {n} raw: {e}"));
        assert_eq!(ours.tbs_der().unwrap(), raw_tbs.0, "certificate {n}");
        // `x509-cert` 0.3.0 rewrites pre-2050 `GeneralizedTime` into
        // `UTCTime` during decode (`rfc5280_adjust_utc_time`), mutating
        // `their_tbs.to_der()` on certs like Certum Trusted Network CA 2;
        // compare `tbs_der` to `their_tbs.to_der()` whenever `x509-cert`
        // itself round-trips the certificate unchanged.
        if theirs.to_der().unwrap() == *bytes {
            assert_eq!(ours.tbs_der().unwrap(), their_tbs.to_der().unwrap(), "certificate {n}");
        }
        assert_eq!(pem::decode_one(&ours.to_pem().unwrap(), "CERTIFICATE").unwrap(), *bytes);
        assert_eq!(
            ours.to_pem().unwrap(),
            pem_rfc7468::encode_string("CERTIFICATE", pem_rfc7468::LineEnding::LF, bytes).unwrap()
        );

        assert_eq!(tbs.version, their_tbs.version() as u8, "certificate {n}");
        assert_eq!(tbs.serial.as_bytes(), their_tbs.serial_number().as_bytes());
        for (a, b) in [(&tbs.signature, their_tbs.signature()), (&ours.signature_algorithm, theirs.signature_algorithm())] {
            assert!(oid_is(&a.algorithm, &b.oid));
            assert_eq!(a.parameters.map(|p| p.0.to_vec()), b.parameters.as_ref().map(|p| p.to_der().unwrap()));
        }
        assert_eq!(ours.signature.bytes(), theirs.signature().raw_bytes());
        assert_eq!(ours.signature.unused(), theirs.signature().unused_bits());

        // Names: each attribute, its identifier, its value's tag and bytes,
        // its text where it is a string; and the name as RFC 4514 writes it.
        for (name, their_name) in [(&tbs.issuer, their_tbs.issuer()), (&tbs.subject, their_tbs.subject())] {
            let ours: Vec<_> = name.attributes().collect();
            let theirs: Vec<_> = their_name.iter().collect();
            assert_eq!(ours.len(), theirs.len(), "certificate {n}");
            for (a, b) in ours.iter().zip(&theirs) {
                assert!(oid_is(&a.kind, &b.oid));
                let value = write(&a.value).unwrap();
                assert_eq!(value, b.value.to_der().unwrap(), "certificate {n}");
                if let Ok(s) = b.value.decode_as::<x509_cert::ext::pkix::name::DirectoryString>() {
                    assert_eq!(a.value.text().as_deref(), Some(s.value().as_ref()), "certificate {n}");
                }
                names += 1;
            }
            // `x509-cert` names attributes by a database of its own past
            // RFC 4514 §3's nine, and writes a BMPString as its bytes; where
            // a name has neither, the two write it alike.
            use parso_der::x509::oids::*;
            let plain = name.attributes().all(|a| {
                [COMMON_NAME, LOCALITY_NAME, STATE_OR_PROVINCE_NAME, ORGANIZATION_NAME, ORGANIZATIONAL_UNIT_NAME, COUNTRY_NAME, STREET_ADDRESS, DOMAIN_COMPONENT, USER_ID].contains(&a.kind)
                    && matches!(a.value, AttributeValue::Utf8(_) | AttributeValue::Printable(_) | AttributeValue::Ia5(_))
            });
            if plain {
                assert_eq!(name.to_string(), their_name.to_string(), "certificate {n}");
                plain_names += 1;
            }
        }
        assert_eq!(tbs.validity.not_before.system_time(), their_time(&their_tbs.validity().not_before), "certificate {n}");
        assert_eq!(tbs.validity.not_after.system_time(), their_time(&their_tbs.validity().not_after), "certificate {n}");
        generalized += usize::from(matches!(tbs.validity.not_after, Time::Generalized(_)));

        let (spki, their_spki) = (&tbs.subject_public_key_info, their_tbs.subject_public_key_info());
        assert!(oid_is(&spki.algorithm.algorithm, &their_spki.algorithm.oid));
        assert_eq!(spki.subject_public_key.bytes(), their_spki.subject_public_key.raw_bytes());
        assert_eq!(tbs.issuer_unique_id.is_some(), their_tbs.issuer_unique_id().is_some());
        assert_eq!(tbs.subject_unique_id.is_some(), their_tbs.subject_unique_id().is_some());

        let ours_ext = tbs.extensions.as_deref().unwrap_or(&[]);
        let theirs_ext = their_tbs.extensions().map_or(&[][..], |e| &e[..]);
        assert_eq!(ours_ext.len(), theirs_ext.len());
        for (a, b) in ours_ext.iter().zip(theirs_ext) {
            assert!(oid_is(&a.id, &b.extn_id));
            assert_eq!((a.critical, &a.value.0[..]), (b.critical, b.extn_value.as_bytes()));
        }
        // The common ones decoded, as `x509-cert` decodes them.
        let mut continue_ku = true;
        let bc = tbs.basic_constraints().unwrap();
        let their_bc = their_tbs.get_extension::<x509_cert::ext::pkix::BasicConstraints>().unwrap();
        assert_eq!(bc.map(|b| (b.ca, b.path_len)), their_bc.map(|(_, b)| (b.ca, b.path_len_constraint.map(u64::from))));
        constraints += usize::from(bc.is_some());
        let their_ku = their_tbs.get_extension::<x509_cert::ext::pkix::KeyUsage>().unwrap();
        let ku = match tbs.key_usage() {
            Ok(ku) => ku,
            // A named bit list written with a trailing zero bit, which X.690
            // §11.2.2 has DER remove ("the bitstring shall have all trailing
            // 0 bits removed before it is encoded"): two roots of macOS's
            // store write keyUsage `03 03 07 06 00`. `x509-cert` reads it;
            // we refuse it, as every reader here refuses BER that is not DER.
            Err(e) => {
                let value = &tbs.extension(&parso_der::x509::oids::KEY_USAGE).unwrap().value.0;
                assert!(value.last() == Some(&0) && e.to_string().contains("X.690 §11.2.2"), "certificate {n}: {e}");
                assert!(their_ku.is_some());
                trailing_zero += 1;
                continue_ku = false;
                None
            }
        };
        if continue_ku {
            assert_eq!(ku.map(|k| k.0), their_ku.map(|(_, k)| k.0.bits()), "certificate {n}");
        }
        if let Some(ku) = ku {
            // Written back, the bytes it was.
            let e = tbs.extension(&parso_der::x509::oids::KEY_USAGE).unwrap();
            assert_eq!(write(&ku).unwrap(), &e.value.0[..]);
            usages += 1;
        }
        let san = tbs.subject_alt_names().unwrap();
        let their_san = their_tbs.get_extension::<x509_cert::ext::pkix::SubjectAltName>().unwrap();
        let their_san = their_san.map_or(Vec::new(), |(_, s)| s.0);
        assert_eq!(san.len(), their_san.len());
        for (a, b) in san.iter().zip(&their_san) {
            use x509_cert::ext::pkix::name::GeneralName as G;
            match (a, b) {
                (GeneralName::Dns(a), G::DnsName(b)) | (GeneralName::Rfc822(a), G::Rfc822Name(b)) | (GeneralName::Uri(a), G::UniformResourceIdentifier(b)) => {
                    assert_eq!(a.as_str(), b.as_str())
                }
                (GeneralName::Ip(a), G::IpAddress(b)) => assert_eq!(&a.0[..], b.as_bytes()),
                (GeneralName::Directory(a), G::DirectoryName(b)) => assert_eq!(a.to_string(), b.to_string()),
                (GeneralName::Registered(a), G::RegisteredId(b)) => assert!(oid_is(a, b)),
                (GeneralName::Other(a), G::OtherName(b)) => assert!(oid_is(&a.type_id, &b.type_id)),
                (a, b) => panic!("certificate {n}: {a:?} and {b:?}"),
            }
            sans += 1;
        }
    }
    eprintln!("{} certificates, {names} name attributes, {plain_names} names written alike, {sans} alternative names, {constraints} basicConstraints, {usages} keyUsage, {generalized} GeneralizedTime, {trailing_zero} keyUsage with a trailing zero bit", certs.len());
    assert!(names > 0 && constraints > 0 && usages > 0 && sans > 0);
}

#[test]
fn the_test_certificate_said() {
    let der = pem::decode_one(include_str!("fixtures/cert.pem"), "CERTIFICATE").unwrap();
    assert_eq!(der, include_bytes!("fixtures/cert.der"));
    let cert: Certificate<'_> = read(&der).unwrap();
    let tbs = &cert.tbs;
    assert_eq!(tbs.version, 2);
    assert_eq!(tbs.subject.to_string(), "CN=parso.example,O=parso tests,C=NL");
    assert_eq!(tbs.subject.common_name().as_deref(), Some("parso.example"));
    assert!(matches!(tbs.subject.0[0].0[0].value, AttributeValue::Printable(_)));
    assert_eq!(tbs.validity.not_before, Time::Utc(UNIX_EPOCH + Duration::from_secs(1_794_697_538)));
    assert_eq!(tbs.validity.not_before.to_text(), "261114230538Z");
    assert!(tbs.validity.contains(UNIX_EPOCH + Duration::from_secs(1_800_000_000)));
    assert!(!tbs.validity.contains(UNIX_EPOCH));
    let bc = tbs.basic_constraints().unwrap().unwrap();
    assert!(bc.ca && bc.path_len.is_none());
    let ku = tbs.key_usage().unwrap().unwrap();
    assert!(ku.has(KeyUsage::KEY_CERT_SIGN) && ku.has(KeyUsage::CRL_SIGN) && !ku.has(KeyUsage::DIGITAL_SIGNATURE));
    let names: Vec<String> = tbs.subject_alt_names().unwrap().iter().map(|n| n.to_string()).collect();
    assert_eq!(names, ["DNS:parso.example", "DNS:www.parso.example"]);
    // A version 1 certificate has none written: its DEFAULT.
    let mut v1 = cert.clone();
    v1.tbs.version = 0;
    v1.tbs.extensions = None;
    let bytes = write(&v1).unwrap();
    assert_eq!(read::<Certificate<'_>>(&bytes).unwrap(), v1);
    assert!(x509_cert::Certificate::from_der(&bytes).is_ok());
    // Every cut of it is refused.
    for cut in 0..der.len() {
        assert!(read::<Certificate<'_>>(&der[..cut]).is_err(), "cut at {cut}");
    }
}

#[test]
fn times_go_both_ways() {
    let at = |s: i64| if s >= 0 { UNIX_EPOCH + Duration::from_secs(s as u64) } else { UNIX_EPOCH - Duration::from_secs(s.unsigned_abs()) };
    for (secs, text, utc) in [
        (0, "700101000000Z", true),
        (951_782_400, "000229000000Z", true),
        (2_524_607_999, "491231235959Z", true),
        (2_524_608_000, "20500101000000Z", false),
        (-631_152_000, "500101000000Z", true),
        (-631_152_001, "19491231235959Z", false),
        (253_402_300_799, "99991231235959Z", false),
    ] {
        let t = Time::from_system_time(at(secs)).unwrap();
        assert_eq!((t.to_text(), matches!(t, Time::Utc(_))), (text.to_string(), utc), "{secs}");
        assert_eq!(read::<Time>(&write(&t).unwrap()).unwrap(), t);
        if secs >= 0 {
            // `x509-cert`'s for the same moment writes the same bytes; it
            // holds a UTCTime from 1970 only (RFC 5280 §4.1.2.5.1 says 1950).
            let theirs = x509_cert::time::Time::try_from(at(secs)).unwrap();
            assert_eq!(write(&t).unwrap(), theirs.to_der().unwrap(), "{secs}");
        }
    }
    // A fraction of a second where a GeneralizedTime has one (X.690 §11.7).
    let t = read::<Time>(b"\x18\x1220500101000000.25Z").unwrap();
    assert_eq!(t.system_time(), at(2_524_608_000) + Duration::from_millis(250));
    assert_eq!(t.to_text(), "20500101000000.25Z");
    // What is no date, or not the one form, is refused.
    for text in ["700230000000Z", "7001010000Z", "700101000000+0100", "700101240000Z", "7001010000600Z"] {
        let mut bytes = vec![0x17, text.len() as u8];
        bytes.extend(text.as_bytes());
        assert!(read::<Time>(&bytes).is_err(), "{text}");
    }
    for text in ["20500101000000.250Z", "20500101000000.Z", "205001010000Z", "00000101000000Z"] {
        let mut bytes = vec![0x18, text.len() as u8];
        bytes.extend(text.as_bytes());
        assert!(read::<Time>(&bytes).is_err(), "{text}");
    }
    assert!(Time::from_system_time(at(253_402_300_800)).is_none());
}

#[test]
fn every_directory_string() {
    use parso_der::x509::{AttributeTypeAndValue, Name};
    use parso_der::{BmpString, PrintableString, TeletexString, UniversalString, Utf8String};
    let values = [
        AttributeValue::Utf8(Utf8String::new("Zürich").unwrap()),
        AttributeValue::Printable(PrintableString::new("Acme, Inc.").unwrap()),
        AttributeValue::Teletex(TeletexString::new("café").unwrap()),
        AttributeValue::Bmp(BmpString::new("日本").unwrap()),
        AttributeValue::Universal(UniversalString::new("𝄞")),
    ];
    // `der` 0.8 has no UniversalString (X.680 §41, a DirectoryString's
    // in RFC 5280 §4.1.2.4): its `Any` refuses tag 28, so theirs reads the
    // name without it.
    let known = Name(values[..4].iter().map(|v| parso_der::SetOf(vec![AttributeTypeAndValue { kind: parso_der::x509::oids::ORGANIZATION_NAME, value: v.clone() }])).collect());
    let name = Name(values.iter().map(|v| parso_der::SetOf(vec![AttributeTypeAndValue { kind: parso_der::x509::oids::ORGANIZATION_NAME, value: v.clone() }])).collect());
    let bytes = write(&name).unwrap();
    let back: Name<'_> = read(&bytes).unwrap();
    assert_eq!(back, name);
    let texts: Vec<String> = back.attributes().map(|a| a.value.text().unwrap().into_owned()).collect();
    assert_eq!(texts, ["Zürich", "Acme, Inc.", "café", "日本", "𝄞"]);
    assert_eq!(back.to_string(), "O=𝄞,O=日本,O=café,O=Acme\\, Inc.,O=Zürich");
    // As `x509-cert` reads them: the same text of each.
    assert!(x509_cert::name::Name::from_der(&bytes).is_err());
    let theirs = x509_cert::name::Name::from_der(&write(&known).unwrap()).unwrap();
    for (a, b) in known.attributes().zip(theirs.iter()) {
        if let Ok(s) = b.value.decode_as::<x509_cert::ext::pkix::name::DirectoryString>() {
            assert_eq!(a.value.text().unwrap(), s.value());
        }
    }
    // Each held to its alphabet.
    assert!(PrintableString::new("a@b").is_none() && BmpString::new("𝄞").is_none());
    assert!(read::<PrintableString<'_>>(b"\x13\x03a@b").is_err());
    assert!(read::<BmpString<'_>>(b"\x1e\x03\x00a\x00").is_err());
    assert!(read::<BmpString<'_>>(b"\x1e\x02\xd8\x00").is_err());
    assert!(read::<UniversalString<'_>>(b"\x1c\x04\x00\x11\x00\x00").is_err());
}

#[test]
fn pem_is_held_to_its_form() {
    let der = include_bytes!("fixtures/cert.der");
    let text = pem::encode("CERTIFICATE", der);
    assert!(text.lines().all(|l| l.len() <= 64));
    // Text around the blocks and white space in them passed over.
    let loose = format!("subject: x\n{}\n  {}", text.replace('\n', "\r\n"), pem::encode("PRIVATE KEY", b"k"));
    let blocks = pem::decode(&loose).unwrap();
    assert_eq!(blocks, vec![("CERTIFICATE".to_string(), der.to_vec()), ("PRIVATE KEY".to_string(), b"k".to_vec())]);
    for (bad, says) in [
        ("-----BEGIN A-----\nAA==\n-----END B-----\n", "closes"),
        ("-----BEGIN A-----\nAA==\n", "not ended"),
        ("-----BEGIN A-----\nAA=\n-----END A-----\n", "not base64"),
        ("-----BEGIN A-----\nAB==\n-----END A-----\n", "not base64"),
        ("-----BEGIN A-----\nA*==\n-----END A-----\n", "not base64"),
        ("-----BEGIN A-----\nA===\n-----END A-----\n", "not base64"),
    ] {
        let e = pem::decode(bad).unwrap_err();
        assert!(e.to_string().contains(says), "{bad}: {e}");
    }
    assert!(pem::decode_one(&loose, "PUBLIC KEY").is_err());
    // Nothing in a block is no line here; `pem-rfc7468` writes an empty
    // one. RFC 7468 §3's strict form has no block of nothing.
    for n in 1..8 {
        let bytes: Vec<u8> = (0..n).map(|i| (i * 37) as u8).collect();
        let ours = pem::encode("X", &bytes);
        assert_eq!(ours, pem_rfc7468::encode_string("X", pem_rfc7468::LineEnding::LF, &bytes).unwrap());
        assert_eq!(pem::decode_one(&ours, "X").unwrap(), bytes);
    }
}

#[test]
fn regression_key_usage_max_9_bits_and_generic_der_derive() {
    // KeyUsage BIT STRING: tag 0x03, len 0x03, unused bits 0x06, 2 bytes = 10 bits -> refused.
    assert!(parso_der::read::<parso_der::x509::KeyUsage>(&[0x03, 0x03, 0x06, 0x80, 0x40]).is_err());
    // 9 bits (unused bits = 7) is allowed.
    assert!(parso_der::read::<parso_der::x509::KeyUsage>(&[0x03, 0x03, 0x07, 0x80, 0x80]).is_ok());

    #[derive(Debug, PartialEq, parso_der::ReadDer, parso_der::WriteDer)]
    struct Wrap<T> {
        inner: T,
    }
    let w = Wrap { inner: 42u32 };
    let bytes = parso_der::write(&w).unwrap();
    assert_eq!(parso_der::read::<Wrap<u32>>(&bytes).unwrap(), w);
}

#[test]
fn pre_2050_generalized_time_round_trips_verbatim() {
    // SEQUENCE { GeneralizedTime "20111006083956Z", GeneralizedTime "20461006083956Z" }
    let mut der = vec![0x30, 0x22, 0x18, 0x0f];
    der.extend_from_slice(b"20111006083956Z");
    der.extend_from_slice(&[0x18, 0x0f]);
    der.extend_from_slice(b"20461006083956Z");

    let v: parso_der::x509::Validity = read(&der).unwrap();
    assert!(matches!(v.not_before, Time::Generalized(_)));
    assert!(matches!(v.not_after, Time::Generalized(_)));
    assert_eq!(write(&v).unwrap(), der);
}
