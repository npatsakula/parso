//! Elements as deep as the default lets them be, and deeper.

use parso_xml::{Any, Limits};
use parso_test_support::small;

/// Elements built by hand one past the depth the reader reads, or
/// 100,000 deep, the document element among them, are refused by the
/// write, on a thread of 1 MiB; at the depth they are written and read
/// back. Deeper took the stack down before.
#[test]
fn elements_built_past_the_depth_are_refused_by_the_write() {
    small(|| {
        let limit = Limits::DEFAULT.depth;
        // `depth` elements, the outermost the document element.
        let nested = |depth: usize| (0..depth).fold(Any::Text { text: "x".into(), at: 0 }, |v, _| Any::Element { name: "a".into(), at: 0, children: vec![v] });
        let text = parso_xml::write(&nested(limit), "r").unwrap();
        assert!(parso_xml::dom(&text).is_ok());
        assert!(parso_xml::dom(&format!("<a>{text}</a>")).is_err());
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_xml::write(&v, "r").unwrap_err();
            assert!(matches!(e.kind(), parso_xml::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop recurses as deep, which is not this test's.
            std::mem::forget(v);
        }
    });
}

/// A start refused past the depth leaves the writer as it was: the
/// innermost element is still open and takes an attribute, and the
/// document closes. Before, the refusal closed the open tag and pushed
/// its frame, and the attribute had no start tag to go on.
#[test]
fn a_refused_start_leaves_the_writer_as_it_was() {
    small(|| {
        let limit = Limits::DEFAULT.depth;
        let mut w = parso_xml::Writer::new();
        for _ in 0..limit {
            w.start("a").unwrap();
        }
        assert!(w.start("a").is_err());
        w.attr("x", "1").expect("the innermost start tag is still open");
        for _ in 0..limit {
            w.end().unwrap();
        }
        let text = w.into_string();
        assert!(text.ends_with("</a>"), "{text}");
        assert!(text.contains("<a x=\"1\"/>"), "{text}");
    });
}

#[test]
fn writer_attr_failure_rolls_back_state() {
    let mut w = parso_xml::Writer::new();
    w.start("a").unwrap();
    // Control char '\x01' is rejected by XML 1.0 escaping.
    assert!(w.attr("bad", "\x01").is_err());
    w.attr("good", "ok").unwrap();
    w.end().unwrap();
    assert_eq!(w.into_string(), "<a good=\"ok\"/>");
}

#[test]
fn xml_readers_agree_on_empty_element_depth_contract() {
    small(|| {
        let limit = Limits::DEFAULT.depth;
        // Empty elements open nothing and are accepted at max_depth.
        let at_limit = format!("{}<leaf/>{}", "<a>".repeat(limit), "</a>".repeat(limit));
        assert!(parso_xml::dom(&at_limit).is_ok());
        let mut evs = parso_xml::Xml::new().events(&at_limit);
        while evs.next_event().unwrap().is_some() {}
        let mut r = parso_xml::Xml::new().events_reader(at_limit.as_bytes());
        while r.next_event().unwrap().is_some() {}

        // Opening one more non-empty element past max_depth fails in all 3 readers.
        let over = format!("{}{}", "<a>".repeat(limit + 1), "</a>".repeat(limit + 1));
        assert!(parso_xml::dom(&over).is_err());
        let mut evs = parso_xml::Xml::new().events(&over);
        let mut saw_err = false;
        loop {
            match evs.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err, "events must reject nesting past max_depth");
        let mut r = parso_xml::Xml::new().events_reader(over.as_bytes());
        let mut saw_err = false;
        loop {
            match r.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err, "events_reader must reject nesting past max_depth");
    });
}

#[test]
fn parse_ast_enforces_max_depth() {
    let g = parso_xml::grammar::XmlGrammar::with_limits(Limits::depth(2)).unwrap();
    assert!(g.parse_ast("<a><b/></a>").is_ok());
    let err = g.parse_ast("<a><b><c></c></b></a>").unwrap_err();
    assert!(matches!(err.kind(), parso_xml::ErrorKind::Limit { what: "nesting", limit: 2 }), "{err}");
}
