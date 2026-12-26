//! Namespaces by URI: `#[xml(ns = "…")]` matches an element by the
//! namespace its prefix or the default in scope stands for, whatever the
//! prefix is, and the writer declares it.

use parso_xml::{ReadXml, Typed, WriteXml, Xml};

const ATOM: &str = "http://www.w3.org/2005/Atom";
const ITUNES: &str = "http://www.itunes.com/dtds/podcast-1.0.dtd";

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
#[xml(ns = "http://www.w3.org/2005/Atom")]
struct Feed {
    title: String,
    entry: Vec<Entry>,
    author: Option<Author>,
}

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
#[xml(ns = "http://www.w3.org/2005/Atom")]
struct Entry {
    #[xml(attr)]
    id: u32,
    title: String,
    link: Vec<Link>,
}

/// No namespace of its own: in its parent's.
#[derive(ReadXml, WriteXml, Debug, PartialEq)]
struct Link {
    #[xml(attr)]
    href: String,
}

/// Another namespace than the struct it is a field of.
#[derive(ReadXml, WriteXml, Debug, PartialEq)]
#[xml(ns = "http://www.itunes.com/dtds/podcast-1.0.dtd")]
struct Author {
    #[xml(text)]
    name: String,
}

fn read<T: ReadXml>(doc: &str, root: &'static str) -> Result<T, parso_xml::Error> {
    let xml = Xml::new();
    let resident = Typed::new(xml.events(doc)).element::<T>(root);
    let streamed = Typed::new(xml.events_reader(doc.as_bytes()).with_window(7)).element::<T>(root);
    match (&resident, &streamed) {
        (Ok(_), Ok(_)) => {}
        (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
        _ => panic!("the walks disagree on {doc}"),
    }
    resident
}

fn want() -> Feed {
    Feed {
        title: "t".into(),
        entry: vec![
            Entry { id: 1, title: "a".into(), link: vec![Link { href: "h".into() }] },
            Entry { id: 2, title: "b".into(), link: vec![] },
        ],
        author: Some(Author { name: "n".into() }),
    }
}

#[test]
fn an_element_is_matched_by_its_namespace_under_any_prefix() {
    for doc in [
        // The default namespace.
        "<feed xmlns='http://www.w3.org/2005/Atom' xmlns:i='http://www.itunes.com/dtds/podcast-1.0.dtd'>\
         <title>t</title><entry id='1'><title>a</title><link href='h'/></entry>\
         <entry id='2'><title>b</title></entry><i:author>n</i:author></feed>",
        // A prefix, and another for the same URI further in.
        "<a:feed xmlns:a='http://www.w3.org/2005/Atom'><a:title>t</a:title>\
         <b:entry xmlns:b='http://www.w3.org/2005/Atom' id='1'><b:title>a</b:title><a:link href='h'/></b:entry>\
         <a:entry id='2'><a:title>b</a:title></a:entry>\
         <author xmlns='http://www.itunes.com/dtds/podcast-1.0.dtd'>n</author></a:feed>",
        // A prefix rebound inside.
        "<x:feed xmlns:x='http://www.w3.org/2005/Atom'><x:title>t</x:title>\
         <x:entry id='1'><x:title>a</x:title><x:link href='h'/></x:entry>\
         <x:entry id='2'><x:title>b</x:title></x:entry>\
         <x:author xmlns:x='http://www.itunes.com/dtds/podcast-1.0.dtd'>n</x:author></x:feed>",
    ] {
        assert_eq!(read::<Feed>(doc, "feed").unwrap(), want(), "{doc}");
    }
}

#[test]
fn an_element_in_another_namespace_is_not_the_field() {
    // `title` in no namespace and an `entry` in another: passed over as
    // unknown children are, so the title is missing.
    let doc = "<feed xmlns='http://www.w3.org/2005/Atom'><title xmlns=''>t</title>\
               <o:entry xmlns:o='urn:other' id='9'><o:title/></o:entry></feed>";
    let e = read::<Feed>(doc, "feed").unwrap_err();
    assert!(e.to_string().contains("<title>"), "{e}");
    // The root in no namespace, or in another, is not a feed, and the
    // error says each namespace: `<feed>` is not said to differ from `<feed>`.
    let e = read::<Feed>("<feed><title>t</title></feed>", "feed").unwrap_err();
    assert!(e.to_string().contains("expected <feed> in `http://www.w3.org/2005/Atom`, found <feed> in no namespace"), "{e}");
    let e = read::<Feed>("<x:feed xmlns:x='urn:x'><title>t</title></x:feed>", "feed").unwrap_err();
    assert!(e.to_string().contains("found <x:feed> in `urn:x`"), "{e}");
    // A declaration of a closed sibling is out of scope at the next.
    let doc = "<a:feed xmlns:a='http://www.w3.org/2005/Atom'><a:title>t</a:title>\
               <b:entry xmlns:b='http://www.w3.org/2005/Atom' id='1'><b:title>a</b:title></b:entry>\
               <b:entry id='2'><b:title>b</b:title></b:entry></a:feed>";
    let read = read::<Feed>(doc, "feed").unwrap();
    assert_eq!(read.entry.len(), 1);
}

#[test]
fn written_with_its_declarations_and_read_back() {
    let feed = want();
    let text = parso_xml::write(&feed, "feed").unwrap();
    assert_eq!(
        text,
        format!(
            "<feed xmlns=\"{ATOM}\"><title>t</title>\
             <entry id=\"1\"><title>a</title><link href=\"h\"/></entry>\
             <entry id=\"2\"><title>b</title></entry>\
             <author xmlns=\"{ITUNES}\">n</author></feed>"
        )
    );
    assert_eq!(read::<Feed>(&text, "feed").unwrap(), feed);
}

/// An enum in a namespace: its variants by their names after the prefix.
#[derive(ReadXml, WriteXml, Debug, PartialEq)]
#[xml(ns = "urn:shapes")]
enum Shape {
    Circle(f64),
    Dot,
}

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
struct Drawing {
    shape: Vec<Shape>,
    #[parso(name = "s:note")]
    note: Option<String>,
}

#[test]
fn an_enum_in_a_namespace() {
    let doc = "<drawing xmlns:s='urn:shapes'><s:circle>1.5</s:circle><s:dot/><s:note>as written</s:note>\
               <circle>2</circle></drawing>";
    // `circle` in no namespace is no shape; a type with none is matched by
    // the name as written, prefix and all.
    let d = read::<Drawing>(doc, "drawing").unwrap();
    assert_eq!(d, Drawing { shape: vec![Shape::Circle(1.5), Shape::Dot], note: Some("as written".into()) });
    let text = parso_xml::write(&d, "drawing").unwrap();
    assert_eq!(
        text,
        "<drawing><circle xmlns=\"urn:shapes\">1.5</circle><dot xmlns=\"urn:shapes\"/><s:note>as written</s:note></drawing>"
    );
    // `s:note` has no `s` declared as written; the rest reads back.
    let back = read::<Drawing>(&text, "drawing").unwrap();
    assert_eq!(back, d);
}

#[test]
fn the_head_says_its_namespace() {
    struct Probe;
    impl ReadXml for Probe {
        type State = (Option<String>, String);
        fn head(head: &parso_xml::ElementHead<'_>) -> Result<Self::State, parso_xml::Error> {
            assert_eq!(head.local_name(), "lang");
            Ok((head.namespace().map(String::from), head.name.to_string()))
        }
        fn body<S: parso_xml::EventSource>(cur: &mut Typed<S>, st: Self::State, closed: bool) -> Result<Self, parso_xml::Error> {
            assert_eq!(st.0.as_deref(), Some(parso_xml::XML_NAMESPACE));
            assert_eq!(st.1, "xml:lang");
            if !closed {
                cur.text_content()?;
            }
            Ok(Probe)
        }
        const NS: Option<&'static str> = Some(parso_xml::XML_NAMESPACE);
    }
    read::<Probe>("<xml:lang/>", "lang").unwrap();
}

/// Namespaced types two levels down: found at compile time, the scope
/// kept unasked.
#[derive(ReadXml, Debug, PartialEq)]
struct Page {
    drawing: Drawing,
}

#[test]
fn a_namespace_deeper_than_the_root_keeps_the_scope() {
    let doc = "<page xmlns:s='urn:shapes'><drawing><s:dot/></drawing></page>";
    let xml = Xml::new();
    let page = Typed::new(xml.events(doc)).element::<Page>("page").unwrap();
    assert_eq!(page.drawing.shape, vec![Shape::Dot]);
    let page = Typed::new(xml.events_reader(doc.as_bytes()).with_window(5)).element::<Page>("page").unwrap();
    assert_eq!(page.drawing.shape, vec![Shape::Dot]);
    let page = Typed::new(xml.events(doc)).namespaces().element::<Page>("page").unwrap();
    assert_eq!(page.drawing.shape, vec![Shape::Dot]);
    assert!(<Page as ReadXml>::namespaced() && <Drawing as ReadXml>::namespaced() && <Feed as ReadXml>::namespaced());
    assert!(!<Link as ReadXml>::namespaced());
}

/// A type that holds itself, and two that hold each other, over a
/// namespaced leaf: no cycle of constants, and the namespace found.
#[derive(ReadXml, Debug, PartialEq)]
struct Div {
    div: Vec<Div>,
    pic: Option<Pic>,
}

#[derive(ReadXml, Debug, PartialEq)]
#[xml(ns = "urn:pic")]
struct Pic {
    #[xml(attr)]
    w: u32,
}

#[derive(ReadXml, Debug, PartialEq)]
struct Article {
    section: Section,
}

#[derive(ReadXml, Debug, PartialEq)]
struct Section {
    node: Vec<Node>,
}

#[derive(ReadXml, Debug, PartialEq)]
enum Node {
    Section(Box<Section>),
    Para(Para),
}

#[derive(ReadXml, Debug, PartialEq)]
struct Para {
    pic: Vec<Pic>,
}

/// Neither holds a namespace however deep it goes.
#[derive(ReadXml, Debug, PartialEq)]
struct Plain {
    plain: Vec<Plain>,
    #[xml(attr)]
    n: Option<u8>,
}

#[test]
fn recursive_types_find_a_namespace_below_them() {
    assert!(<Div as ReadXml>::namespaced() && <Article as ReadXml>::namespaced() && <Section as ReadXml>::namespaced() && <Node as ReadXml>::namespaced());
    assert!(!<Plain as ReadXml>::namespaced());
    let doc = "<div xmlns:p='urn:pic'><div><div><p:pic w='3'/></div></div><pic w='9'/></div>";
    let d = parso_xml::read::<Div>(doc, "div").unwrap();
    assert_eq!(d.div[0].div[0].pic, Some(Pic { w: 3 }));
    // `<pic>` in no namespace is not the field's.
    assert_eq!(d.pic, None);
    let doc = "<article xmlns='urn:pic'><section><section><para><pic w='1'/><pic xmlns='' w='2'/></para></section></section></article>";
    let a = Typed::new(Xml::new().events_reader(doc.as_bytes()).with_window(5)).element::<Article>("article").unwrap();
    let Node::Section(s) = &a.section.node[0] else { panic!("{a:?}") };
    assert_eq!(s.node, vec![Node::Para(Para { pic: vec![Pic { w: 1 }] })]);
}

// A chain of types, each holding the next, the last namespaced.
macro_rules! chain {
    ($last:ident; $($t:ident > $next:ident,)*) => {
        $(
            #[derive(ReadXml, Debug, PartialEq)]
            #[allow(non_snake_case)]
            struct $t { $next: $next }
        )*
        #[derive(ReadXml, Debug, PartialEq)]
        #[xml(ns = "urn:last")]
        struct $last {
            #[xml(attr)]
            v: u8,
        }
    };
}
chain!(L40; L0 > L1, L1 > L2, L2 > L3, L3 > L4, L4 > L5, L5 > L6, L6 > L7, L7 > L8, L8 > L9, L9 > L10,
    L10 > L11, L11 > L12, L12 > L13, L13 > L14, L14 > L15, L15 > L16, L16 > L17, L17 > L18, L18 > L19,
    L19 > L20, L20 > L21, L21 > L22, L22 > L23, L23 > L24, L24 > L25, L25 > L26, L26 > L27, L27 > L28,
    L28 > L29, L29 > L30, L30 > L31, L31 > L32, L32 > L33, L33 > L34, L34 > L35, L35 > L36, L36 > L37,
    L37 > L38, L38 > L39, L39 > L40,);

/// A namespace forty levels of types down is found unasked: there is no
/// depth past which it is not.
#[test]
fn a_namespace_at_any_depth_keeps_the_scope() {
    assert!(<L0 as ReadXml>::namespaced() && <L39 as ReadXml>::namespaced());
    let open: String = (0..=39).map(|i| format!("<L{i}>")).collect();
    let close: String = (0..=39).rev().map(|i| format!("</L{i}>")).collect();
    let doc = format!("{open}<L40 xmlns='urn:last' v='7'/>{close}");
    let l0 = parso_xml::read::<L0>(&doc, "L0").unwrap();
    assert_eq!(l0.L1.L2.L3.L4.L5.L6.L7.L8.L9.L10.L11.L12.L13.L14.L15.L16.L17.L18.L19.L20.L21.L22.L23.L24.L25
        .L26.L27.L28.L29.L30.L31.L32.L33.L34.L35.L36.L37.L38.L39.L40, L40 { v: 7 });
    let l0 = Typed::new(Xml::new().events_reader(doc.as_bytes()).with_window(5)).element::<L0>("L0").unwrap();
    assert_eq!(l0.L1.L2.L3.L4.L5.L6.L7.L8.L9.L10.L11.L12.L13.L14.L15.L16.L17.L18.L19.L20.L21.L22.L23.L24.L25
        .L26.L27.L28.L29.L30.L31.L32.L33.L34.L35.L36.L37.L38.L39.L40, L40 { v: 7 });
}

/// A hand-written reader that holds a namespaced type and does not say so
/// in its `namespaced`: refused, saying to ask, and read where asked.
struct Album(Vec<Pic>);

impl ReadXml for Album {
    type State = ();
    fn head(_: &parso_xml::ElementHead<'_>) -> Result<(), parso_xml::Error> {
        Ok(())
    }
    fn body<S: parso_xml::EventSource>(cur: &mut Typed<S>, _: (), closed: bool) -> Result<Album, parso_xml::Error> {
        if closed {
            return Ok(Album(Vec::new()));
        }
        cur.elements("pic").map(Album)
    }
}

/// A derived type over it: what the hand-written impl does not say is not
/// known above it either.
#[derive(ReadXml)]
struct Shelf {
    album: Album,
}

#[test]
fn a_hand_written_reader_that_does_not_say_asks_for_the_scope() {
    assert!(!<Album as ReadXml>::namespaced() && !<Shelf as ReadXml>::namespaced());
    let doc = "<shelf xmlns:p='urn:pic'><album><p:pic w='4'/></album></shelf>";
    let xml = Xml::new();
    let e = Typed::new(xml.events(doc)).element::<Shelf>("shelf").err().unwrap();
    assert!(e.to_string().contains("Typed::namespaces"), "{e}");
    let shelf = Typed::new(xml.events(doc)).namespaces().element::<Shelf>("shelf").unwrap();
    assert_eq!(shelf.album.0, vec![Pic { w: 4 }]);
}

#[derive(ReadXml, Debug, PartialEq)]
struct Wrap<T: ReadXml> {
    item: T,
}

#[derive(ReadXml, Debug, PartialEq)]
enum WrapEnum<T: ReadXml> {
    One(T),
}

#[test]
fn generic_read_xml_struct_and_enum_track_namespaces() {
    assert!(<Wrap<Pic> as ReadXml>::namespaced());
    assert!(!<Wrap<Link> as ReadXml>::namespaced());
    assert!(<WrapEnum<Pic> as ReadXml>::namespaced());
    assert!(!<WrapEnum<Link> as ReadXml>::namespaced());

    let w: Wrap<Pic> = read("<wrap xmlns:p='urn:pic'><p:item w='9'/></wrap>", "wrap").unwrap();
    assert_eq!(w, Wrap { item: Pic { w: 9 } });

    let e: WrapEnum<Link> = read("<one href='ok'/>", "one").unwrap();
    assert_eq!(e, WrapEnum::One(Link { href: "ok".into() }));
}
