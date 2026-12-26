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
            let step: Result<bool, String> = match cur.next_raw()? {
                Some(Event::StartTag { name, .. }) => Ok(name == "note"),
                Some(other) => {
                    Err(format!("expected <note>, found {other:?}"))
                }
                None => Err("expected <note>".to_string()),
            };
            match step {
                Ok(true) => break,
                Ok(false) => {}
                Err(msg) => return Err(cur.error_here(msg)),
            }
        }
        let note = match cur.next_raw()? {
            Some(Event::Cdata(t)) => t.to_string(),
            other => format!("__err__: expected CDATA, found {other:?}"),
        };
        if let Some(msg) = note.strip_prefix("__err__: ") {
            return Err(cur.error_here(msg));
        }
        let closed: Result<(), String> = match cur.next_raw()? {
            Some(Event::EndTag { .. }) => Ok(()),
            Some(other) => {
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
