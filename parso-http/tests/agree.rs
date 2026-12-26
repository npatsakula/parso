//! Heads held to `httparse`: what is a head, what it holds, how long it
//! is, and what a buffer cut anywhere says.

use proptest::prelude::*;

/// What a read said, in terms both parsers have.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Head { first: (String, String, u16), minor: u8, headers: Vec<(String, Vec<u8>)>, took: usize },
    Partial,
    Refused,
}

fn headers_of<'a>(headers: impl Iterator<Item = (&'a str, &'a [u8])>) -> Vec<(String, Vec<u8>)> {
    headers.map(|(n, v)| (n.to_string(), v.to_vec())).collect()
}

fn ours(bytes: &[u8], request: bool) -> Verdict {
    if request {
        match parso_http::request(bytes) {
            Ok(parso_http::Prefix::Value(r, took)) => Verdict::Head {
                first: (r.method.to_string(), r.target.to_string(), 0),
                minor: r.minor,
                headers: headers_of(r.headers.iter().map(|h| (h.name, h.value))),
                took,
            },
            Ok(parso_http::Prefix::Needed(_)) => Verdict::Partial,
            Err(_) => Verdict::Refused,
        }
    } else {
        match parso_http::response(bytes) {
            Ok(parso_http::Prefix::Value(r, took)) => Verdict::Head {
                // `httparse` gives no reason where one has a byte past ASCII.
                first: (String::new(), if r.reason.is_ascii() { String::from_utf8(r.reason.to_vec()).unwrap() } else { String::new() }, r.status),
                minor: r.minor,
                headers: headers_of(r.headers.iter().map(|h| (h.name, h.value))),
                took,
            },
            Ok(parso_http::Prefix::Needed(_)) => Verdict::Partial,
            Err(_) => Verdict::Refused,
        }
    }
}

fn theirs(bytes: &[u8], request: bool) -> Verdict {
    let mut space = vec![httparse::EMPTY_HEADER; 256];
    if request {
        let mut r = httparse::Request::new(&mut space);
        match r.parse(bytes) {
            Ok(httparse::Status::Complete(took)) => Verdict::Head {
                first: (r.method.unwrap().to_string(), r.path.unwrap().to_string(), 0),
                minor: r.version.unwrap(),
                headers: headers_of(r.headers.iter().map(|h| (h.name, h.value))),
                took,
            },
            Ok(httparse::Status::Partial) => Verdict::Partial,
            Err(_) => Verdict::Refused,
        }
    } else {
        let mut r = httparse::Response::new(&mut space);
        match r.parse(bytes) {
            Ok(httparse::Status::Complete(took)) => Verdict::Head {
                first: (String::new(), r.reason.unwrap().to_string(), r.code.unwrap()),
                minor: r.version.unwrap(),
                headers: headers_of(r.headers.iter().map(|h| (h.name, h.value))),
                took,
            },
            Ok(httparse::Status::Partial) => Verdict::Partial,
            Err(_) => Verdict::Refused,
        }
    }
}

/// The two on `bytes` and on every cut of them, and then with the
/// line they end in ended and an empty one after it. A whole head is
/// the same head at the same cut. A refusal is not taken back. And at
/// the last the two say the same: a refusal may come at different
/// bytes, ours as soon as a line can be no line of a head and at a
/// line's end where it is the wrong line, theirs as soon as it is not
/// the line that was due, and it is of the same inputs.
fn agree(bytes: &[u8], request: bool) -> Result<(), TestCaseError> {
    let bytes = &[bytes, b"\n\n"].concat()[..];
    let (mut we_refused, mut they_refused) = (false, false);
    for cut in 0..=bytes.len() {
        let (a, b) = (ours(&bytes[..cut], request), theirs(&bytes[..cut], request));
        if we_refused {
            prop_assert_eq!(&a, &Verdict::Refused, "we took back a refusal at {}", cut);
        }
        if they_refused {
            prop_assert_eq!(&b, &Verdict::Refused, "they took back a refusal at {}", cut);
        }
        we_refused |= a == Verdict::Refused;
        they_refused |= b == Verdict::Refused;
        if cut == bytes.len() || matches!(a, Verdict::Head { .. }) || matches!(b, Verdict::Head { .. }) {
            prop_assert_eq!(&a, &b, "cut at {} of {:?}", cut, String::from_utf8_lossy(bytes));
        }
    }
    Ok(())
}

fn token() -> impl Strategy<Value = String> {
    "[A-Za-z0-9!#$%&'*+.^_`|~-]{1,12}"
}

fn newline() -> impl Strategy<Value = &'static str> {
    prop_oneof![4 => Just("\r\n"), 1 => Just("\n")]
}

fn header() -> impl Strategy<Value = Vec<u8>> {
    (token(), "[ \t]{0,2}", "[ -~\t\u{80}-\u{ff}]{0,30}", newline()).prop_map(|(name, gap, value, nl)| {
        // The value's characters as bytes one each, so any byte past ASCII.
        let value: Vec<u8> = value.chars().map(|c| c as u8).collect();
        [name.as_bytes(), b":", gap.as_bytes(), &value, nl.as_bytes()].concat()
    })
}

fn request() -> impl Strategy<Value = Vec<u8>> {
    (
        prop::collection::vec(newline(), 0..3),
        prop_oneof![Just("GET".to_string()), Just("POST".to_string()), token()],
        "[!-~é☃𝄞]{1,40}",
        0..2u8,
        newline(),
        prop::collection::vec(header(), 0..8),
        newline(),
        prop::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(|(blank, method, target, minor, nl, headers, end, body)| {
            let mut bytes = blank.concat().into_bytes();
            bytes.extend(format!("{method} {target} HTTP/1.{minor}{nl}").bytes());
            bytes.extend(headers.concat());
            bytes.extend(end.bytes());
            bytes.extend(body);
            bytes
        })
}

fn response() -> impl Strategy<Value = Vec<u8>> {
    (
        prop::collection::vec(newline(), 0..3),
        0..2u8,
        "[0-9]{3}",
        prop::option::of("[ -~\t\u{80}-\u{ff}]{0,20}"),
        newline(),
        prop::collection::vec(header(), 0..8),
        newline(),
        prop::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(|(blank, minor, status, reason, nl, headers, end, body)| {
            let mut bytes = blank.concat().into_bytes();
            bytes.extend(format!("HTTP/1.{minor} {status}").bytes());
            if let Some(reason) = reason {
                bytes.push(b' ');
                bytes.extend(reason.chars().map(|c| c as u8));
            }
            bytes.extend(nl.bytes());
            bytes.extend(headers.concat());
            bytes.extend(end.bytes());
            bytes.extend(body);
            bytes
        })
}

/// A byte taken out, put in or changed, a few times.
fn damaged(head: impl Strategy<Value = Vec<u8>>) -> impl Strategy<Value = Vec<u8>> {
    let byte = prop_oneof![
        any::<u8>(),
        prop::sample::select(&b" \t\r\n:/.HTP1 09\x00\x7f\x80\xff"[..]),
    ];
    (head, prop::collection::vec((any::<prop::sample::Index>(), 0..3u8, byte), 1..4)).prop_map(|(mut bytes, edits)| {
        for (at, how, byte) in edits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => drop(bytes.remove(at)),
                1 => bytes.insert(at, byte),
                _ => bytes[at] = byte,
            }
        }
        bytes
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    #[test]
    fn requests(bytes in request()) {
        prop_assert!(matches!(ours(&bytes, true), Verdict::Head { .. }), "{:?}", String::from_utf8_lossy(&bytes));
        agree(&bytes, true)?;
    }

    #[test]
    fn responses(bytes in response()) {
        prop_assert!(matches!(ours(&bytes, false), Verdict::Head { .. }), "{:?}", String::from_utf8_lossy(&bytes));
        agree(&bytes, false)?;
    }

    #[test]
    fn damaged_requests(bytes in damaged(request())) {
        agree(&bytes, true)?;
    }

    #[test]
    fn damaged_responses(bytes in damaged(response())) {
        agree(&bytes, false)?;
    }

    #[test]
    fn each_read_as_the_other(bytes in prop_oneof![request(), response()]) {
        agree(&bytes, true)?;
        agree(&bytes, false)?;
    }
}
