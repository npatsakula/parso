//! The typed experiment's acceptance bar (docs/typed.md rung 2): the
//! same `ReadXml` over BOTH sources (resident walker, streaming
//! driver), content parity with the DOM path, and the path-error
//! pins — `at byte N (path: library.book[0].pages)`.

use parso_xml::{ElementHead, Error, Event, EventSource, ReadXml, Typed, Xml};
use std::io::Cursor;

#[derive(Debug, Clone, PartialEq)]
struct Book {
    id: u64,
    title: String,
    author: String,
    pages: u64,
    note: String,
    abstract_text: String,
}

impl ReadXml for Book {
    type State = u64;
    fn head(h: &ElementHead<'_>) -> Result<u64, Error> {
        h.require("id")
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        id: u64,
        closed: bool,
    ) -> Result<Book, Error> {
        if closed {
            return Err(cur.error_here("expected a book's children"));
        }
        let title = cur.element::<String>("title")?;
        let author = cur.element::<String>("author")?;
        let pages = cur.element::<u64>("pages")?;
        // The note is CDATA — the raw-pull escape hatch, owned
        // extraction per pull (the lending discipline: nothing
        // borrowed crosses a pull).
        // The lending discipline: each pull's outcome becomes owned
        // before the next (errors included — the message is built
        // while the event lives, the reporting after).
        loop {
            let step: Result<bool, String> =
                match cur.next_raw_at()? {
                    Some((Event::StartTag { name, .. }, _)) => {
                        Ok(name == "note")
                    }
                    Some((other, _)) => Err(format!(
                        "expected <note>, found {other:?}"
                    )),
                    None => Err("expected <note>".to_string()),
                };
            match step {
                Ok(true) => break,
                Ok(false) => {}
                Err(msg) => return Err(cur.error_here(msg)),
            }
        }
        let note = match cur.next_raw_at()? {
            Some((Event::Cdata(t), _)) => t.to_string(),
            Some((other, _)) => {
                format!("__err__: expected CDATA, found {other:?}")
            }
            None => "__err__: expected CDATA".to_string(),
        };
        if let Some(msg) = note.strip_prefix("__err__: ") {
            return Err(cur.error_here(msg));
        }
        let closed: Result<(), String> = match cur.next_raw_at()? {
            Some((Event::EndTag { .. }, _)) => Ok(()),
            Some((other, _)) => {
                Err(format!("expected </note>, found {other:?}"))
            }
            None => Err("expected </note>".to_string()),
        };
        if let Err(msg) = closed {
            return Err(cur.error_here(msg));
        }
        let abstract_text = cur.element::<String>("abstract")?;
        Ok(Book { id, title, author, pages, note, abstract_text })
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Library {
    books: Vec<Book>,
}

impl ReadXml for Library {
    type State = ();
    fn head(_: &ElementHead<'_>) -> Result<(), Error> {
        Ok(())
    }
    fn body<S: EventSource>(
        cur: &mut Typed<S>,
        (): (),
        closed: bool,
    ) -> Result<Library, Error> {
        if closed {
            return Err(cur.error_here("expected the library's children"));
        }
        Ok(Library { books: cur.elements::<Book>("book")? })
    }
}

fn doc(entries: usize) -> String {
    let mut out = String::from("<library>\n");
    for i in 0..entries {
        out.push_str(&format!(
            "  <book id=\"{i}\"><title>Title {i}: words</title>\
             <author>Author {} and Co</author><pages>{}</pages>\
             <note><![CDATA[raw {i} & <b>]]></note>\
             <abstract>plain text {i} here</abstract></book>\n",
            i % 7,
            100 + i % 900,
        ));
    }
    out.push_str("</library>\n");
    out
}

fn read_resident(xml: &Xml, doc: &str) -> Result<Library, Error> {
    let mut cur = Typed::new(xml.events(doc));
    let lib = cur.element::<Library>("library")?;
    Ok(lib)
}

fn read_streaming(xml: &Xml, doc: &str) -> Result<Library, Error> {
    let mut cur = Typed::new(
        xml.events_reader(Cursor::new(doc.as_bytes())).with_window(256),
    );
    let lib = cur.element::<Library>("library")?;
    Ok(lib)
}

#[test]
fn both_sources_read_the_same_library() {
    let xml = Xml::new().unwrap();
    let doc = doc(50);
    let a = read_resident(&xml, &doc).expect("resident reads");
    let b = read_streaming(&xml, &doc).expect("streaming reads");
    assert_eq!(a, b);
    assert_eq!(a.books.len(), 50);
    assert_eq!(a.books[7].id, 7);
    assert_eq!(a.books[7].pages, 107);
    assert_eq!(a.books[7].note, "raw 7 & <b>");
    assert_eq!(a.books[7].title, "Title 7: words");
}

#[test]
fn typed_reads_agree_with_the_dom() {
    let xml = Xml::new().unwrap();
    let doc = doc(10);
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
    assert_eq!(lib.books.len(), books.len());
    for (typed, el) in lib.books.iter().zip(&books) {
        let attr = el
            .attrs
            .iter()
            .find(|a| a.name == "id")
            .expect("id attr");
        assert_eq!(typed.id.to_string(), attr.value);
        let child = |name: &str| {
            el.children
                .iter()
                .find_map(|n| match n {
                    parso_xml::Node::Element(e) if e.name == name => {
                        Some(e.children.iter().map(|c| match c {
                            parso_xml::Node::Text(t) => t.to_string(),
                            _ => String::new(),
                        }).collect::<String>())
                    }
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
    let xml = Xml::new().unwrap();

    // A bad attribute: anchored at the element, path through the index.
    let bad = "<library><book id=\"x\"><title>t</title></book></library>";
    let err = read_resident(&xml, bad).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("invalid value `x`"), "{msg}");
    assert!(msg.contains("(path: library.book[0])"), "{msg}");
    assert_eq!(err.offset(), Some("<library>".len()));

    // A bad number body: the leaf's own path.
    let bad = "<library><book id=\"1\"><title>t</title><author>a</author>\
               <pages>xx</pages><note><![CDATA[n]]></note>\
               <abstract>a</abstract></book></library>";
    let err = read_streaming(&xml, bad).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("invalid value `xx`"), "{msg}");
    assert!(msg.contains("(path: library.book[0].pages)"), "{msg}");

    // Wrong order: the next element names what it found.
    let bad = "<library><book id=\"1\"><author>a</author></book></library>";
    let err = read_resident(&xml, bad).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected <title>, found <author>"), "{msg}");
    assert!(msg.contains("(path: library.book[0])"), "{msg}");
}

// ---------------------------------------------------------------------
// The derive (rung 4): same reads, generated — the parity gate.

use parso_xml::Cdata;

#[derive(Debug, Clone, PartialEq, ReadXml)]
struct DerivedBook {
    #[attr]
    id: u64,
    title: String,
    author: String,
    pages: u64,
    note: Cdata,
    #[tag = "abstract"]
    abstract_text: String,
}

#[derive(Debug, Clone, PartialEq, ReadXml)]
struct DerivedLibrary {
    book: Vec<DerivedBook>,
}

#[test]
fn derive_matches_the_hand_written_reader() {
    let xml = Xml::new().unwrap();
    let doc = doc(50);
    let hand = read_resident(&xml, &doc).expect("hand reads");
    let derived_resident = {
        let mut cur = Typed::new(xml.events(&doc));
        cur.element::<DerivedLibrary>("library").expect("derive reads")
    };
    let derived_streaming = {
        let mut cur = Typed::new(
            xml.events_reader(Cursor::new(doc.as_bytes())).with_window(300),
        );
        cur.element::<DerivedLibrary>("library").expect("derive streams")
    };
    assert_eq!(derived_resident, derived_streaming);
    assert_eq!(derived_resident.book.len(), hand.books.len());
    for (d, h) in derived_resident.book.iter().zip(&hand.books) {
        assert_eq!(d.id, h.id);
        assert_eq!(d.title, h.title);
        assert_eq!(d.pages, h.pages);
        assert_eq!(d.note.0, h.note);
        assert_eq!(d.abstract_text, h.abstract_text);
    }
}

#[test]
fn derive_path_errors_match_hand_errors() {
    let xml = Xml::new().unwrap();
    let bad = "<library><book id=\"x\"><title>t</title></book></library>";
    let mut cur = Typed::new(xml.events(bad));
    let err = cur
        .element::<DerivedLibrary>("library")
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("invalid value `x`"), "{msg}");
    assert!(msg.contains("(path: library.book[0])"), "{msg}");
}

// ---------------------------------------------------------------------
// Rung 3: the span-preserving `Any` capture — mixed content, positions
// kept, parity with the DOM (the existing mixed-content model).

use parso_xml::Any;

#[test]
fn any_capture_matches_the_dom_and_keeps_offsets() {
    let xml = Xml::new().unwrap();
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
    let xml = Xml::new().unwrap();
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

// A self-closing child used to stay open, so the capture swallowed the end
// tags after it and the reader failed further up.
#[test]
fn any_captures_a_self_closing_child() {
    #[derive(ReadXml, Debug)]
    struct Holder {
        f: Any,
        b: u64,
    }
    let xml = Xml::new().unwrap();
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
    let xml = Xml::new().unwrap();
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
    let doc = "<r>\n     <wrong/></r>";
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
    let xml = Xml::new().unwrap();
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
    let xml = Xml::new().unwrap();
    let doc = "<r>\n <a>x<a/><a><!-- c -->y &amp; z</a><![CDATA[</a>]]></a>\n <b/>\n <c>kept</c>\n</r>";
    let want = Doc { a: Skipped, b: Skipped, c: "kept".to_string() };
    assert_eq!(Typed::new(xml.events(doc)).element::<Doc>("r").unwrap(), want);
    assert_eq!(Typed::new(xml.events_reader(doc.as_bytes())).element::<Doc>("r").unwrap(), want);
    // A skip doesn't relax the walk: a mismatched end tag inside still fails.
    assert!(Typed::new(xml.events("<r><a><b></a></b></a><b/><c>x</c></r>")).element::<Doc>("r").is_err());
}
