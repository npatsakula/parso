//! The writer: what it writes, read back by the derive and the events
//! here and by quick-xml, and held against quick-xml's writer writing the
//! same tree, each read by both readers.

use parso_xml::{Cdata, ReadXml, WriteXml, Writer};
use proptest::prelude::*;

#[derive(ReadXml, WriteXml, Debug, PartialEq, Clone)]
struct Library {
    #[xml(attr)]
    name: String,
    #[xml(attr)]
    #[parso(name = "xml:lang")]
    lang: Option<String>,
    #[xml(attr)]
    rating: f64,
    book: Vec<Book>,
    owner: Option<Person>,
    shape: Vec<Shape>,
    #[parso(name = "raw")]
    verbatim: Option<Cdata>,
}

#[derive(ReadXml, WriteXml, Debug, PartialEq, Clone)]
struct Book {
    #[xml(attr)]
    id: u64,
    title: String,
    pages: Option<u32>,
    #[xml(attr)]
    lent: bool,
}

#[derive(ReadXml, WriteXml, Debug, PartialEq, Clone)]
struct Person {
    #[xml(text)]
    name: String,
}

#[derive(ReadXml, WriteXml, Debug, PartialEq, Clone)]
enum Shape {
    Circle(f64),
    #[parso(name = "sq")]
    Square(Book),
    Dot,
}

#[test]
fn a_struct_written_reads_back() {
    let lib = Library {
        name: "a \"b\" <c> & 'd'\t\n\r".into(),
        lang: Some("la".into()),
        rating: -2.5e-7,
        book: vec![
            Book { id: 1, title: "x ]]> y".into(), pages: Some(3), lent: true },
            Book { id: 2, title: "   ".into(), pages: None, lent: false },
        ],
        owner: Some(Person { name: "Ann\r\nB".into() }),
        shape: vec![Shape::Dot, Shape::Circle(f64::INFINITY), Shape::Square(Book { id: 3, title: String::new(), pages: None, lent: false })],
        verbatim: Some(Cdata("<b> ]]> &amp;".into())),
    };
    let text = parso_xml::write(&lib, "library").unwrap();
    assert_eq!(
        text,
        "<library name=\"a &quot;b&quot; &lt;c&gt; &amp; 'd'&#9;&#10;&#13;\" xml:lang=\"la\" rating=\"-2.5e-7\">\
         <book id=\"1\" lent=\"true\"><title>x ]]&gt; y</title><pages>3</pages></book>\
         <book id=\"2\" lent=\"false\"><title>&#32;&#32;&#32;</title></book>\
         <owner>Ann&#13;\nB</owner>\
         <dot/><circle>INF</circle><sq id=\"3\" lent=\"false\"><title/></sq>\
         <raw><![CDATA[<b> ]]]]><![CDATA[> &amp;]]></raw></library>"
    );
    assert_eq!(parso_xml::read::<Library>(&text, "library").unwrap(), lib);
    // NaN is no value equal to itself; it reads back as one.
    let nan = parso_xml::write(&Shape::Circle(f64::NAN), "x").unwrap();
    assert_eq!(nan, "<circle>NaN</circle>");
    assert!(matches!(parso_xml::read::<Shape>(&nan, "circle").unwrap(), Shape::Circle(v) if v.is_nan()));
}

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
enum Mark {
    Star,
    Pin(u8),
}

/// Children of enum types whose tags are disjoint from each other and
/// from the fields' names: each element is its own field's, so a value
/// in the later one reads back there (where two shared a tag, the derive
/// refuses them: `tools/refusals/examples/refuse_xml.rs`).
#[derive(ReadXml, WriteXml, Debug, PartialEq)]
struct Disjoint {
    count: Option<u8>,
    a: Option<Shape>,
    b: Vec<Mark>,
}

#[test]
fn disjoint_children_read_back_in_their_fields() {
    let v = Disjoint { count: None, a: None, b: vec![Mark::Pin(1), Mark::Star] };
    let text = parso_xml::write(&v, "r").unwrap();
    assert_eq!(text, "<r><pin>1</pin><star/></r>");
    assert_eq!(parso_xml::read::<Disjoint>(&text, "r").unwrap(), v);
    let v = Disjoint { count: Some(2), a: Some(Shape::Dot), b: vec![] };
    assert_eq!(parso_xml::read::<Disjoint>(&parso_xml::write(&v, "r").unwrap(), "r").unwrap(), v);
}

#[test]
fn what_the_writer_refuses() {
    let bad = Person { name: "a\u{1}b".into() };
    assert!(parso_xml::write(&bad, "p").is_err());
    assert!(parso_xml::write(&Cdata("\u{ffff}".into()), "c").is_err());
    assert!(parso_xml::write(&1u8, "a b").is_err());
    assert!(parso_xml::write(&1u8, "").is_err());
    assert!(parso_xml::write(&1u8, "1a").is_err());
    let mut w = Writer::new();
    assert!(w.attr("a", "b").is_err());
    assert!(w.comment("a--b").is_err());
}

/// An attribute name the element has taken already is refused — the
/// parent wrote `<r id="1" id="2"/>` — and the writer as it was: the
/// element closes over the first alone.
#[test]
fn an_attribute_written_twice_is_refused() {
    let mut w = Writer::new();
    w.start("r").unwrap();
    w.attr("id", "1").unwrap();
    assert!(w.attr("id", "2").is_err());
    w.end().unwrap();
    assert_eq!(w.into_string(), "<r id=\"1\"/>");
}

/// `end` takes no tag: it closes by the writer's own stack of the
/// elements open. With nothing open, or one past a close, it is
/// refused — the parent took any tag and wrote it.
#[test]
fn an_end_past_the_stack_is_refused() {
    let mut w = Writer::new();
    assert!(w.end().is_err());
    w.start("r").unwrap();
    w.attr("id", "1").unwrap();
    w.end().unwrap();
    assert!(w.end().is_err());
    assert_eq!(w.into_string(), "<r id=\"1\"/>");
}

// --- trees, both ways ----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Node {
    El { name: String, attrs: Vec<(String, String)>, kids: Vec<Node> },
    Text(String),
    Cdata(String),
}

/// A tree as readers see it: adjacent text one run, empty runs none.
fn settled(kids: &[Node]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for k in kids {
        match k {
            Node::Text(t) if t.is_empty() => {}
            Node::Text(t) => match out.last_mut() {
                Some(Node::Text(before)) => before.push_str(t),
                _ => out.push(Node::Text(t.clone())),
            },
            Node::El { name, attrs, kids } => out.push(Node::El { name: name.clone(), attrs: attrs.clone(), kids: settled(kids) }),
            other => out.push(other.clone()),
        }
    }
    out
}

fn ours_write(n: &Node, w: &mut Writer) {
    match n {
        Node::El { name, attrs, kids } => {
            w.start(name).unwrap();
            for (k, v) in attrs {
                w.attr(k, v).unwrap();
            }
            for k in kids {
                ours_write(k, w);
            }
            w.end().unwrap();
        }
        Node::Text(t) => w.text(t).unwrap(),
        Node::Cdata(t) => w.cdata(t).unwrap(),
    }
}

fn theirs_write(n: &Node, w: &mut quick_xml::Writer<Vec<u8>>) {
    use quick_xml::events::{BytesCData, BytesEnd, BytesStart, BytesText, Event};
    match n {
        Node::El { name, attrs, kids } => {
            let mut start = BytesStart::new(name.as_str());
            for (k, v) in attrs {
                start.push_attribute((k.as_str(), v.as_str()));
            }
            if kids.is_empty() {
                w.write_event(Event::Empty(start)).unwrap();
            } else {
                w.write_event(Event::Start(start)).unwrap();
                for k in kids {
                    theirs_write(k, w);
                }
                w.write_event(Event::End(BytesEnd::new(name.as_str()))).unwrap();
            }
        }
        Node::Text(t) => w.write_event(Event::Text(BytesText::new(t))).unwrap(),
        Node::Cdata(t) => {
            for piece in BytesCData::escaped(t) {
                w.write_event(Event::CData(piece)).unwrap();
            }
        }
    }
}

/// A document read by quick-xml into its tree.
fn theirs_read(text: &str) -> Vec<Node> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(text);
    let mut stack: Vec<Node> = vec![Node::El { name: String::new(), attrs: Vec::new(), kids: Vec::new() }];
    let el = |e: &quick_xml::events::BytesStart| Node::El {
        name: String::from_utf8(e.name().as_ref().to_vec()).unwrap(),
        attrs: e
            .attributes()
            .map(|a| {
                let a = a.unwrap();
                (String::from_utf8(a.key.as_ref().to_vec()).unwrap(), a.unescape_value().unwrap().into_owned())
            })
            .collect(),
        kids: Vec::new(),
    };
    let push = |stack: &mut Vec<Node>, n: Node| match stack.last_mut() {
        Some(Node::El { kids, .. }) => kids.push(n),
        _ => unreachable!(),
    };
    loop {
        match r.read_event().unwrap() {
            Event::Start(e) => stack.push(el(&e)),
            Event::Empty(e) => push(&mut stack, el(&e)),
            Event::End(_) => {
                let n = stack.pop().unwrap();
                push(&mut stack, n);
            }
            Event::Text(t) => push(&mut stack, Node::Text(t.unescape().unwrap().into_owned())),
            Event::CData(t) => push(&mut stack, Node::Cdata(String::from_utf8(t.into_inner().to_vec()).unwrap())),
            Event::Eof => break,
            other => panic!("{other:?}"),
        }
    }
    let Some(Node::El { kids, .. }) = stack.pop() else { unreachable!() };
    settled(&kids)
}

/// A document read by the events here into its tree.
fn ours_read(text: &str) -> Vec<Node> {
    use parso_xml::Event;
    let mut events = parso_xml::events(text);
    let mut stack: Vec<Node> = vec![Node::El { name: String::new(), attrs: Vec::new(), kids: Vec::new() }];
    let push = |stack: &mut Vec<Node>, n: Node| match stack.last_mut() {
        Some(Node::El { kids, .. }) => kids.push(n),
        _ => unreachable!(),
    };
    while let Some(e) = events.next_event().unwrap() {
        match e {
            Event::StartTag { name, attrs, self_closing } => {
                let n = Node::El {
                    name: name.to_string(),
                    attrs: attrs.iter().map(|a| (a.name.to_string(), a.value.to_string())).collect(),
                    kids: Vec::new(),
                };
                match self_closing {
                    true => push(&mut stack, n),
                    false => stack.push(n),
                }
            }
            Event::EndTag { .. } => {
                let n = stack.pop().unwrap();
                push(&mut stack, n);
            }
            Event::Text(t) => push(&mut stack, Node::Text(t.into_owned())),
            Event::Cdata(t) => push(&mut stack, Node::Cdata(t.to_string())),
            other => panic!("{other:?}"),
        }
    }
    let Some(Node::El { kids, .. }) = stack.pop() else { unreachable!() };
    settled(&kids)
}

/// CDATA split at `]]>` is two sections, read as two.
fn split_cdata(kids: &[Node]) -> Vec<Node> {
    let mut out = Vec::new();
    for k in kids {
        match k {
            Node::Cdata(t) => {
                let pieces: Vec<&str> = t.split("]]>").collect();
                for (i, p) in pieces.iter().enumerate() {
                    let mut piece = String::new();
                    if i > 0 {
                        piece.push('>');
                    }
                    piece.push_str(p);
                    if i + 1 < pieces.len() {
                        piece.push_str("]]");
                    }
                    out.push(Node::Cdata(piece));
                }
            }
            Node::El { name, attrs, kids } => out.push(Node::El { name: name.clone(), attrs: attrs.clone(), kids: split_cdata(kids) }),
            other => out.push(other.clone()),
        }
    }
    out
}

/// What XML 1.0 §3.3.3 makes of an attribute's tab, line feed and
/// carriage return written as they are: a space. quick-xml's writer
/// writes them as they are and its reader leaves them; ours makes them
/// spaces, as the specification says.
fn normalized(kids: &[Node]) -> Vec<Node> {
    kids.iter()
        .map(|k| match k {
            Node::El { name, attrs, kids } => Node::El {
                name: name.clone(),
                attrs: attrs.iter().map(|(k, v)| (k.clone(), v.replace(['\t', '\n', '\r'], " "))).collect(),
                kids: normalized(kids),
            },
            other => other.clone(),
        })
        .collect()
}

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("<".to_string()),
            Just(">".to_string()),
            Just("&".to_string()),
            Just("\"".to_string()),
            Just("'".to_string()),
            Just("]]>".to_string()),
            Just(" ".to_string()),
            Just("\t".to_string()),
            Just("\n".to_string()),
            Just("\r".to_string()),
            Just("&amp;".to_string()),
            Just("é€😀".to_string()),
            "[a-z]{1,3}",
        ],
        0..6,
    )
    .prop_map(|parts| parts.concat())
}

fn tree() -> impl Strategy<Value = Node> {
    let name = prop_oneof![Just("a"), Just("b"), Just("x:y"), Just("item")].prop_map(String::from).boxed();
    let attrs = prop::collection::btree_map(prop_oneof![Just("k"), Just("id"), Just("p:q")].prop_map(String::from), text(), 0..3)
        .prop_map(|m| m.into_iter().collect::<Vec<_>>())
        .boxed();
    let leaf = (name.clone(), attrs.clone()).prop_map(|(name, attrs)| Node::El { name, attrs, kids: Vec::new() });
    leaf.prop_recursive(4, 32, 5, move |inner| {
        let kid = prop_oneof![
            3 => inner,
            2 => text().prop_map(Node::Text),
            1 => text().prop_map(Node::Cdata),
        ];
        (name.clone(), attrs.clone(), prop::collection::vec(kid, 0..5)).prop_map(|(name, attrs, kids)| Node::El { name, attrs, kids })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn both_writers_read_alike_by_both_readers(root in tree()) {
        let mut ours = Writer::new();
        ours_write(&root, &mut ours);
        let ours = ours.into_string();
        let mut theirs = quick_xml::Writer::new(Vec::new());
        theirs_write(&root, &mut theirs);
        let theirs = String::from_utf8(theirs.into_inner()).unwrap();
        let want = settled(&split_cdata(std::slice::from_ref(&root)));
        // Ours, by both readers.
        prop_assert_eq!(&ours_read(&ours), &want, "ours by ours: {}", ours);
        prop_assert_eq!(&theirs_read(&ours), &want, "ours by quick-xml: {}", ours);
        // Theirs, by both readers.
        prop_assert_eq!(&theirs_read(&theirs), &want, "theirs by quick-xml: {}", theirs);
        prop_assert_eq!(&ours_read(&theirs), &normalized(&want), "theirs by ours: {}", theirs);
    }

    #[test]
    fn a_derived_value_reads_back(name in text(), title in text(), id in any::<u64>(), pages in any::<Option<u32>>(), r in any::<f64>()) {
        prop_assume!(!r.is_nan());
        let lib = Library {
            name,
            lang: None,
            rating: r,
            book: vec![Book { id, title, pages, lent: id % 2 == 0 }],
            owner: None,
            shape: vec![Shape::Circle(r)],
            verbatim: None,
        };
        let text = parso_xml::write(&lib, "library").unwrap();
        // Text that is only whitespace is a reference written; text with any
        // other character in it a typed reader keeps whole.
        let back = parso_xml::read::<Library>(&text, "library").unwrap();
        prop_assert_eq!(&back, &lib, "{}", text);
        prop_assert!(theirs_read(&text).len() == 1);
    }
}
