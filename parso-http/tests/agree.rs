//! Heads held to `httparse`, a profile at a time: what is a head, what
//! it holds, how long it is, and what a buffer cut anywhere says.
//!
//! * `Compatible` is `httparse` by default, exactly.
//! * `Lenient` is `httparse` under every `allow_*` flag, exactly, but
//!   for a target beginning with a colon (see `profiles.rs`).
//! * `Strict` reads no head `httparse` does not, and the same head where
//!   both do; where only `httparse` reads one, the head breaks a rule
//!   RFC 9112 has a recipient refuse, found here by a reading of its
//!   own: a newline alone (§2.2), a target past ASCII (§3.2), a status
//!   line with no space after the code (§4), a status outside 100 to
//!   599 (RFC 9110 §15).

use parso_http::{Parser, Profile};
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

fn ours(bytes: &[u8], request: bool, profile: Profile) -> Verdict {
    let parser = Parser::new(profile);
    if request {
        match parser.request(bytes) {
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
        match parser.response(bytes) {
            Ok(parso_http::Prefix::Value(r, took)) => Verdict::Head {
                // `httparse` gives no reason where one has a byte past ASCII.
                first: (String::new(), if r.reason.is_ascii() { String::from_utf8(r.reason.to_vec()).unwrap() } else { String::new() }, r.status.code()),
                minor: r.minor,
                headers: headers_of(r.headers.iter().map(|h| (h.name, h.value))),
                took,
            },
            Ok(parso_http::Prefix::Needed(_)) => Verdict::Partial,
            Err(_) => Verdict::Refused,
        }
    }
}

/// `httparse`'s configuration a profile is held to: its default, or
/// every flag that lets a head be read that its default refuses.
fn config(profile: Profile) -> httparse::ParserConfig {
    let mut config = httparse::ParserConfig::default();
    if profile == Profile::Lenient {
        config
            .allow_spaces_after_header_name_in_responses(true)
            .allow_obsolete_multiline_headers_in_responses(true)
            .allow_multiple_spaces_in_request_line_delimiters(true)
            .allow_multiple_spaces_in_response_status_delimiters(true)
            .allow_space_before_first_header_name(true);
    }
    config
}

fn theirs(bytes: &[u8], request: bool, profile: Profile) -> Verdict {
    let mut space = vec![httparse::EMPTY_HEADER; 256];
    let config = config(profile);
    if request {
        let mut r = httparse::Request::new(&mut space);
        match config.parse_request(&mut r, bytes) {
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
        match config.parse_response(&mut r, bytes) {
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

/// Why RFC 9112 has a recipient refuse a head `httparse` read: the
/// rule's section, found by a reading of the bytes of its own.
fn strict_refuses(bytes: &[u8], theirs: &Verdict, request: bool) -> Option<&'static str> {
    let Verdict::Head { first, took, .. } = theirs else { return None };
    let head = &bytes[..*took];
    if head.iter().enumerate().any(|(i, &b)| b == b'\n' && (i == 0 || head[i - 1] != b'\r')) {
        return Some("§2.2: a line ends in CRLF");
    }
    if request && !first.1.is_ascii() {
        return Some("§3.2: a target is ASCII");
    }
    let line = &head[head.iter().position(|&b| b != b'\r' && b != b'\n').unwrap_or(0)..];
    if !request && line.get(12) != Some(&b' ') {
        return Some("§4: a space after the status code");
    }
    if !request && !(100..=599).contains(&first.2) {
        return Some("RFC 9110 §15: a status is 100 to 599");
    }
    None
}

/// Why the lenient profile refuses what `httparse` reads under every
/// flag: a target beginning with a colon, which no form of RFC 9112
/// §3.2's does and which would make a request line and a header spaced
/// before its colon one line.
fn lenient_refuses(theirs: &Verdict, request: bool) -> Option<&'static str> {
    let Verdict::Head { first, .. } = theirs else { return None };
    (request && first.1.starts_with(':')).then_some("a target beginning with a colon")
}

/// The two readings of a cut where they differ: allowed where ours
/// refuses for a reason its profile says.
fn differ(bytes: &[u8], a: &Verdict, b: &Verdict, request: bool, profile: Profile) -> Result<(), TestCaseError> {
    let why = match (profile, a) {
        (Profile::Strict, Verdict::Refused) => strict_refuses(bytes, b, request),
        (Profile::Lenient, Verdict::Refused) => lenient_refuses(b, request),
        _ => None,
    };
    prop_assert!(why.is_some(), "{:?} of {:?}: ours {:?}, theirs {:?}", profile, String::from_utf8_lossy(bytes), a, b);
    Ok(())
}

/// The two on `bytes` and on every cut of them, and then with the
/// line they end in ended and an empty one after it. A whole head is
/// the same head at the same cut. A refusal is not taken back. And at
/// the last the two say the same, or ours refuses for a reason of its
/// profile's: a refusal may come at different bytes, ours as soon as a
/// line can be no line of a head and at a line's end where it is the
/// wrong line, theirs as soon as it is not the line that was due, and
/// it is of the same inputs.
fn agree(bytes: &[u8], request: bool, profile: Profile) -> Result<(), TestCaseError> {
    let end: &[u8] = if profile == Profile::Strict { b"\r\n\r\n" } else { b"\n\n" };
    let bytes = &[bytes, end].concat()[..];
    let (mut we_refused, mut they_refused) = (false, false);
    for cut in 0..=bytes.len() {
        let (a, b) = (ours(&bytes[..cut], request, profile), theirs(&bytes[..cut], request, profile));
        if we_refused {
            prop_assert_eq!(&a, &Verdict::Refused, "we took back a refusal at {}", cut);
        }
        if they_refused {
            prop_assert_eq!(&b, &Verdict::Refused, "they took back a refusal at {}", cut);
        }
        we_refused |= a == Verdict::Refused;
        they_refused |= b == Verdict::Refused;
        if matches!(a, Verdict::Head { .. }) {
            prop_assert_eq!(&a, &b, "cut at {} of {:?}", cut, String::from_utf8_lossy(bytes));
        } else if cut == bytes.len() || matches!(b, Verdict::Head { .. }) {
            if a != b {
                differ(&bytes[..cut], &a, &b, request, profile)?;
            }
        }
    }
    Ok(())
}

fn token() -> impl Strategy<Value = String> {
    "[A-Za-z0-9!#$%&'*+.^_`|~-]{1,12}"
}

fn newline(profile: Profile) -> BoxedStrategy<&'static str> {
    match profile {
        Profile::Strict => Just("\r\n").boxed(),
        _ => prop_oneof![4 => Just("\r\n"), 1 => Just("\n")].boxed(),
    }
}

/// Spaces where the first line has one: more where the profile reads
/// them.
fn spaces(profile: Profile) -> BoxedStrategy<String> {
    match profile {
        Profile::Lenient => " {1,3}".boxed(),
        _ => Just(" ".to_string()).boxed(),
    }
}

/// The characters of a value as bytes one each, so any byte past ASCII.
fn bytes_of(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u8).collect()
}

/// A header, the first of a head where `first`: spaces before its name
/// where it is the first and the profile reads them, before its colon
/// and lines folded onto it where the head is a response's and the
/// profile reads them.
fn header(profile: Profile, request: bool, first: bool) -> impl Strategy<Value = Vec<u8>> {
    let lenient = profile == Profile::Lenient;
    let (lead, before) = match (lenient, request) {
        (true, _) if first => ("[ \t]{0,2}", if request { "" } else { "[ \t]{0,2}" }),
        (true, false) => ("", "[ \t]{0,2}"),
        _ => ("", ""),
    };
    let folds = if lenient && !request { 0..3usize } else { 0..1usize };
    (
        lead,
        token(),
        before,
        "[ \t]{0,2}",
        "[ -~\t\u{80}-\u{ff}]{0,30}",
        newline(profile),
        prop::collection::vec(("[ \t]{1,2}", "[ -~\t\u{80}-\u{ff}]{0,12}", newline(profile)), folds),
    )
        .prop_map(|(lead, name, before, gap, value, nl, folds)| {
            let mut bytes = [lead.as_bytes(), name.as_bytes(), before.as_bytes(), b":", gap.as_bytes(), &bytes_of(&value), nl.as_bytes()].concat();
            for (space, value, nl) in folds {
                bytes.extend([space.as_bytes(), &bytes_of(&value), nl.as_bytes()].concat());
            }
            bytes
        })
}

/// A head's headers, or, where the profile reads one, a line of spaces
/// in their place.
fn headers(profile: Profile, request: bool) -> BoxedStrategy<Vec<u8>> {
    let some = (header(profile, request, true), prop::collection::vec(header(profile, request, false), 0..7), newline(profile))
        .prop_map(|(first, rest, end)| [first, rest.concat(), end.as_bytes().to_vec()].concat());
    let none = newline(profile).prop_map(|end| end.as_bytes().to_vec());
    match profile {
        Profile::Lenient => prop_oneof![
            4 => some,
            1 => none,
            1 => ("[ \t]{1,3}", newline(profile)).prop_map(|(gap, end)| [gap.as_bytes(), end.as_bytes()].concat()),
        ]
        .boxed(),
        _ => prop_oneof![4 => some, 1 => none].boxed(),
    }
}

fn request(profile: Profile) -> impl Strategy<Value = Vec<u8>> {
    let target = match profile {
        Profile::Strict => "[!-~]{1,40}".boxed(),
        // A target beginning with a colon is the lenient profile's one
        // known difference, pinned in `profiles.rs`.
        Profile::Compatible => "[!-~é☃𝄞]{1,40}".boxed(),
        Profile::Lenient => "[!-9;-~é☃𝄞][!-~é☃𝄞]{0,39}".boxed(),
    };
    (
        prop::collection::vec(newline(profile), 0..3),
        prop_oneof![Just("GET".to_string()), Just("POST".to_string()), token()],
        spaces(profile),
        target,
        spaces(profile),
        0..2u8,
        newline(profile),
        headers(profile, true),
        prop::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(|(blank, method, s1, target, s2, minor, nl, headers, body)| {
            let mut bytes = blank.concat().into_bytes();
            bytes.extend(format!("{method}{s1}{target}{s2}HTTP/1.{minor}{nl}").bytes());
            bytes.extend(headers);
            bytes.extend(body);
            bytes
        })
}

fn response(profile: Profile) -> impl Strategy<Value = Vec<u8>> {
    let reason = match profile {
        // RFC 9112 §4: the space after the code is there, a reason or not.
        Profile::Strict => "[ -~\t\u{80}-\u{ff}]{0,20}".prop_map(Some).boxed(),
        _ => prop::option::of("[ -~\t\u{80}-\u{ff}]{0,20}").boxed(),
    };
    (
        prop::collection::vec(newline(profile), 0..3),
        0..2u8,
        spaces(profile),
        match profile {
            Profile::Strict => "[1-5][0-9]{2}",
            _ => "[0-9]{3}",
        },
        spaces(profile),
        reason,
        newline(profile),
        headers(profile, false),
        prop::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(|(blank, minor, s1, status, s2, reason, nl, headers, body)| {
            let mut bytes = blank.concat().into_bytes();
            bytes.extend(format!("HTTP/1.{minor}{s1}{status}").bytes());
            if let Some(reason) = reason {
                bytes.extend(s2.bytes());
                bytes.extend(bytes_of(&reason));
            }
            bytes.extend(nl.bytes());
            bytes.extend(headers);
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

const PROFILES: [Profile; 3] = [Profile::Strict, Profile::Compatible, Profile::Lenient];

fn profile() -> impl Strategy<Value = Profile> {
    prop::sample::select(&PROFILES[..])
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    /// A head made in a profile's language is read in it, and as
    /// `httparse` reads it.
    #[test]
    fn requests((profile, bytes) in profile().prop_flat_map(|p| (Just(p), request(p)))) {
        prop_assert!(matches!(ours(&bytes, true, profile), Verdict::Head { .. }), "{:?}: {:?}", profile, String::from_utf8_lossy(&bytes));
        agree(&bytes, true, profile)?;
    }

    #[test]
    fn responses((profile, bytes) in profile().prop_flat_map(|p| (Just(p), response(p)))) {
        prop_assert!(matches!(ours(&bytes, false, profile), Verdict::Head { .. }), "{:?}: {:?}", profile, String::from_utf8_lossy(&bytes));
        agree(&bytes, false, profile)?;
    }

    /// Any head of any profile's language, damaged, read by each.
    #[test]
    fn damaged_requests(bytes in damaged(profile().prop_flat_map(request))) {
        for profile in PROFILES {
            agree(&bytes, true, profile)?;
        }
    }

    #[test]
    fn damaged_responses(bytes in damaged(profile().prop_flat_map(response))) {
        for profile in PROFILES {
            agree(&bytes, false, profile)?;
        }
    }

    #[test]
    fn each_read_as_the_other(bytes in profile().prop_flat_map(|p| prop_oneof![request(p), response(p)])) {
        for profile in PROFILES {
            agree(&bytes, true, profile)?;
            agree(&bytes, false, profile)?;
        }
    }
}
