//! The two non-pausing batches over the session's `Builder` — the public
//! `WalkIr` batch (`parse_tokens`) and the reference LR batch
//! (`__parso_parse_tokens_lr`) via `grammar::events::batch_walk` and
//! `batch_lr` — held to the walk on valid documents: the same events, event
//! for event, and the walk's acceptance; over tokens lexed already as over
//! tokens lexed inside. Their end is the batch's own (no synthetic `</`), so
//! on a refusal only the refusal is held: a document the walk refuses is
//! refused by both.

#[path = "fixtures.rs"]
mod fixtures;

use parso_xml::Event;
use parso_xml::Limits;
use parso_xml::Xml;
use parso_xml::grammar::events::{batch_walk, batch_walk_tokens, batch_lr, batch_lr_tokens, batch_tokens};

/// Valid documents: the shapes the session's tests hold it to, each of which
/// ends with an event the walk makes on its `>` or on a look past it.
const VALID: &[&str] = &[
    "<a/>",
    "<a></a>",
    "<a>text</a>",
    "<a> </a>",
    "<a>\t\n </a>",
    "<a x=\"1\" y='2'/>",
    "<a x=\"\" y=''/>",
    "<a x=\"&#38;&#x26;&amp;&lt;&gt;&quot;&apos;\"/>",
    "<a x=\"a\tb\nc\r\"/>",
    "<a x=\"  padded  \"/>",
    "<a></a >",
    "<a\tb='1'\n/>",
    "<a>x&amp;</a>",
    "<a>&amp;x</a>",
    "<a>x&amp;y&#65;z&#x26;w</a>",
    "<a>1<b/>2</a>",
    "<a>1&amp;<b/>&lt;2</a>",
    "<r>text <b>bold</b> tail <c/> end</r>",
    "<a>x<![CDATA[y]]>z</a>",
    "<!-- c --><?p d?><a><!-- e --><![CDATA[f]]><?g h?></a><!-- i --><?j k?>",
    "<!DOCTYPE a><a/>",
    "<!DOCTYPE a [<!-- x -->]><a/>",
    "<?xml version=\"1.0\"?><a/>",
    "\u{feff}<a/>",
    "<a><b><c/></b></a>",
    "<a><b/><c></c></a>",
];

/// What the walk refuses: the end before an element, an element left open, a
/// mismatched end tag, a duplicate attribute, a reference naming no character,
/// a processing instruction of no target, the end inside a tag, and the
/// nesting limit.
fn refused() -> Vec<String> {
    let mut docs = vec![
        String::new(),
        "x".to_string(),
        "<".to_string(),
        "<a>".to_string(),
        "<a>text".to_string(),
        "<a></b>".to_string(),
        "<a><b></a></b>".to_string(),
        "<a x=\"1\" x=\"2\"/>".to_string(),
        "<a b=\"&#xD800;\"/>".to_string(),
        "<a>&#xD800;</a>".to_string(),
        "<a><??></a>".to_string(),
        "<a></a".to_string(),
    ];
    docs.push(format!("{}{}", "<a>".repeat(200), "</a>".repeat(200)));
    docs
}

/// The walk's events before its end or its refusal, and the error if any.
fn walked(doc: &str) -> (Vec<Event<'_>>, Option<parso_xml::Error>) {
    let mut out = Vec::new();
    let mut ev = Xml::new().events(doc);
    loop {
        match ev.next_event() {
            Ok(Some(e)) => out.push(e),
            Ok(None) => return (out, None),
            Err(e) => return (out, Some(e)),
        }
    }
}

fn batches<'d>(doc: &'d str) -> [parso_xml::grammar::events::Built<'d>; 2] {
    let depth = Limits::DEFAULT.depth_u32();
    [batch_walk(doc, depth), batch_lr(doc, depth)]
}

/// A valid document: the walk's events, in the walk's order, by both batches,
/// over tokens lexed inside and over tokens lexed already; and accepted.
fn assert_agree(doc: &str) {
    let depth = Limits::DEFAULT.depth_u32();
    let (events, err) = walked(doc);
    assert!(err.is_none(), "the walk refuses {doc:?}: {:?}", err.unwrap());
    for (which, made) in batches(doc).into_iter().enumerate() {
        let which = ["the WalkIr batch", "the LR batch"][which];
        assert!(made.result.is_ok(), "{which} refuses {doc:?}: {:?}", made.result.unwrap_err());
        assert_eq!(made.events, events, "{which} on {doc:?}");
    }
    let (spans, kinds) = batch_tokens(doc);
    assert_eq!(spans.len(), kinds.len(), "one span per kind");
    let bom = if doc.starts_with('\u{feff}') { "\u{feff}".len() } else { 0 };
    assert_eq!(kinds.len(), parso_xml::grammar::xml::token::structural_open(&doc[bom..]).unwrap().0.spans.len(), "the walk's tokens");
    assert_eq!(batch_walk_tokens(doc, &spans, &kinds, depth).events, events, "the WalkIr batch over lexed tokens on {doc:?}");
    assert_eq!(batch_lr_tokens(doc, &spans, &kinds, depth).events, events, "the LR batch over lexed tokens on {doc:?}");
}

#[test]
fn the_batches_agree_with_the_walk_on_valid_documents() {
    for doc in VALID {
        assert_agree(doc);
    }
    // The external fixtures the walk reads; those it refuses are the other test's.
    for doc in fixtures::FIXTURES {
        if walked(doc).1.is_none() {
            assert_agree(doc);
        }
    }
}

#[test]
fn the_batches_refuse_what_the_walk_refuses() {
    for doc in refused() {
        let (_, err) = walked(&doc);
        assert!(err.is_some(), "the walk reads {doc:?}");
        for made in batches(&doc) {
            assert!(made.result.is_err(), "a batch reads {doc:?}");
        }
    }
    // The external fixtures the walk refuses: refused by both, the events
    // before the refusal left out of the comparison, the end being the batch's.
    for doc in fixtures::FIXTURES {
        if walked(doc).1.is_some() {
            for made in batches(doc) {
                assert!(made.result.is_err(), "a batch reads {doc:?}");
            }
        }
    }
}

/// The lab's XML documents, where they are fetched: every valid one through
/// both batches against the walk. Where they are not, nothing is read.
#[test]
fn the_batches_agree_with_the_walk_on_the_corpora() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tools/plan-lab/corpora/xml/");
    for name in ["sample_rss.xml", "rpm_primary.xml", "rpm_other.xml", "large.plist", "huge.xml", "medium.svg", "gigantic.svg", "libreoffice_document.fodt"] {
        let Ok(doc) = std::fs::read_to_string(format!("{dir}{name}")) else { continue };
        let (events, err) = walked(&doc);
        if err.is_some() {
            continue;
        }
        for made in batches(&doc) {
            assert!(made.result.is_ok(), "{}: {:?}", name, made.result.unwrap_err());
            assert_eq!(made.events.len(), events.len(), "{name}");
            assert!(made.events == events, "{name}");
        }
    }
}
