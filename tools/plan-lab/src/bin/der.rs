//! What DER costs to read and to write, beside the `der` crate and its
//! certificate type, `x509-cert`. The document: the certificates of a PEM
//! file, by default the system's roots, as DER one after another, ten times
//! over.
//!
//! Rows: `scan`, the tokens; `walk`, every value passed over; `dom`, a tree of
//! any value, and `der-dom` the same built with `der`'s `AnyRef`; `typed`, a
//! certificate as a derived struct, and `x509-typed` that crate's; `write`
//! and `x509-write`, the structs written back.
//!
//! Before anything is timed each certificate is read both ways and written
//! back, and what is written is the bytes it was.
//!
//! Figures are instructions a byte and cycles a byte, the least of the passes,
//! the cycles of the passes a performance core did all of, then MB/s by the
//! least time.
//!
//! usage: `der [PEM_FILE] [PASSES]`
use der::{Decode, Encode, Tagged};
use parso_der::{BitString, Der, GeneralizedTime, Integer, OctetString, Oid, Raw, Read, ReadDer, Reader, SetOf, UtcTime, Value, WriteDer};
use parso_plan_lab::counters;
use std::hint::black_box;
use std::time::Instant;

#[derive(Debug, PartialEq, ReadDer, WriteDer)]
struct Certificate<'a> {
    tbs: Tbs<'a>,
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

/// The certificates of a PEM file, each as its bytes.
fn certificates(pem: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut held: Option<Vec<u8>> = None;
    let (mut bits, mut have) = (0u32, 0);
    for line in pem.lines() {
        match line.trim() {
            "-----BEGIN CERTIFICATE-----" => (held, bits, have) = (Some(Vec::new()), 0, 0),
            "-----END CERTIFICATE-----" => out.extend(held.take()),
            line => {
                let Some(bytes) = held.as_mut() else { continue };
                for six in line.bytes().filter_map(|c| match c {
                    b'A'..=b'Z' => Some(c - b'A'),
                    b'a'..=b'z' => Some(c - b'a' + 26),
                    b'0'..=b'9' => Some(c - b'0' + 52),
                    b'+' => Some(62),
                    b'/' => Some(63),
                    _ => None,
                }) {
                    (bits, have) = (bits << 6 | u32::from(six), have + 6);
                    if have >= 8 {
                        have -= 8;
                        bytes.push((bits >> have) as u8);
                    }
                }
            }
        }
    }
    out
}

fn row(doc: &str, stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
        return;
    }
    let runs: Vec<([u64; 4], f64)> = (0..passes)
        .map(|_| {
            let (before, t0) = (counters::retired(), Instant::now());
            f();
            let (seconds, after) = (t0.elapsed().as_secs_f64(), counters::retired());
            (std::array::from_fn(|i| after[i] - before[i]), seconds)
        })
        .collect();
    let a_byte = |n: u64| n as f64 / size as f64;
    let instructions = a_byte(runs.iter().map(|(r, _)| r[0]).min().expect("a run"));
    let on_p = runs.iter().filter(|(r, _)| r[2] as f64 >= 0.999 * r[0] as f64).map(|(r, _)| r[1]).min();
    let cycles = match on_p {
        Some(cycles) => format!("{:8.2}  ", a_byte(cycles)),
        None => format!("{:8.2} E", a_byte(runs.iter().map(|(r, _)| r[1]).min().expect("a run"))),
    };
    let fastest = runs.iter().map(|(_, s)| *s).fold(f64::INFINITY, f64::min);
    println!("{doc:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", size as f64 / fastest / 1e6);
}

/// Every value of the input as `T`, one after another.
fn each<'i, T: Read<'i, Der>>(input: &'i [u8]) -> Vec<T> {
    let mut cur = Reader::new(input);
    let mut out = Vec::new();
    while !cur.is_done().expect("lexes") {
        out.push(cur.value::<T>().expect("reads"));
    }
    out
}

/// A tree by `der`: a value's tag and bytes, or the values in it.
#[allow(dead_code)]
enum Theirs<'a> {
    Primitive(der::asn1::AnyRef<'a>),
    Constructed(der::Tag, Vec<Theirs<'a>>),
}

fn their_tree(mut rest: &[u8]) -> Vec<Theirs<'_>> {
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (any, tail) = der::asn1::AnyRef::from_der_partial(rest).expect("der reads");
        out.push(match any.tag().is_constructed() {
            true => Theirs::Constructed(any.tag(), their_tree(any.value())),
            false => Theirs::Primitive(any),
        });
        rest = tail;
    }
    out
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let path = match args.peek() {
        Some(arg) if arg.parse::<usize>().is_err() => args.next().unwrap(),
        _ => "/etc/ssl/cert.pem".to_string(),
    };
    // `ab.py` hands every lab binary the corpora's directory; the
    // certificates are the system's.
    let path = if std::path::Path::new(&path).is_dir() { "/etc/ssl/cert.pem".to_string() } else { path };
    let passes = args.next().and_then(|n| n.parse().ok()).unwrap_or(9);
    let pem = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let certs = certificates(&pem);
    assert!(!certs.is_empty(), "{path}: no certificate in it");

    // Each one both ways, and back to its bytes.
    for (place, bytes) in certs.iter().enumerate() {
        let ours: Certificate<'_> = parso_der::read(bytes).unwrap_or_else(|e| panic!("certificate {place}: {e}"));
        assert!(parso_der::write(&ours).unwrap() == *bytes, "certificate {place}: not written back as it was");
        let tree: Value<'_> = parso_der::read(bytes).unwrap();
        assert!(parso_der::write(&tree).unwrap() == *bytes, "certificate {place}: its tree is not written back as it was");
        let theirs = x509_cert::Certificate::from_der(bytes).unwrap_or_else(|e| panic!("certificate {place}, x509-cert: {e}"));
        assert!(theirs.to_der().unwrap() == *bytes, "certificate {place}: x509-cert writes other bytes");
        let serial = theirs.tbs_certificate().serial_number().as_bytes();
        assert!(serial == ours.tbs.serial.as_bytes(), "certificate {place}: the serial numbers differ");
    }

    let times = 10;
    let input: Vec<u8> = std::iter::repeat_n(certs.concat(), times).flatten().collect();
    let slices: Vec<&[u8]> = each::<Raw<'_>>(&input).into_iter().map(|raw| raw.0).collect();
    let name = "certificates.der";
    let n = input.len();
    eprintln!("{} certificates of {path}, {times} times over, {n} bytes", certs.len());

    row(name, "scan", n, passes, || {
        black_box(parso_der::grammar::der::token::cursor(black_box(&input)).map(|t| t.unwrap()).count());
    });
    row(name, "walk", n, passes, || {
        let mut cur = Reader::new(black_box(&input));
        while !cur.is_done().unwrap() {
            cur.skip_value().unwrap();
        }
    });
    row(name, "dom", n, passes, || {
        black_box(each::<Value<'_>>(black_box(&input)));
    });
    row(name, "der-dom", n, passes, || {
        black_box(their_tree(black_box(&input)));
    });
    row(name, "typed", n, passes, || {
        black_box(each::<Certificate<'_>>(black_box(&input)));
    });
    row(name, "x509-typed", n, passes, || {
        for bytes in &slices {
            black_box(x509_cert::Certificate::from_der(black_box(bytes)).unwrap());
        }
    });
    let ours = each::<Certificate<'_>>(&input);
    row(name, "write", n, passes, || {
        for cert in &ours {
            black_box(parso_der::write(black_box(cert)).unwrap());
        }
    });
    let theirs: Vec<x509_cert::Certificate> = slices.iter().map(|bytes| x509_cert::Certificate::from_der(bytes).unwrap()).collect();
    row(name, "x509-write", n, passes, || {
        for cert in &theirs {
            black_box(cert.to_der().unwrap());
        }
    });
}
