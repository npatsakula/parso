//! `as = A` in XML: a field's adapter — a type of `TextAdapter` of the
//! field's type — on an attribute, the element's text and a text
//! child, read and written through it, and the error each places: at
//! the byte of the document the byte the adapter's parse is about
//! stood at, the references it read walked, for the resident walk; at
//! the attribute's name or the element's `<` for a streaming source,
//! which holds no bytes of the document.

use parso_xml::{EventSource, ReadXml, Text, TextAdapter, WriteXml, Xml};

/// The rows' value: up to three ASCII digits, the first that is not
/// one the error's byte, `12X` refused at its `X`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Digits(u16);

/// The adapter the rows read through.
struct Three;

impl TextAdapter<Digits> for Three {
    fn parse(text: &str) -> Result<Digits, parso_xml::Error> {
        let mut n = 0u16;
        for (at, &b) in text.as_bytes().iter().enumerate() {
            match b {
                b'0'..=b'9' if at < 3 => n = n * 10 + u16::from(b - b'0'),
                b'0'..=b'9' => return Err(bad(at, "the end of three digits", b)),
                _ => return Err(bad(at, "'0'..='9'", b)),
            }
        }
        Ok(Digits(n))
    }

    fn show(v: &Digits) -> impl std::fmt::Display {
        v.0
    }
}

/// The parse's own refusal, at byte `at` of the text.
fn bad(at: usize, expected: &'static str, found: u8) -> parso_xml::Error {
    parso_xml::Error::syntax(at, expected, format!("`{}`", char::from(found)))
}

/// An attribute, the element's text and a text child, each through the
/// adapter: the shape every row below reads.
#[derive(Debug, PartialEq, ReadXml, WriteXml)]
struct E {
    #[xml(attr)]
    #[parso(as = Text<Three>)]
    a: Digits,
    #[xml(text)]
    #[parso(as = Text<Three>)]
    t: Digits,
    #[parso(as = Text<Three>)]
    c: Digits,
}

/// The document element, read as `E`, over the resident walk.
fn read(doc: &str, root: &str) -> Result<E, parso_xml::Error> {
    parso_xml::read(doc, root)
}

/// The same over a streaming source: a `Read` of the document's bytes.
fn streamed(doc: &str, root: &str) -> Result<E, parso_xml::Error> {
    parso_xml::Typed::new(Xml::new().events_reader(std::io::Cursor::new(doc.as_bytes())))
        .element::<E>(root)
}

/// The three fields, round-tripped: the adapter's text written as the
/// attribute, the text and the child, and read back.
#[test]
fn the_three_fields_round_trip() {
    let e = E { a: Digits(12), t: Digits(34), c: Digits(56) };
    let doc = parso_xml::write(&e, "e").unwrap();
    assert_eq!(doc, "<e a=\"12\">34<c>56</c></e>");
    assert_eq!(read(&doc, "e"), Ok(e));
}

/// An attribute's value through references: the bad byte of the text at
/// the byte of the document it stood at, past the references that made
/// the bytes before it; flat, at its own byte. A missing attribute,
/// refused in the head where it is read, is placed at the element.
#[test]
fn an_attribute_through_references_places_its_error() {
    // `&#49;` is 1 and `&#50;` is 2: the `X` of `12X` is the text's
    // third byte, the document's sixteenth.
    let doc = r#"<e a="&#49;&#50;X">123<c>456</c></e>"#;
    let e = read(doc, "e").unwrap_err();
    assert_eq!(
        (e.span(), e.to_string()),
        (Some(16..16), "at `e`: syntax error at byte 16: expected '0'..='9', found `X`".to_string())
    );
    let e = read(r#"<e a="12X">123<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(8..8));
    let e = read(r#"<e t="123"><c>456</c></e>"#, "e").unwrap_err();
    assert!(matches!(e.kind(), parso_xml::ErrorKind::Missing { .. }), "{e}");
    assert_eq!(e.span(), Some(0..0));
}

/// The element's text, a run with a reference in it: the error at the
/// byte of the document the text's bad byte stood at, past the
/// reference; CDATA in the element's text, verbatim, a byte for a byte.
#[test]
fn the_text_places_its_error() {
    // `&#50;` is 2: the text `12X`, its `X` at the text's third byte,
    // stands at the document's seventeenth, past the attribute and the
    // reference.
    let e = read(r#"<e a="123">1&#50;X<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(
        (e.span(), e.to_string()),
        (Some(17..17), "at `e`: syntax error at byte 17: expected '0'..='9', found `X`".to_string())
    );
    let e = read(r#"<e a="123"><![CDATA[12X]]><c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(22..22));
}

/// A text child whose content is a CDATA section: the error at the byte
/// of the section's content; at the run's byte where the child's text
/// is a run.
#[test]
fn a_cdata_child_places_its_error() {
    // The child's text `12X` is the section's content, the document's
    // thirty-fourth byte on.
    let e = read(r#"<e a="123" t="456"><c><![CDATA[12X]]></c></e>"#, "e").unwrap_err();
    assert_eq!(
        (e.span(), e.to_string()),
        (Some(33..33), "at `e.c`: syntax error at byte 33: expected '0'..='9', found `X`".to_string())
    );
    let e = read(r#"<e a="123" t="456"><c>12X</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(24..24));
}

/// The element's text in pieces — runs and CDATA sections, whatever
/// order they come in — the error placed in the piece the byte it is
/// about is in, each through its own bytes.
#[test]
fn a_text_of_pieces_places_its_error_in_its_piece() {
    // The text `12X3`: the `X` is in the CDATA piece.
    let e = read(r#"<e a="123">1<![CDATA[2X]]>3<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(22..22));
    // The text `123X`: the `X` is in the run after the section.
    let e = read(r#"<e a="123">1<![CDATA[2]]>3X<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(26..26));
}

/// A streaming source holds no bytes of the document: the error at the
/// attribute's name, or at the element's `<` — the child's own element
/// for a child, the reader's own for the text.
#[test]
fn a_streaming_source_places_at_the_name_or_the_element() {
    let e = streamed(r#"<e a="&#49;&#50;X">123<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(3..3));
    let e = streamed(r#"<e a="123">12X<c>456</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(0..0));
    // The child's own element: its `<`, the document's twentieth byte.
    let e = streamed(r#"<e a="123" t="456"><c>12X</c></e>"#, "e").unwrap_err();
    assert_eq!(e.span(), Some(19..19));
}

/// The document's bytes a placement asks of the source: the resident
/// walk holds them whole, from any offset on; a streaming one holds
/// none of them.
#[test]
fn the_sources_of_the_document_s_bytes() {
    fn held<S: EventSource>(src: &S, at: usize) -> Option<&str> {
        src.source_from(at)
    }
    assert_eq!(held(&parso_xml::events(r#"<e a="12">34</e>"#), 3), Some(r#"a="12">34</e>"#));
    assert_eq!(held(&parso_xml::events(r#"<e a="12">34</e>"#), 18), None);
    assert_eq!(held(&Xml::new().events_reader(&b"<e/>"[..]), 0), None);
}

/// A field of `Got` — the runtime half of an `as` field, a field that
/// says no adapter: the child's text through the adapter, its error
/// placed as the derive's is.
#[test]
fn a_got_field_reads_a_child_through_the_adapter() {
    use parso_xml::Got;

    #[derive(Debug, ReadXml)]
    struct Ev {
        c: Got<Text<Three>, Digits>,
    }

    let ev: Ev = parso_xml::read(r#"<ev><c>123</c></ev>"#, "ev").unwrap();
    assert_eq!(ev.c.0, Digits(123));
    let e = parso_xml::read::<Ev>(r#"<ev><c><![CDATA[12X]]></c></ev>"#, "ev").unwrap_err();
    assert_eq!(e.span(), Some(18..18));
}
