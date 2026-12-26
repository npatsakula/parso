//! `as = Text<P>` in DER: a text read out of a `UTF8String` (or a
//! `PrintableString` or an `IA5String`, as a `&str` is) with where it
//! stood, so the error of a parse of it is said where in the input the
//! byte it is about stands — DER's strings having no escapes, each
//! byte where it is — and a field read and written through its
//! adapter, plain, under `explicit`, under `implicit` and `OPTIONAL`,
//! its writes the adapter's `show` text as a `UTF8String`.

use parso_der::{read, write, Error, ReadDer, Text, TextAdapter, TextAt, WriteDer};

// The adapter the rows read through, tests/as.rs's shape: a
// third-party-style stamp parsed by a `parser!` grammar, its adapter
// naming `parso_der` alone.
parso_macros::parser! {
    pub stamp {
        ws = [' '];
        let d = ['0'..='9'];
        Year = d d d d;
        Two = d d;
        start stamp;
        rule stamp { y:Year "-" mo:Two "-" d:Two "T" h:Two ":" mi:Two ":" s:Two "Z" }
    }
}

/// A foreign crate's timestamp: knows nothing of parso.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    y: i32,
    mo: u8,
    d: u8,
    h: u8,
    mi: u8,
    s: u8,
}

impl Stamp {
    /// `2026-11-{d}T10:00:00Z`.
    fn of(d: u8) -> Stamp {
        Stamp { y: 2026, mo: 11, d, h: 10, mi: 0, s: 0 }
    }
}

impl std::fmt::Display for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", self.y, self.mo, self.d, self.h, self.mi, self.s)
    }
}

/// The adapter `Text<Rfc3339>` is of: the grammar's error, and its own
/// refusal at bytes of the text.
struct Rfc3339;

impl TextAdapter<Stamp> for Rfc3339 {
    fn parse(text: &str) -> Result<Stamp, Error> {
        let t = stamp::parse(text)?;
        let n = |x: &str| x.parse::<u32>().unwrap_or(0);
        if !(1..=12).contains(&n(t.mo)) {
            // a refusal of the adapter's own, at bytes of the text
            return Err(Error::custom(format!("month {} is none", t.mo)).with_span(5..7));
        }
        Ok(Stamp { y: n(t.y) as i32, mo: n(t.mo) as u8, d: n(t.d) as u8, h: n(t.h) as u8, mi: n(t.mi) as u8, s: n(t.s) as u8 })
    }
    fn show(v: &Stamp) -> impl std::fmt::Display {
        v
    }
}

/// The text's byte and a range of it, at where it stood: the
/// `UTF8String`'s own bytes, the identifier and the length before
/// them.
#[test]
fn a_texts_byte_is_where_it_stood() {
    #[derive(ReadDer, Debug)]
    struct Ev<'i> {
        at: TextAt<'i>,
    }

    #[derive(WriteDer)]
    struct Raw {
        at: String,
    }

    for (text, inner, at) in [
        ("2026-11-22X10:00:00Z", 10..10, 14..14),
        ("2026-13-22T10:00:00Z", 5..7, 9..11),
    ] {
        let b = write(&Raw { at: text.to_string() }).unwrap();
        let ev: Ev = read(&b).unwrap();
        assert_eq!((ev.at.text.as_ref(), ev.at.source(inner)), (text, at));
    }
}

/// A field's adapter, `as = Text<Rfc3339>`: the field read as the text
/// the adapter parses and written as the text it shows, a
/// `UTF8String` — under `explicit`, a tag around it, under `implicit`,
/// one in place of the string's own, and `OPTIONAL`, a `None` no
/// bytes.
#[test]
fn a_derived_field_is_read_and_written_by_its_adapter() {
    #[derive(Debug, PartialEq, ReadDer, WriteDer)]
    struct At {
        #[parso(as = Text<Rfc3339>)]
        at: Stamp,
        #[der(explicit = 0)]
        #[parso(as = Text<Rfc3339>)]
        by: Stamp,
        #[der(implicit = 1)]
        #[parso(as = Text<Rfc3339>)]
        made: Stamp,
        #[parso(as = Option<Text<Rfc3339>>)]
        maybe: Option<Stamp>,
    }

    let none = At { at: Stamp::of(22), by: Stamp::of(23), made: Stamp::of(24), maybe: None };
    let said = write(&none).unwrap();
    // The stamps as UTF8Strings, the second in `[0]`, the third under
    // `[1]` in place of the string's own tag, a `None` nothing.
    assert_eq!(
        said,
        [
            &[0x30, 0x44, 0x0C, 0x14][..],
            b"2026-11-22T10:00:00Z",
            &[0xA0, 0x16, 0x0C, 0x14][..],
            b"2026-11-23T10:00:00Z",
            &[0x81, 0x14][..],
            b"2026-11-24T10:00:00Z",
        ]
        .concat()
    );
    assert_eq!(read::<At>(&said).unwrap(), none);

    let some = At { maybe: Some(Stamp::of(25)), ..none };
    let said = write(&some).unwrap();
    assert_eq!(
        said,
        [
            &[0x30, 0x5A, 0x0C, 0x14][..],
            b"2026-11-22T10:00:00Z",
            &[0xA0, 0x16, 0x0C, 0x14][..],
            b"2026-11-23T10:00:00Z",
            &[0x81, 0x14][..],
            b"2026-11-24T10:00:00Z",
            &[0x0C, 0x14][..],
            b"2026-11-25T10:00:00Z",
        ]
        .concat()
    );
    assert_eq!(read::<At>(&said).unwrap(), some);
}

/// The adapter's error, placed at the text's bad byte and said in the
/// field: the grammar's refusal, and the adapter's own at the bytes of
/// the month.
#[test]
fn an_adapters_error_is_at_the_bad_byte() {
    #[derive(Debug, ReadDer)]
    struct At {
        #[parso(as = Text<Rfc3339>)]
        at: Stamp,
        #[der(explicit = 0)]
        #[parso(as = Text<Rfc3339>)]
        by: Stamp,
    }

    // `SEQUENCE { UTF8String(at), [0] { UTF8String(by) } }`.
    let said = |at: &str, by: &str| {
        let one = |text: &str| {
            let mut b = vec![0x0C, text.len() as u8];
            b.extend(text.as_bytes());
            b
        };
        let mut all = one(at);
        all.push(0xA0);
        all.push((2 + by.len()) as u8);
        all.extend(one(by));
        let mut said = vec![0x30, all.len() as u8];
        said.extend(all);
        said
    };

    // Read well first: both fields by their adapters, the second out
    // of its `[0]`.
    let v = read::<At>(&said("2026-11-22T10:00:00Z", "2026-11-23T10:00:00Z")).unwrap();
    assert_eq!((v.at, v.by), (Stamp::of(22), Stamp::of(23)));

    // The grammar's refusal in the plain field: the seconds' bad
    // digit, byte 14 of the text, at 4 + 14 of the input.
    let e = read::<At>(&said("2026-11-22T10:0X:00Z", "2026-11-23T10:00:00Z")).unwrap_err();
    assert_eq!((e.span(), e.to_string()), (Some(18..18), "at `at`: syntax error at byte 18: expected '0'..='9', found `X`".to_string()));
    // In the `explicit` field: past its tag and the header of the
    // string in it, at 28 + 14.
    let e = read::<At>(&said("2026-11-22T10:00:00Z", "2026-11-23T10:0X:00Z")).unwrap_err();
    assert_eq!((e.span(), e.to_string()), (Some(42..42), "at `by`: syntax error at byte 42: expected '0'..='9', found `X`".to_string()));
    // The adapter's own, at the bytes of the month.
    let e = read::<At>(&said("2026-13-22T10:00:00Z", "2026-11-23T10:00:00Z")).unwrap_err();
    assert_eq!((e.span(), e.to_string()), (Some(9..11), "at `at`: month 13 is none (byte 9)".to_string()));
}
