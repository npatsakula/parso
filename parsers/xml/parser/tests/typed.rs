//! The typed reader: the same `ReadXml` over both sources (resident
//! walker, streaming driver), content parity with the DOM path, the
//! path-error pins — an error's `path()`, `library.book[0].pages`, and
//! its byte — and a reader written by hand.

use parso_xml::{Cdata, ElementHead, Error, ErrorKind, Event, EventSource, ReadXml, Typed, Xml};
use parso_test_support::Rng;
use std::io::Cursor;

/// An error's byte, message and path in one line, `byte 9: … (path: a.b[0])`, for
/// the tables below to find their words in whatever the kind.
fn placed(e: &Error) -> String {
    let path = if e.path().is_empty() { String::new() } else { format!(" (path: {})", e.path_text()) };
    format!("byte {}: {}{path}", e.offset().unwrap_or(0), e.message())
}

#[derive(Debug, Clone, PartialEq, ReadXml)]
struct Book {
    #[xml(attr)]
    id: u64,
    title: String,
    author: String,
    pages: u64,
    note: Cdata,
    #[parso(name = "abstract")]
    abstract_text: String,
}

#[derive(Debug, Clone, PartialEq, ReadXml)]
struct Library {
    book: Vec<Book>,
}

/// A library of `entries` books, and the books it holds.
fn doc(entries: usize) -> (String, Vec<Book>) {
    let mut out = String::from("<library>\n");
    let mut books = Vec::new();
    for i in 0..entries {
        let (author, pages) = (i % 7, 100 + i % 900);
        out.push_str(&format!(
            "  <book id=\"{i}\"><title>Title {i}: words</title>\
             <author>Author {author} and Co</author><pages>{pages}</pages>\
             <note><![CDATA[raw {i} & <b>]]></note>\
             <abstract>plain text {i} here</abstract></book>\n",
        ));
        books.push(Book {
            id: i as u64,
            title: format!("Title {i}: words"),
            author: format!("Author {author} and Co"),
            pages: pages as u64,
            note: Cdata(format!("raw {i} & <b>")),
            abstract_text: format!("plain text {i} here"),
        });
    }
    out.push_str("</library>\n");
    (out, books)
}

fn read_resident(xml: &Xml, doc: &str) -> Result<Library, Error> {
    Typed::new(xml.events(doc)).element::<Library>("library")
}

fn read_streaming(xml: &Xml, doc: &str) -> Result<Library, Error> {
    Typed::new(xml.events_reader(Cursor::new(doc.as_bytes())).with_window(256)).element::<Library>("library")
}

#[test]
fn both_sources_read_the_same_library() {
    let xml = Xml::new();
    let (doc, books) = doc(50);
    assert_eq!(read_resident(&xml, &doc).expect("resident reads").book, books);
    assert_eq!(read_streaming(&xml, &doc).expect("streaming reads").book, books);
}

#[test]
fn typed_reads_agree_with_the_dom() {
    let xml = Xml::new();
    let (doc, _) = doc(10);
    let lib = read_resident(&xml, &doc).expect("reads");
    let dom = xml.dom(&doc).expect("dom builds");
    let books: Vec<_> = dom
        .root
        .children
        .iter()
        .filter_map(|n| match n {
            parso_xml::Node::Element(e) => Some(e),
            parso_xml::Node::Text(_) => None,
        })
        .collect();
    assert_eq!(lib.book.len(), books.len());
    for (typed, el) in lib.book.iter().zip(&books) {
        let attr = el.attrs.iter().find(|a| a.name == "id").expect("id attr");
        assert_eq!(typed.id.to_string(), attr.value);
        let child = |name: &str| {
            el.children
                .iter()
                .find_map(|n| match n {
                    parso_xml::Node::Element(e) if e.name == name => Some(
                        e.children
                            .iter()
                            .map(|c| match c {
                                parso_xml::Node::Text(t) => t.to_string(),
                                _ => String::new(),
                            })
                            .collect::<String>(),
                    ),
                    _ => None,
                })
                .unwrap_or_default()
        };
        assert_eq!(typed.title, child("title"));
        assert_eq!(typed.pages.to_string(), child("pages"));
    }
}

#[test]
fn path_errors_carry_offsets_and_paths() {
    let xml = Xml::new();

    // A bad attribute: anchored at the element, path through the index.
    let bad = "<library><book id=\"x\"><title>t</title></book></library>";
    let err = read_resident(&xml, bad).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected u64, found `x`"), "{msg}");
    assert_eq!(err.path_text(), "library.book[0]", "{msg}");
    assert!(matches!(err.kind(), ErrorKind::Type { .. }), "{err:?}");
    assert_eq!(err.offset(), Some("<library>".len()));

    // A bad number body: the leaf's own path.
    let bad = "<library><book id=\"1\"><title>t</title><author>a</author>\
               <pages>xx</pages><note><![CDATA[n]]></note>\
               <abstract>a</abstract></book></library>";
    let err = read_streaming(&xml, bad).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected u64, found `xx`"), "{msg}");
    assert_eq!(err.path_text(), "library.book[0].pages", "{msg}");
}

/// A reader written by hand: an attribute required, a child read by
/// name, and a CDATA section pulled raw, each pull's outcome owned
/// before the next.
#[test]
fn a_reader_is_driven_by_hand() {
    #[derive(Debug, PartialEq)]
    struct Note {
        id: u64,
        title: String,
        text: String,
    }
    impl ReadXml for Note {
        type State = u64;
        fn head(h: &ElementHead<'_>) -> Result<u64, Error> {
            h.require("id")
        }
        fn body<S: EventSource>(cur: &mut Typed<S>, id: u64, closed: bool) -> Result<Note, Error> {
            let title = if closed { String::new() } else { cur.element::<String>("title")? };
            let text = match cur.next_raw_at()? {
                Some((Event::Cdata(t), _)) => Some(t.to_string()),
                _ => None,
            };
            let text = text.ok_or_else(|| cur.error_here(ErrorKind::Custom { message: "expected CDATA".into() }))?;
            Ok(Note { id, title, text })
        }
    }
    let read = |doc: &str| Typed::new(Xml::new().events(doc)).element::<Note>("note");
    let streamed = |doc: &str| Typed::new(Xml::new().events_reader(doc.as_bytes()).with_window(3)).element::<Note>("note");
    let doc = "<note id='3'><title>t</title><![CDATA[raw & <b>]]></note>";
    let want = Note { id: 3, title: "t".into(), text: "raw & <b>".into() };
    assert_eq!(read(doc).unwrap(), want);
    assert_eq!(streamed(doc).unwrap(), want);
    for (doc, says) in [
        ("<note><title>t</title><![CDATA[x]]></note>", "byte 0: missing field `@id`"),
        ("<note id='3'><title>t</title>x</note>", "byte 30: expected CDATA (path: note)"),
        ("<note id='3'><author>a</author></note>", "expected <title>, found <author> (path: note)"),
    ] {
        assert!(placed(&read(doc).unwrap_err()).contains(says), "{doc}: {}", placed(&read(doc).unwrap_err()));
        assert!(streamed(doc).is_err(), "{doc}");
    }
}

// ---------------------------------------------------------------------
// Rung 3: the span-preserving `Any` capture — mixed content, positions
// kept, parity with the DOM (the existing mixed-content model).

use parso_xml::Any;

#[test]
fn any_capture_matches_the_dom_and_keeps_offsets() {
    let xml = Xml::new();
    let doc = "<p>hello <b>bold <i>deep</i></b> world \
               <![CDATA[raw]]><!-- note --><b>tail</b></p>";
    let mut cur = Typed::new(xml.events(doc));
    let captured = cur.element::<Any>("p").expect("captures");
    let dom = xml.dom(doc).expect("dom builds");

    let children = match &captured {
        Any::Element { children, .. } => children,
        other => panic!("element capture, got {other:?}"),
    };
    // Offsets survive: the DOM's element carries the same `<` offset.
    match &captured {
        Any::Element { at, .. } => assert_eq!(*at, 0),
        _ => unreachable!(),
    }
    // hello / b / world / cdata / comment / b — six children.
    assert_eq!(children.len(), 6);
    assert!(matches!(&children[0], Any::Text { text, .. } if text == "hello "));
    assert!(matches!(&children[2], Any::Text { text, .. } if text == " world "));
    assert!(matches!(&children[3], Any::Cdata { text, .. } if text == "raw"));
    assert!(matches!(&children[4], Any::Comment { text, .. } if text == " note "));
    match &children[1] {
        Any::Element { name, children: inner, at } => {
            assert_eq!(name, "b");
            assert_eq!(*at, doc.find("<b>").expect("offset"));
            assert_eq!(inner.len(), 2); // "bold " and <i>
        }
        other => panic!("nested element, got {other:?}"),
    }
    // The DOM agrees on the shape (its own mixed model).
    // The DOM's root IS the document element.
    assert_eq!(dom.root.name, "p");
    assert_eq!(dom.root.children.len(), 5);
}

#[test]
fn any_reads_through_the_streaming_driver() {
    let xml = Xml::new();
    let doc = "<p>a <b>b</b> c</p>";
    let mut cur = Typed::new(
        xml.events_reader(Cursor::new(doc.as_bytes())).with_window(4),
    );
    let captured = cur.element::<Any>("p").expect("captures at 4-byte windows");
    assert!(matches!(
        captured,
        Any::Element { ref name, ref children, .. }
            if name == "p" && children.len() == 3
    ));
}

// A self-closing child is closed at once: left open, the capture would
// swallow the end tags after it and the reader fail further up.
#[test]
fn any_captures_a_self_closing_child() {
    #[derive(ReadXml, Debug)]
    struct Holder {
        f: Any,
        b: u64,
    }
    let xml = Xml::new();
    let doc = "<r><f>t<x/><y><z/></y></f><b>1</b></r>";
    let h = Typed::new(xml.events(doc)).element::<Holder>("r").unwrap();
    assert_eq!(h.b, 1);
    let Any::Element { children, .. } = h.f else { panic!("an element") };
    let names: Vec<_> = children
        .iter()
        .map(|c| match c {
            Any::Element { name, children, .. } => format!("{name}/{}", children.len()),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["Text { text: \"t\", at: 6 }", "x/0", "y/1"]);
}

// ---------------------------------------------------------------------
// Whitespace: what a typed read drops, and where its offsets point.

#[derive(Debug, PartialEq, parso_xml::ReadXml)]
struct Indented {
    name: String,
    items: Vec<String>,
}

#[test]
fn indentation_is_dropped_and_positions_point_past_it() {
    let xml = Xml::new();
    let doc = "<r>\n  <name> kept </name>\n  <items>a</items>\n  <items>b</items>\n</r>\n";
    let read = Typed::new(xml.events(doc)).element::<Indented>("r").unwrap();
    let want = Indented { name: " kept ".to_string(), items: vec!["a".to_string(), "b".to_string()] };
    assert_eq!(read, want);
    let streamed = Typed::new(xml.events_reader(doc.as_bytes())).element::<Indented>("r").unwrap();
    assert_eq!(streamed, want);

    // Indentation around a verbatim block isn't part of it.
    let cdata = "<a>\n  <![CDATA[x]]>\n</a>";
    let read = Typed::new(xml.events(cdata)).element::<parso_xml::Cdata>("a").unwrap();
    assert_eq!(read.0, "x");

    // An error names the element, not the whitespace before it, on both walks.
    // A child no field names is passed over, so the wrong element is one where
    // text was wanted.
    let doc = "<r>\n     <name>\n   <wrong/></name></r>";
    let at = doc.find("<wrong").unwrap().to_string();
    let e = Typed::new(xml.events(doc)).element::<Indented>("r").unwrap_err().to_string();
    assert!(e.contains(&at), "{e}");
    let e = Typed::new(xml.events_reader(doc.as_bytes()))
        .element::<Indented>("r")
        .unwrap_err()
        .to_string();
    assert!(e.contains(&at), "{e}");

    // A run with a reference was written on purpose.
    let text = |doc: &'static str| {
        Typed::new(xml.events(doc)).element::<String>("a").unwrap()
    };
    assert_eq!(text("<a>  &#32;</a>"), "   ");
    assert_eq!(text("<a>&#32;  </a>"), "   ");
}

/// `Any` is the exact capture: blank text is content in mixed content, as in the DOM.
#[test]
fn any_keeps_blank_text() {
    let xml = Xml::new();
    let doc = "<p><b>x</b> <i>y</i></p>";
    let captured = Typed::new(xml.events(doc)).element::<Any>("p").unwrap();
    let Any::Element { children, .. } = &captured else { panic!("{captured:?}") };
    assert_eq!(children.len(), 3);
    assert!(matches!(&children[1], Any::Text { text, at } if text == " " && *at == 11));
    assert_eq!(xml.dom(doc).unwrap().root.children.len(), 3);
}

/// A child nobody wants: `skip` agrees with capturing it, on both walks.
#[test]
fn skip_passes_over_an_element() {
    #[derive(Debug, PartialEq)]
    struct Skipped;
    impl parso_xml::ReadXml for Skipped {
        type State = ();
        fn head(_: &parso_xml::ElementHead<'_>) -> Result<(), parso_xml::Error> {
            Ok(())
        }
        fn body<S: parso_xml::EventSource>(
            cur: &mut Typed<S>,
            _: (),
            closed: bool,
        ) -> Result<Skipped, parso_xml::Error> {
            if !closed {
                cur.skip()?;
            }
            Ok(Skipped)
        }
    }
    #[derive(Debug, PartialEq, parso_xml::ReadXml)]
    struct Doc {
        a: Skipped,
        b: Skipped,
        c: String,
    }
    let xml = Xml::new();
    let doc = "<r>\n <a>x<a/><a><!-- c -->y &amp; z</a><![CDATA[</a>]]></a>\n <b/>\n <c>kept</c>\n</r>";
    let want = Doc { a: Skipped, b: Skipped, c: "kept".to_string() };
    assert_eq!(Typed::new(xml.events(doc)).element::<Doc>("r").unwrap(), want);
    assert_eq!(Typed::new(xml.events_reader(doc.as_bytes())).element::<Doc>("r").unwrap(), want);
    // A skip doesn't relax the walk: a mismatched end tag inside still fails.
    assert!(Typed::new(xml.events("<r><a><b></a></b></a><b/><c>x</c></r>")).element::<Doc>("r").is_err());
}

// ---------------------------------------------------------------------
// Children by name: any order, some missing, some unasked for, text with
// attributes, one of several elements as an enum.

#[derive(Debug, PartialEq, ReadXml)]
struct Shelf {
    #[xml(attr)]
    id: u32,
    #[xml(attr)]
    label: Option<String>,
    title: String,
    note: Option<String>,
    #[parso(name = "book")]
    books: Vec<Entry>,
    marks: Vec<Mark>,
}

#[derive(Debug, Clone, PartialEq, ReadXml)]
struct Entry {
    #[xml(attr)]
    n: u32,
    #[xml(attr)]
    lang: Option<String>,
    #[xml(text)]
    text: String,
}

#[derive(Debug, Clone, PartialEq, ReadXml)]
enum Mark {
    Star(u32),
    #[parso(name = "flag")]
    Flagged(Entry),
    Empty,
    DogEar(String),
}

fn shelf(doc: &str) -> Result<Shelf, parso_xml::Error> {
    Typed::new(Xml::new().events(doc)).element::<Shelf>("shelf")
}

#[test]
fn children_are_read_by_name() {
    let doc = "<shelf label='top' id='7'>
        <star>3</star>
        <!-- a comment between -->
        <book n='1'>one</book>
        <unasked a='b'><deep>x</deep><deep/></unasked>
        <dogEar/>
        <title>T</title>
        <book lang='la' n='2'>t<![CDATA[w<o]]> &amp; 2<!-- inside --></book>
        <flag n='9'>f</flag>
        <unasked/>
        <empty></empty>
        <empty/>
    </shelf>";
    let entry = |n, lang: Option<&str>, text: &str| Entry { n, lang: lang.map(str::to_string), text: text.to_string() };
    let want = Shelf {
        id: 7,
        label: Some("top".to_string()),
        title: "T".to_string(),
        note: None,
        books: vec![entry(1, None, "one"), entry(2, Some("la"), "tw<o & 2")],
        marks: vec![Mark::Star(3), Mark::DogEar(String::new()), Mark::Flagged(entry(9, None, "f")), Mark::Empty, Mark::Empty],
    };
    assert_eq!(shelf(doc).unwrap(), want);
    let xml = Xml::new();
    for window in [1, 7, 64, 4096] {
        let streamed = Typed::new(xml.events_reader(doc.as_bytes()).with_window(window)).element::<Shelf>("shelf");
        assert_eq!(streamed.unwrap(), want, "window {window}");
    }
    // An enum reads whichever of its elements stands there, whatever the caller calls it.
    let mark = |doc: &'static str| Typed::new(xml.events(doc)).element::<Mark>("mark");
    assert_eq!(mark("<star>5</star>").unwrap(), Mark::Star(5));
    assert_eq!(mark("<empty/>").unwrap(), Mark::Empty);
    assert!(mark("<mark/>").unwrap_err().to_string().contains("expected <mark>, found <mark>"));
    assert_eq!(parso_xml::__private::tag_of::<Mark>("dogEar", "anything"), Some("dogEar"));
    assert_eq!(parso_xml::__private::tag_of::<Mark>("DogEar", "anything"), None);
    assert_eq!(parso_xml::__private::tag_of::<Entry>("book", "book"), Some("book"));
    assert_eq!(parso_xml::__private::tag_of::<Entry>("entry", "book"), None);
}

/// What a derived reader refuses, with where and under which path.
#[test]
fn what_a_reader_by_name_refuses() {
    let cases: &[(&str, &str, &str)] = &[
        ("<shelf id='1'><note>n</note></shelf>", "byte 0: missing field `<title>` (path: shelf)", "a required child"),
        ("<shelf id='1'/>", "byte 0: missing field `<title>` (path: shelf)", "an empty element"),
        ("<shelf><title>t</title></shelf>", "byte 0: missing field `@id` (path: shelf)", "a required attribute"),
        ("<shelf id='1'><title>t</title><title>u</title></shelf>", "byte 30: element `title` given twice (path: shelf)", "a child twice"),
        ("<shelf id='1'><note>a</note><title>t</title><note>b</note></shelf>", "byte 44: element `note` given twice (path: shelf)", "an optional child twice"),
        ("<shelf id='1'>loose<title>t</title></shelf>", "byte 14: expected an element or the end tag, found text (path: shelf)", "text with nowhere to go"),
        ("<shelf id='1'><![CDATA[x]]><title>t</title></shelf>", "byte 14: expected an element or the end tag, found CDATA (path: shelf)", "CDATA with nowhere to go"),
        ("<shelf id='1'><title>t</title><book n='x'>b</book></shelf>", "byte 30: expected u32, found `x` (path: shelf.book[0])", "a child's attribute"),
        ("<shelf id='1'><book n='1'>a</book><title>t</title><book>b</book></shelf>", "byte 50: missing field `@n` (path: shelf.book[1])", "the second of many"),
        ("<shelf id='1'><flag n='-'>b</flag></shelf>", "byte 14: expected u32, found `-` (path: shelf.flag[0])", "a variant's attribute"),
        ("<shelf id='1'><title>t</title><empty><q/></empty></shelf>", "byte 37: expected an empty <empty>, found one with a child (path: shelf.empty[0])", "a unit variant with a child"),
        ("<shelf id='1'><title>a<b/></title></shelf>", "byte 22: expected text, found StartTag { name: \"b\", attrs: [], self_closing: true } (path: shelf.title)", "an element where text was wanted"),
        ("<shelf id='1'><title>t</title><star>x</star></shelf>", "byte 36: expected u32, found `x` (path: shelf.star[0])", "a variant's text"),
        ("<shelf id='1'><title>t</title>", "byte 30: the input ends inside element `shelf`", "the end, which is the walk's to refuse"),
    ];
    for (doc, needle, why) in cases {
        match shelf(doc) {
            Ok(read) => panic!("{why}: read {read:?}"),
            Err(e) => assert!(placed(&e).contains(needle), "{why}: {e}"),
        }
        // The streaming driver refuses what the resident one does.
        let streamed = Typed::new(Xml::new().events_reader(doc.as_bytes()).with_window(5)).element::<Shelf>("shelf");
        assert!(streamed.is_err(), "{why}");
    }
    // A child no field names is passed over wherever it stands, in an element read for
    // its text as well.
    let read = shelf("<shelf id='1'><title>t</title><book n='1'>a<b>not text</b>c</book></shelf>").unwrap();
    assert_eq!(read.books[0].text, "ac");
}

/// Documents written by a generator that knows what they hold: the children of a
/// shelf in a shuffled order, the optional ones there or not, unasked ones and
/// comments among them, text cut into runs, CDATA and references.
#[test]
fn generated_shelves_read_as_what_was_written() {
    // Text as a document writes it and as it reads: runs, CDATA, references, a comment.
    fn text(r: &mut Rng) -> (String, String) {
        let (mut wrote, mut reads) = (String::new(), String::new());
        for _ in 0..1 + r.below_usize(4) {
            let word = ["a", "bc", "d e", "x-y", "9"][r.below_usize(5)];
            match r.below_usize(5) {
                0 => {
                    wrote.push_str(&format!("<![CDATA[{word}<&]]>"));
                    reads.push_str(&format!("{word}<&"));
                }
                1 => {
                    wrote.push_str(&format!("{word}&lt;&#65;"));
                    reads.push_str(&format!("{word}<A"));
                }
                2 => {
                    wrote.push_str(&format!("{word}<!-- c -->"));
                    reads.push_str(word);
                }
                _ => {
                    wrote.push_str(word);
                    reads.push_str(word);
                }
            }
        }
        (wrote, reads)
    }
    fn entry(r: &mut Rng, tag: &str) -> (String, Entry) {
        let n = r.below_usize(1000) as u32;
        let lang = (r.below_usize(2) == 0).then(|| ["en", "la"][r.below_usize(2)].to_string());
        let (wrote, reads) = text(r);
        let attrs = match (&lang, r.below_usize(2)) {
            (Some(l), 0) => format!(" lang=\"{l}\" n='{n}'"),
            (Some(l), _) => format!(" n=\"{n}\" lang='{l}' other=\"x\""),
            (None, _) => format!(" n='{n}'"),
        };
        (format!("<{tag}{attrs}>{wrote}</{tag}>"), Entry { n, lang, text: reads })
    }
    enum Piece {
        Title(String),
        Note(String),
        Book(Entry),
        Mark(Mark),
        Nothing,
    }
    let xml = Xml::new();
    let mut r = Rng(0x5eed);
    let (mut optional, mut unasked, mut total) = (0, 0, 0);
    for case in 0..3_000 {
        let mut pieces: Vec<(String, Piece)> = Vec::new();
        let (w, t) = text(&mut r);
        pieces.push((format!("<title>{w}</title>"), Piece::Title(t)));
        if r.below_usize(2) == 0 {
            let (w, t) = text(&mut r);
            pieces.push((format!("<note>{w}</note>"), Piece::Note(t)));
            optional += 1;
        }
        for _ in 0..r.below_usize(4) {
            let (w, e) = entry(&mut r, "book");
            pieces.push((w, Piece::Book(e)));
        }
        for _ in 0..r.below_usize(4) {
            let piece = match r.below_usize(4) {
                0 => {
                    let n = r.below_usize(100) as u32;
                    (format!("<star>{n}</star>"), Mark::Star(n))
                }
                1 => {
                    let (w, e) = entry(&mut r, "flag");
                    (w, Mark::Flagged(e))
                }
                2 => (["<empty/>", "<empty></empty>", "<empty> <!-- c --> </empty>"][r.below_usize(3)].to_string(), Mark::Empty),
                _ => {
                    let (w, t) = text(&mut r);
                    (format!("<dogEar>{w}</dogEar>"), Mark::DogEar(t))
                }
            };
            pieces.push((piece.0, Piece::Mark(piece.1)));
        }
        for _ in 0..r.below_usize(3) {
            let w = ["<x/>", "<x a='1'><title>not ours</title><book n='0'>nor this</book></x>", "<!-- c -->", "<?pi d?>", "<books><book n='1'>z</book></books>"][r.below_usize(5)];
            pieces.push((w.to_string(), Piece::Nothing));
            unasked += 1;
        }
        // Fisher–Yates: the order the document has is the order `Vec`s must come back in.
        for i in (1..pieces.len()).rev() {
            pieces.swap(i, r.below_usize(i + 1));
        }
        let id = r.below_usize(50) as u32;
        let label = (r.below_usize(2) == 0).then(|| "l b".to_string());
        let mut want = Shelf { id, label: label.clone(), title: String::new(), note: None, books: Vec::new(), marks: Vec::new() };
        let mut doc = match &label {
            Some(l) => format!("<shelf id='{id}' label=\"{l}\">"),
            None => format!("<shelf id=\"{id}\">"),
        };
        for (wrote, piece) in pieces {
            doc.push_str(["", "\n  ", " "][r.below_usize(3)]);
            doc.push_str(&wrote);
            match piece {
                Piece::Title(t) => want.title = t,
                Piece::Note(t) => want.note = Some(t),
                Piece::Book(e) => want.books.push(e),
                Piece::Mark(m) => want.marks.push(m),
                Piece::Nothing => {}
            }
        }
        doc.push_str(["", "\n"][r.below_usize(2)]);
        doc.push_str("</shelf>");
        assert_eq!(shelf(&doc).unwrap_or_else(|e| panic!("case {case}: {e}\n{doc}")), want, "case {case}\n{doc}");
        if case % 10 == 0 {
            let window = [1, 3, 16, 256][r.below_usize(4)];
            let streamed = Typed::new(xml.events_reader(doc.as_bytes()).with_window(window)).element::<Shelf>("shelf");
            assert_eq!(streamed.unwrap(), want, "case {case}, window {window}\n{doc}");
        }
        total += want.books.len() + want.marks.len();
    }
    // The generator did reach what it is for.
    assert!(optional > 1_000 && unasked > 2_000 && total > 6_000, "{optional} {unasked} {total}");
}

// ---------------------------------------------------------------------
// Strict: a child or an attribute no field reads is an error. And a type
// that holds itself in a `Box`.

#[derive(Debug, PartialEq, ReadXml)]
#[parso(deny_unknown)]
struct StrictShelf {
    #[xml(attr)]
    id: u32,
    #[xml(attr)]
    #[parso(name = "xml:lang")]
    lang: Option<String>,
    title: String,
    #[parso(name = "book")]
    books: Vec<Entry>,
    marks: Vec<Mark>,
    inner: Option<Box<StrictShelf>>,
}

/// The same fields, read as every derived struct is unless it says otherwise.
#[derive(Debug, PartialEq, ReadXml)]
struct LaxShelf {
    #[xml(attr)]
    id: u32,
    #[xml(attr)]
    #[parso(name = "xml:lang")]
    lang: Option<String>,
    title: String,
    #[parso(name = "book")]
    books: Vec<Entry>,
    marks: Vec<Mark>,
    inner: Option<Box<LaxShelf>>,
}

fn as_strict(lax: LaxShelf) -> StrictShelf {
    StrictShelf {
        id: lax.id,
        lang: lax.lang,
        title: lax.title,
        books: lax.books,
        marks: lax.marks,
        inner: lax.inner.map(|b| Box::new(as_strict(*b))),
    }
}

fn both(doc: &str) -> (Result<StrictShelf, Error>, Result<LaxShelf, Error>) {
    let xml = Xml::new();
    (Typed::new(xml.events(doc)).element("shelf"), Typed::new(xml.events(doc)).element("shelf"))
}

#[test]
fn a_strict_reader_names_what_it_wasnt_asked_for() {
    // What a strict reader takes: its fields in any order, comments, processing
    // instructions, a namespace declared, and itself inside itself.
    let doc = "<shelf xmlns='urn:s' xmlns:x='urn:x' xml:lang='la' id='1'>
        <book n='1'>a</book><!-- c --><?pi d?>
        <inner id='2'><title>in</title><inner id='3'><title>deep</title><star>4</star></inner></inner>
        <title>t</title>
    </shelf>";
    let (strict, lax) = both(doc);
    let strict = strict.unwrap();
    assert_eq!(strict, as_strict(lax.unwrap()));
    assert_eq!(strict.lang.as_deref(), Some("la"));
    let deep = strict.inner.as_ref().unwrap().inner.as_ref().unwrap();
    assert_eq!((deep.id, deep.title.as_str(), &deep.marks[..], deep.inner.is_none()), (3, "deep", &[Mark::Star(4)][..], true));
    // A boxed type reads under the names its own does.
    assert_eq!(parso_xml::__private::tag_of::<Box<Mark>>("dogEar", "anything"), Some("dogEar"));
    assert_eq!(parso_xml::__private::tag_of::<Box<Entry>>("book", "book"), Some("book"));

    // What it refuses, each read by the lax twin.
    let cases: &[(&str, &str, &str)] = &[
        ("<shelf id='1'><title>t</title><x/></shelf>", "byte 30: unknown element `x` (path: shelf)", "an unasked child"),
        ("<shelf id='1'><x><title>not ours</title></x><title>t</title></shelf>", "byte 14: unknown element `x` (path: shelf)", "an unasked child with children"),
        ("<shelf id='1'><title>t</title><Book n='1'>a</Book></shelf>", "byte 30: unknown element `Book` (path: shelf)", "a name in another case"),
        ("<shelf id='1' label='l'><title>t</title></shelf>", "byte 14: unknown attribute `label` (path: shelf)", "an unasked attribute"),
        ("<shelf id='1' lang='la'><title>t</title></shelf>", "byte 14: unknown attribute `lang` (path: shelf)", "the field's name where its tag is another"),
        ("<shelf id='1' xmlnsx='u'><title>t</title></shelf>", "byte 14: unknown attribute `xmlnsx` (path: shelf)", "a name that only starts like a declaration"),
        ("<shelf id='1'><title>t</title><inner id='2' q='1'><title>u</title></inner></shelf>", "byte 44: unknown attribute `q` (path: shelf.inner)", "an unasked attribute inside"),
        ("<shelf id='1'><title>t</title><inner id='2'><title>u</title><y/></inner></shelf>", "byte 60: unknown element `y` (path: shelf.inner)", "an unasked child inside"),
    ];
    for (doc, needle, why) in cases {
        let (strict, lax) = both(doc);
        assert!(lax.is_ok(), "{why}: {lax:?}");
        match strict {
            Ok(read) => panic!("{why}: read {read:?}"),
            Err(e) => assert!(placed(&e).contains(needle), "{why}: {e}"),
        }
        let streamed = Typed::new(Xml::new().events_reader(doc.as_bytes()).with_window(5)).element::<StrictShelf>("shelf");
        assert!(placed(&streamed.unwrap_err()).contains(needle), "{why}, streamed");
    }
    // Strictness is the struct's own: `Entry` isn't strict, so what it passes over
    // inside a strict shelf it still passes over.
    let (strict, _) = both("<shelf id='1'><title>t</title><book n='1' extra='e'>a<b/>c</book></shelf>");
    assert_eq!(strict.unwrap().books[0].text, "ac");
}

/// Generated shelves, some with a child or an attribute nobody asked for: the strict
/// reader reads exactly the ones without, as the lax one reads them, and refuses the
/// rest by the name of the first unasked thing.
#[test]
fn strict_is_lax_where_nothing_is_unasked() {
    let xml = Xml::new();
    let mut r = Rng(0x5eed_517c);
    let (mut clean, mut refused) = (0, 0);
    for case in 0..4_000 {
        // What stands in the document, outermost first: the first unasked thing a
        // reader in document order meets is the one the error names.
        let mut first_unasked: Option<String> = None;
        let mut doc = String::new();
        let depth = 1 + r.below_usize(3);
        let mut tails = Vec::new();
        for level in 0..depth {
            let tag = if level == 0 { "shelf" } else { "inner" };
            doc.push_str(&format!("<{tag} id='{level}'"));
            if r.below_usize(8) == 0 {
                let a = ["label", "Id", "xmllang"][r.below_usize(3)];
                doc.push_str(&format!(" {a}='v'"));
                first_unasked.get_or_insert(format!("unknown attribute `{a}`"));
            }
            if r.below_usize(4) == 0 {
                doc.push_str(" xmlns:p='urn:p'");
            }
            doc.push('>');
            let mut pieces = vec!["<title>t</title>".to_string()];
            for _ in 0..r.below_usize(3) {
                pieces.push(["<book n='1'>b</book>", "<star>2</star>", "<empty/>", "<!-- c -->"][r.below_usize(4)].to_string());
            }
            let mut after = Vec::new();
            for piece in pieces {
                if r.below_usize(2) == 0 { doc.push_str(&piece) } else { after.push(piece) }
                if r.below_usize(12) == 0 {
                    let x = ["x", "titles", "shelf"][r.below_usize(3)];
                    doc.push_str(&format!("<{x}><title>not ours</title></{x}>"));
                    first_unasked.get_or_insert(format!("unknown element `{x}`"));
                }
            }
            tails.push((tag, after));
        }
        // Closing from the innermost: what follows an `inner` is read after everything
        // in it, so an unasked thing there is named only if nothing before it was.
        let mut late: Option<String> = None;
        for (tag, after) in tails.into_iter().rev() {
            for piece in after {
                doc.push_str(&piece);
                if r.below_usize(12) == 0 {
                    doc.push_str("<late/>");
                    late.get_or_insert("unknown element `late`".to_string());
                }
            }
            doc.push_str(&format!("</{tag}>"));
        }
        let want = first_unasked.or(late);
        let lax = Typed::new(xml.events(&doc)).element::<LaxShelf>("shelf").unwrap_or_else(|e| panic!("case {case}: {e}\n{doc}"));
        let strict = Typed::new(xml.events(&doc)).element::<StrictShelf>("shelf");
        match (strict, want) {
            (Ok(read), None) => {
                assert_eq!(read, as_strict(lax), "case {case}\n{doc}");
                clean += 1;
            }
            (Err(e), Some(named)) => {
                assert!(e.to_string().contains(&named), "case {case}: {e}, wanted {named}\n{doc}");
                refused += 1;
            }
            (got, want) => panic!("case {case}: {got:?} where {want:?} was wanted\n{doc}"),
        }
    }
    assert!(clean > 1_000 && refused > 1_000, "{clean} {refused}");
}

/// A number's text is trimmed of XML's whitespace, and a boolean is
/// `true`, `false`, `1` or `0`, as XML Schema spells them, in an
/// element's text and in an attribute; they were refused.
#[test]
fn numbers_and_booleans_read_as_xml_schema_spells_them() {
    assert_eq!(parso_xml::read::<u32>("<n>\n  5\t</n>", "n").unwrap(), 5);
    assert_eq!(parso_xml::read::<f64>("<n> 1.5 </n>", "n").unwrap(), 1.5);
    assert!(parso_xml::read::<bool>("<b>1</b>", "b").unwrap());
    assert!(!parso_xml::read::<bool>("<b> 0 </b>", "b").unwrap());
    assert!(parso_xml::read::<bool>("<b>true</b>", "b").unwrap());
    assert!(parso_xml::read::<bool>("<b>yes</b>", "b").is_err());
    assert!(parso_xml::read::<u32>("<n>5 5</n>", "n").is_err());

    #[derive(Debug, PartialEq, ReadXml)]
    struct Item {
        #[xml(attr)]
        id: u32,
        #[xml(attr)]
        on: bool,
    }
    assert_eq!(parso_xml::read::<Item>("<item id=' 7 ' on='1'/>", "item").unwrap(), Item { id: 7, on: true });
}

#[test]
fn elements_nest_as_deep_as_the_limits_say() {
    use parso_xml::{read_with, Limits};
    let nested = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    assert!(read_with::<Any>(&nested(5), "a", Limits::depth(5)).is_ok());
    let e = read_with::<Any>(&nested(6), "a", Limits::depth(5)).unwrap_err();
    assert!(matches!(e.kind(), parso_xml::ErrorKind::Limit { what: "nesting", limit: 5 }), "{e}");
    assert!(parso_xml::read::<Any>(&nested(128), "a").is_ok());
    assert!(parso_xml::read::<Any>(&nested(129), "a").is_err());
}

/// A type may be named `S`, the name the derive gave its source.
#[test]
fn a_type_named_s_derives() {
    #[derive(ReadXml, Debug, PartialEq)]
    struct S {
        #[xml(attr)]
        a: u32,
    }
    assert_eq!(parso_xml::read::<S>("<S a='1'/>", "S").unwrap(), S { a: 1 });
}

/// What follows the document element is read too: anything but blank text,
/// comments and processing instructions is refused, as `dom` refuses it.
#[test]
fn what_follows_the_root_is_read() {
    let each = |doc: &str| parso_xml::each::<u8>(&doc.replacen('1', "<b>1</b>", 1), &["a"], "b", |_| Ok(())).map_err(|e| e.to_string());
    for doc in ["<a>1</a><b/>", "<a>1</a>junk", "<a>1</a><", "<a>1</a>\u{0}"] {
        assert!(parso_xml::dom(doc).is_err(), "{doc:?}");
        assert!(parso_xml::read::<u8>(doc, "a").is_err(), "{doc:?}");
        assert!(parso_xml::read_with::<u8>(doc, "a", parso_xml::Limits::DEFAULT).is_err(), "{doc:?}");
        assert!(each(doc).is_err(), "{doc:?}");
    }
    for doc in ["<a>1</a>", "<a>1</a><!--c-->\n", "<a>1</a> <?pi x?>\n"] {
        assert_eq!(parso_xml::read::<u8>(doc, "a").unwrap(), 1, "{doc:?}");
        assert_eq!(each(doc), Ok(1), "{doc:?}");
    }
}

#[test]
fn regression_comments_pis_cdata_and_generic_xml_derive() {
    // Text/elements skip comments and PIs and accept CDATA.
    let doc = "<a><!--c--><?pi x?><![CDATA[42]]></a>";
    assert_eq!(parso_xml::read::<u32>(doc, "a").unwrap(), 42);

    let list_doc = "<r><!--c--><i>1</i><?pi y?><i>2</i></r>";
    assert_eq!(parso_xml::each::<u32>(list_doc, &["r"], "i", |_| Ok(())).unwrap(), 2);

    #[derive(Debug, PartialEq, ReadXml, parso_xml::WriteXml)]
    struct Boxed<T> {
        #[xml(attr)]
        k: u32,
        inner: T,
    }
    let b = Boxed { k: 3, inner: 7u32 };
    let mut out = String::new();
    parso_xml::write_into(&b, "b", &mut out).unwrap();
    assert_eq!(parso_xml::read::<Boxed<u32>>(&out, "b").unwrap(), b);

    #[derive(Debug, PartialEq, ReadXml, parso_xml::WriteXml)]
    enum Choice<T> {
        Item(T),
        Empty,
    }
    let c = Choice::Item(9u32);
    out.clear();
    parso_xml::write_into(&c, "item", &mut out).unwrap();
    assert_eq!(parso_xml::read::<Choice<u32>>(&out, "item").unwrap(), c);
}

#[test]
fn regression_scalar_trailing_comment_and_cdata() {
    assert_eq!(parso_xml::read::<u32>("<n>1<!-- trailing --></n>", "n").unwrap(), 1);
    assert_eq!(parso_xml::read::<u32>("<n>1<![CDATA[2]]></n>", "n").unwrap(), 12);
}
