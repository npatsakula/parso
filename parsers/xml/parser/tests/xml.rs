//! XML-on-parso against its own engines and its own contract: the
//! emitted scanner raced against the runtime tables (full LexError
//! equality), the char and byte engines agreed on offsets, the trap
//! corpus pinned, the value-normalizing round trip, and — the
//! discipline that matters for a two-path crate — verdict parity
//! between the streaming event walk and the grammar path on every
//! malformed input.

use std::borrow::Cow;

use parso_core::lex::LexError;
use parso_core::modes::ModedLexError;
use parso_xml::grammar::print_tokens;
use parso_xml::grammar::xml::token as xmllex;
use parso_xml::Error;
use parso_xml::ErrorKind;
use parso_xml::Event;
use parso_xml::EventStep;
use parso_xml::Expected;
use parso_xml::Found;
use parso_xml::Limits;
use parso_xml::Xml;
use parso_xml::grammar::events::build;

fn xml() -> Xml {
    Xml::new()
}

/// Well-formed documents exercising every token kind: entities, both quote kinds, comments, CDATA, PIs
/// (the `<?xml?>` declaration included), self-closing and nested
/// elements, mixed content, non-ASCII, and the characters text admits
/// beyond letters (`=`, `/`, `?`, `:`) plus the trailing `-`/`]`/`?`
/// runs inside comments, CDATA and PIs.
const DOCS: &[&str] = &[
    "<a/>",
    "<a></a>",
    "<a>text</a>",
    "<a>x y z</a>",
    "<a attr=\"v\">t</a>",
    "<a attr='v'>t</a>",
    "<a a=\"1\" b='2' c=\"&amp;&lt;&gt;&quot;&apos;\"/>",
    "<a x=\"&#38;&#x26;\"/>",
    "<a>x/y p?q w:t</a>",
    // A verbatim word prefix then an entity in the SAME run — the
    // build path's seeded-prefix shape (the raw-mode bench caught its
    // first draft; this doc keeps it pinned in every tier).
    "<a>word &amp; more</a>",
    "<a>lead &#65; tail</a>",
    "<a>x=5</a>",
    "<!-- prolog comment --><a/>",
    "<?xml version=\"1.0\"?><a/>",
    "<?pi data here?><a/><!-- after -->",
    "<a><!--c--><?p?><!--c2--></a>",
    "<a><![CDATA[]]></a>",
    "<a><![CDATA[raw < > & ' \" ]] x]]></a>",
    "<a><![CDATA[a ]] b]]></a>",
    "<a><![CDATA[]]]]></a>",
    "<a><![CDATA[arr[1]]]></a>",
    "<a><![CDATA[]]]]>x</a>",
    "<a>b<![CDATA[c]]>d</a>",
    "<parent><child><grand/></child></parent>",
    "<a>mixed <b>nested</b> content <c/> tail</a>",
    "<a>1 &amp; 2 &lt; 3 &gt; 4</a>",
    "<a>&#8212;&#x2014;</a>",
    "<é ünïcode=\"vâlué\">téxt</é>",
    "<a>é 😀 中</a>",
    "<ns:tag xmlns:ns=\"uri\"/>",
    "<a b=\"x y\tz\"/>",
    "<a b='say \"hi\"'/>",
    "<a b=\"it's\"/>",
    "<a b=\"  padded  \"/>",
    "<a b=\"/path/to\"/>",
    "<root><a/><b/><c/></root>",
    "<a><?xml-ish not-a-declaration?></a>",
    "<a>&lt;tag&gt;</a>",
    "<!-- - - --><a/>",
    "<!-- - --><a/>",
    "<a ><?a??></a >",
    "<a>say \"hi\"</a>",
    "<a>it's</a>",
    "<a>x > y</a>",
    "<a>  \n  <b/>\n\t</a>",
    "<!DOCTYPE a><a/>",
    "<!DOCTYPE a SYSTEM \"x>y\" 'z'><a/>",
    "<!DOCTYPE a [<!ENTITY e \"]>\"><!-- ]> --><?p ]> ?><!ELEMENT a ANY>]><a/>",
    "<?xml version=\"1.0\"?>\n<!DOCTYPE a>\n<a/>\n",
    // Content is raw, so what closes a tag or a comment is text there. These stood
    // among the traps until a test asked that a trap be refused.
    "<a>></a>",
    "<a>/></a>",
    "<a>--></a>",
];

/// Malformed inputs: every failure site kind — lex traps (entity
/// near-misses, unterminated quoted values, the characters text may
/// not carry bare) and structural traps (tag shape, name matching,
/// document shape, CDATA placement, nesting).
const TRAPS: &[&str] = &[
    // Lex-level: entities that are not tokens.
    "&nbsp;",
    "&;",
    "&amp",
    "&#;",
    "&#x;",
    "&#x1G;",
    "&#123456789012;",
    "<a>&undef;</a>",
    "<a b=\"&undef;\">t</a>",
    // A DOCTYPE comes once, before the document element.
    "<!DOCTYPE a><!DOCTYPE b><a/>",
    "<a/><!DOCTYPE a>",
    "<!DOCTYPE a [",
    "<!DOCTYPE a",
    // Lex-level: text outside the document element.
    "\"",
    "'",
    // Lex-level: unterminated quoted attribute values. The expected
    // set is everything but `<` and `>`: both kill the body.
    "<a b=\"c>",
    "<a b='c>",
    "<a b=\"c",
    "<a b='c",
    // Unterminated delimited tokens: `<` opens a tag, and `!` or `?` can't start a name.
    "<!-- unterminated",
    "<!-- - - ---><a/>",
    "<!-- ---><a/>",
    "<![CDATA[ unterminated",
    "<? unterminated",
    "<!",
    // Structural: tag shape.
    "<a b>",
    "<a b=>",
    "<a b=c>",
    "<a =\"v\">",
    "<>",
    "<></>",
    "<a></a b=\"c\">",
    "< a>",
    "<a/ >",
    // Structural: name matching and document shape.
    "<a></b>",
    "<a><b></a></b>",
    "</a>",
    "<a/></a>",
    "<a></a></b>",
    "<a/><b/>",
    "text before root <a/>",
    "<a/> text after root",
    "<![CDATA[x]]><a/>",
    "<a/><![CDATA[x]]>",
    "",
    "   ",
    "<!-- only a comment -->",
    // Structural: unclosed at end of input.
    "<a>",
    "<a><b>",
    "<a b=\"c\"",
    "<a></b",
    // Shaped like a reference, but naming no character: a surrogate, past
    // the last scalar, in content and in a value.
    "<a>&#xD800;</a>",
    "<a>&#1114112;</a>",
    "<a b=\"&#x110000;\"/>",
    "<a b='&#xDFFF;'/>",
    // A processing instruction with no target, inside the root and before it.
    "<a><? x?></a>",
    "<a><??></a>",
    "<? x?><a/>",
    // An attribute named twice, at the root and below it, and a value
    // that is a name.
    "<a b=\"1\" b=\"2\"/>",
    "<a><b c='1' d='2' c='3'/></a>",
    "<a b=cd>",
    "<a><b c=de/></a>",
    // An end tag that closes nothing open, with matching ones around it.
    "<a><b></c></a>",
    "<a><b><c/></d></a>",
];

fn walk_all(xml: &Xml, input: &str) -> Result<(), parso_xml::Error> {
    let mut events = xml.events(input);
    while events.next_event()?.is_some() {}
    Ok(())
}

// ---------------------------------------------------------------------
// Construction

/// Mixed content as an eight-way item list is LR(1)-clean: the grammar
/// rides the promoted engine, not the span forest.
#[test]
fn the_grammar_is_lr() {
    assert!(parso_xml::grammar::xml::grammar::grammar().checked(&parso_xml::grammar::xml::grammar::START).unwrap().lr().is_some());
}

// ---------------------------------------------------------------------
// Differentials

fn emitted(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, ModedLexError> {
    // The emitted pass carries the kind indices natively (its
    // struct-of-arrays `kinds`) — the index form the runtime tables
    // produce too, so the differential compares them directly.
    xmllex::structural(input).map(|s| {
        s.spans
            .iter()
            .zip(&s.kinds)
            .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
            .collect()
    })
}

fn runtime(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, ModedLexError> {
    let lexer = parso_xml::grammar::xml::token::lexer();
    let ir = parso_core::ir::LexIr::of_modes(&lexer).unwrap();
    ir.spans(input).map(|spans| {
        spans
            .into_iter()
            .map(|s| (s.kind, s.start..s.start + s.len))
            .collect()
    })
}

/// The emitted scanner against the runtime byte tables over every
/// document and every trap: same verdict, same spans, same kinds — and
/// on failures the same full LexError (offset, expected byte set,
/// found byte), not just the offset.
#[test]
fn emitted_scanner_agrees_with_runtime_tables() {
    for input in DOCS.iter().chain(TRAPS.iter()) {
        match (emitted(input), runtime(input)) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "token divergence on {input:?}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "error divergence on {input:?}"),
            (a, b) => panic!("verdict divergence on {input:?}: {a:?} vs {b:?}"),
        }
    }
}

/// The char-level engine (spans counted in chars, errors position-only
/// by design) against the byte engine: same verdict, same kind
/// sequence, and the same error offset. Byte offsets equal char
/// offsets only while the consumed prefix is ASCII, so spans are
/// compared on the ASCII corpus and kinds everywhere.
#[test]
fn char_and_byte_engines_agree_on_offsets() {
    let lexer = parso_xml::grammar::xml::token::lexer();
    let ir = parso_core::ir::LexIr::of_modes(&lexer).unwrap();
    for input in DOCS.iter().chain(TRAPS.iter()) {
        let char_spans = lexer.lex_spans(input.chars());
        let byte_spans = ir.spans(input);
        let ascii = input.is_ascii();
        match (&char_spans, &byte_spans) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.len(), b.len(), "count on {input:?}");
                for (x, y) in a.iter().zip(b.iter()) {
                    assert_eq!(x.kind, y.kind, "kind on {input:?}");
                    if ascii {
                        assert_eq!((x.kind, x.start, x.len), (y.kind, y.start, y.len));
                    }
                }
            }
            (Err(ModedLexError::Stuck(e1)), Err(ModedLexError::Stuck(e2))) => {
                assert_eq!(e1.offset, e2.offset, "error offset on {input:?}");
            }
            (Err(e1), Err(e2)) if !matches!(e1, ModedLexError::Stuck(_)) => {
                assert_eq!(e1, e2, "mode error on {input:?}");
            }
            (a, b) => panic!("verdict divergence on {input:?}: {a:?} vs {b:?}"),
        }
    }
}

// ---------------------------------------------------------------------
// Trap pins

/// Representative traps pinned to their exact engine complaints: the
/// offset, the found byte, and the shape of the expected set. The
/// house format renders all three.
#[test]
fn lex_traps_pin_exact_expectations() {
    use parso_core::lex::Expected;

    let bytes = |e: &LexError| match &e.expected {
        Expected::Bytes(s) => *s,
        Expected::Unknown => panic!("byte engines report sets"),
    };
    let stuck = |doc: &str| match emitted(doc).unwrap_err() {
        ModedLexError::Stuck(e) => e,
        other => panic!("{doc:?} should stick, got {other:?}"),
    };

    // An undefined entity: at the `&`, expecting the entity grammar's
    // next bytes (a name's first letters or `#`), found `n`.
    let e = stuck("<a>&nbsp;</a>");
    assert_eq!((e.offset, e.found), (3, Some(b'n')));
    let s = bytes(&e);
    assert!(
        s.contains(b'#') && s.contains(b'l') && s.contains(b'a') && s.contains(b'q'),
        "set: {:?}",
        s.ranges()
    );
    assert!(!s.contains(b'n') && !s.contains(b'&'));

    // A malformed hex reference: found the offending letter, expected
    // the digit run (or the `;` — the reference was complete).
    let e = stuck("<a>&#x1G;</a>");
    assert_eq!(e.offset, 3);
    assert_eq!(e.found, Some(b'G'));
    let s = bytes(&e);
    assert!(s.contains(b'0') && s.contains(b'9') && s.contains(b';'));
    assert!(s.contains(b'a') && s.contains(b'f') && s.contains(b'A') && s.contains(b'F'));
    assert!(!s.contains(b'G'));

    // Text outside the document element: the top level has no text token, and it
    // expects markup only.
    for trap in ["\"", "'", "text", "&amp;"] {
        let e = stuck(trap);
        assert_eq!(e.offset, 0, "{trap:?}");
        assert!(bytes(&e).contains(b'<') && !bytes(&e).contains(trap.as_bytes()[0]), "{trap:?}");
    }

    // An unterminated value: the complaint points at the quote, and a `>` is the
    // value's, so it is the input's end that is found; a `<` kills.
    let e = stuck("<a b=\"c>");
    assert_eq!((e.offset, e.found), (5, None));
    let e = stuck("<a b=\"c<");
    assert_eq!((e.offset, e.found), (5, Some(b'<')));

    // An unterminated comment: `<` opens a tag, and a name can't hold `!`.
    let e = stuck("<!-- unterminated");
    assert_eq!((e.offset, e.found), (1, Some(b'!')));

    // Ending inside an element names how deep it ended, on this tier.
    assert_eq!(emitted("<a><b>"), Err(ModedLexError::Unclosed { depth: 2 }));
    // A close at the top level is stuck rather than popping nothing: `</` is content's.
    assert_eq!(stuck("</a>").offset, 1);
}

/// What the modes are for: text reads exactly, and DOCTYPE is skipped. Every tier sees
/// these documents, through DOCS; this pins what the events say.
#[test]
fn text_is_exact_and_a_doctype_is_skipped() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let texts = |doc: &str| -> Vec<String> {
        let xml = xml();
        let mut ev = xml.events(doc);
        let mut out = Vec::new();
        while let Some(e) = ev.next_event().unwrap() {
            if let Event::Text(t) = e {
                out.push(t.into_owned());
            }
        }
        out
    };
    assert_eq!(texts("<a>say \"hi\"</a>"), ["say \"hi\""]);
    assert_eq!(texts("<a>it's</a>"), ["it's"]);
    assert_eq!(texts("<a>x > y</a>"), ["x > y"]);
    assert_eq!(texts("<a>  two  spaces\n</a>"), ["  two  spaces\n"]);
    assert_eq!(texts("<a>\n  <b/>\n</a>"), ["\n  ", "\n"]);
    assert_eq!(texts("<a>x &amp; 'y'</a>"), ["x & 'y'"]);

    for doc in [
        "<!DOCTYPE a><a/>",
        "<!DOCTYPE a SYSTEM \"x>y\"><a/>",
        "<!DOCTYPE a [<!ENTITY e \"]>\"><!-- ]> --><?p ]> ?><!ELEMENT a ANY>]><a/>",
        "<?xml version=\"1.0\"?><!-- c --><!DOCTYPE a><!-- d --><a/>",
    ] {
        let xml = xml();
        let mut ev = xml.events(doc);
        let mut starts = 0;
        while let Some(e) = ev.next_event().unwrap_or_else(|e| panic!("{doc}: {e}")) {
            starts += matches!(e, Event::StartTag { .. }) as usize;
        }
        assert_eq!(starts, 1, "{doc}");
        by_grammar.validate(doc).unwrap_or_else(|e| panic!("{doc}: {e}"));
    }

    for doc in ["<!DOCTYPE a><!DOCTYPE b><a/>", "<a/><!DOCTYPE a>"] {
        let xml = xml();
        let mut ev = xml.events(doc);
        let walked = loop {
            match ev.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        assert!(walked.is_err(), "{doc}");
        assert!(by_grammar.validate(doc).is_err(), "{doc}");
    }
}

/// `--` placement in comments, `]]` in CDATA, `?` in PIs: decided by
/// the token definitions, including the trailing runs before the close
/// (content `]`, `arr[1]`, `??` are all legal; XML 1.0 §2.5 forbids
/// `--` anywhere inside a comment, including trailing `--->`).
#[test]
fn comment_cdata_pi_boundaries() {
    // Legal: dashes that never sit adjacent or end in `--->`.
    for doc in [
        "<!-- x --><a/>",
        "<!-- - --><a/>",
        "<!--a- --><a/>",
        "<!-- - - - --><a/>",
        "<a><!--a- --></a>",
        "<!--\ttab\tbody\t--><a/>",
    ] {
        assert!(emitted(doc).is_ok(), "{doc:?} must lex");
        assert_eq!(walk_all(&xml(), doc), Ok(()), "{doc:?} must walk");
    }
    // Illegal: `--` inside a comment body, including trailing `--->`.
    for doc in ["<!-- -- -->", "<a><!-- x -- y --></a>", "<!--a---><a/>", "<!-- - - - ---><a/>", "<a><!--a---></a>"] {
        assert!(
            walk_all(&xml(), doc).is_err(),
            "{doc:?} contains `--` and must be rejected"
        );
    }

    // CDATA: `]]` alone never closes; trailing `]` runs are content.
    for doc in [
        "<a><![CDATA[]]></a>",
        "<a><![CDATA[a]]b]]></a>",
        "<a><![CDATA[a]]]b]]></a>",
        "<a><![CDATA[x]]]></a>",
        "<a><![CDATA[]]]]></a>",
        "<a><![CDATA[arr[1]]]></a>",
        "<a><![CDATA[]]]]>x</a>",
    ] {
        assert!(emitted(doc).is_ok(), "{doc:?} must lex");
        assert_eq!(walk_all(&xml(), doc), Ok(()), "{doc:?} must walk");
    }
    // Unterminated (the close never comes) degrades and fails
    // structurally; `]]>` can never appear *inside* the content.
    assert!(walk_all(&xml(), "<a><![CDATA[a]]</a>").is_err());
    // XML forbids `]]>` in text. The lexer can't see it, since longest match would only
    // split the run, and the walk doesn't look: this is accepted, as quick-xml does.
    assert_eq!(walk_all(&xml(), "<a><![CDATA[a]]]>b]]>c]]></a>"), Ok(()));

    // PIs: `?` runs are content until a `?` meets `>`.
    for doc in [
        "<?a?>",
        "<?a?b?>",
        "<?a???>",
        "<?a ??? b?>",
        "<?xml version=\"1.0\"?>",
    ] {
        assert!(emitted(doc).is_ok(), "{doc:?} must lex");
    }
    assert_eq!(
        xml().dom("<a><?x?y???></a>").unwrap().root.name,
        "a",
        "trailing ? runs close at the first ?>"
    );
}

// ---------------------------------------------------------------------
// Round trip

/// print∘lex over the corpus is the identity on token streams, and
/// print is idempotent. Printing is value-normalizing: whitespace
/// between tokens collapses to the single separator byte, so the
/// printed text is not the source text.
#[test]
fn print_lex_round_trips() {
    for input in DOCS.iter().chain(TRAPS.iter()) {
        let Ok(spans) = parso_xml::grammar::lex(input) else { continue };
        let printed = print_tokens(input, &spans).expect("a lexed document prints");
        let relexed = parso_xml::grammar::lex(&printed).unwrap_or_else(|e| {
            panic!("printed output must lex: {input:?} -> {printed:?}: {e}")
        });
        // The separator shifts byte starts by construction; the token
        // sequence (kind, length) is the identity.
        let shape = |v: &[parso_core::lex::Spanned]| {
            v.iter().map(|s| (s.kind, s.len)).collect::<Vec<_>>()
        };
        assert_eq!(
            shape(&spans),
            shape(&relexed),
            "round trip on {input:?} via {printed:?}"
        );
        // Idempotent: printing the re-lexed spans changes nothing.
        assert_eq!(Some(printed.clone()), print_tokens(&printed, &relexed));
    }
}

/// The documented normalization, in the flesh: whitespace inside a tag collapses to
/// one separator, and text and token-internal whitespace come back exactly.
#[test]
fn printing_normalizes_tags_and_keeps_text() {
    let doc = "<a   b = 'c'  >x   y\t\tz</a  >";
    assert_eq!(
        print_tokens(doc, &parso_xml::grammar::lex(doc).unwrap()).unwrap(),
        "<\ta\tb\t=\t'c'\t>x   y\t\tz</\ta\t>",
    );
    let doc = "<a b=\"x  y\"/>";
    assert!(print_tokens(doc, &parso_xml::grammar::lex(doc).unwrap()).unwrap().contains("\"x  y\""));
}

// ---------------------------------------------------------------------
// The event walk

#[test]
fn events_walk_the_document() {
    let xml = xml();
    let mut events = xml.events("<a x=\"1\" y='2'/>");
    assert_eq!(
        events.next_event().unwrap(),
        Some(Event::StartTag {
            name: "a",
            attrs: vec![
                parso_xml::Attr { name: "x", value: Cow::Borrowed("1") },
                parso_xml::Attr { name: "y", value: Cow::Borrowed("2") },
            ],
            self_closing: true,
        })
    );
    assert_eq!(events.next_event().unwrap(), None);
}

#[test]
fn text_runs_are_exact() {
    let xml = xml();
    fn collect<'d>(xml: &Xml, doc: &'d str) -> Vec<Event<'d>> {
        let mut out = Vec::new();
        let mut ev = xml.events(doc);
        while let Some(e) = ev.next_event().unwrap() {
            out.push(e);
        }
        out
    }
    let evs = collect(&xml, "<a>hello  world &amp; x = 5 y/z</a>");
    assert_eq!(evs.len(), 3); // StartTag, one Text, EndTag
    assert_eq!(
        evs[1],
        Event::Text(Cow::Owned("hello  world & x = 5 y/z".to_string()))
    );

    // An entity-free run borrows from the input (zero-copy).
    let doc = "<a>hello</a>";
    let mut ev = xml.events(doc);
    let _ = ev.next_event();
    match ev.next_event().unwrap() {
        Some(Event::Text(t)) => {
            assert!(matches!(t, Cow::Borrowed(_)));
            assert!(
                t.as_ptr() >= doc.as_ptr()
                    && t.as_ptr() < doc.as_ptr().wrapping_add(doc.len())
            );
        }
        other => panic!("{other:?}"),
    }

    // Whitespace around a run stays, and runs separated by markup are separate events.
    let evs = collect(&xml, "<a> x <b/> y </a>");
    assert_eq!(evs[1], Event::Text(Cow::Borrowed(" x ")));
    assert_eq!(evs[3], Event::Text(Cow::Borrowed(" y ")));

    // CDATA is raw character data — spaces intact, no decoding.
    let evs = collect(&xml, "<a><![CDATA[  a&b  ]]></a>");
    assert_eq!(evs[1], Event::Cdata("  a&b  "));
}

#[test]
fn attribute_values_decode_and_normalize() {
    let xml = xml();
    let mut events = xml.events("<a q=\"&amp;&quot;&apos;\" r='&#38;#38;' s=\"x\ty\"/>");
    match events.next_event().unwrap() {
        Some(Event::StartTag { attrs, .. }) => {
            assert_eq!(attrs[0].value, "&\"'");
            assert_eq!(attrs[1].value, "&#38;");
            assert_eq!(attrs[2].value, "x y"); // tab becomes one space
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn pi_events_split_target_and_data() {
    let xml = xml();
    let mut events = xml.events("<?xml version=\"1.0\" encoding=\"utf-8\"?><a/><?bare?>");
    assert_eq!(
        events.next_event().unwrap(),
        Some(Event::PI { target: "xml", data: "version=\"1.0\" encoding=\"utf-8\"" })
    );
    assert!(matches!(
        events.next_event().unwrap(),
        Some(Event::StartTag { name: "a", self_closing: true, .. })
    ));
    assert_eq!(
        events.next_event().unwrap(),
        Some(Event::PI { target: "bare", data: "" })
    );
    assert_eq!(events.next_event().unwrap(), None);
}

// ---------------------------------------------------------------------
// DOM

#[test]
fn dom_captures_mixed_content() {
    let doc = "<r id=\"1\">text <b bold=\"yes\">bold</b> tail <c/><![CDATA[raw]]></r>";
    let dom = xml().dom(doc).unwrap();
    assert_eq!(dom.root.name, "r");
    assert_eq!(dom.root.attrs.len(), 1);
    let names: Vec<&str> = dom
        .root
        .children
        .iter()
        .map(|c| match c {
            parso_xml::Node::Element(e) => e.name,
            parso_xml::Node::Text(t) => t.as_ref(),
        })
        .collect();
    assert_eq!(names, vec!["text ", "b", " tail ", "c", "raw"]);
}

#[test]
fn dom_borrows_from_the_input() {
    let doc = "<a><b x=\"y\"/></a>";
    let dom = xml().dom(doc).unwrap();
    assert!(dom.root.name.as_ptr() >= doc.as_ptr(), "names borrow");
}

#[test]
fn free_entry_points_agree_with_the_handle() {
    for doc in DOCS {
        let owned = parso_xml::dom(doc).unwrap();
        let handled = xml().dom(doc).unwrap();
        assert_eq!(owned, handled, "divergence on {doc:?}");
    }
}

// ---------------------------------------------------------------------
// Well-formedness: the walker's own stack

#[test]
fn wellformedness_errors_carry_offsets() {
    let cases: &[(&str, usize, &str)] = &[
        ("<a></b>", 3, "expected `</a>`, found `</b>`"),
        ("<a><b></a></b>", 6, "expected `</b>`, found `</a>`"),
        ("<a b=\"1\" b=\"2\"/>", 9, "attribute `b` given twice"),
        ("<a><a><a>", 9, "the input ends inside element `a`"),
        ("<a>", 3, "the input ends inside element `a`"),
        ("</a>", 1, "expected '>'"),
        ("<a/></a>", 4, "content after the document element"),
        ("<a/>tail", 4, "expected"),
        ("<![CDATA[x]]><a/>", 1, "found `!`"),
        ("<a/><![CDATA[x]]>", 4, "content after the document element"),
        ("<a b>", 4, "expected '=' after an attribute name"),
        ("<a b=>", 5, "expected a quoted value"),
        ("<a b=c>", 5, "expected a quoted value"),
        ("", 0, "expected an element, found end of input"),
    ];
    for (input, offset, needle) in cases {
        let err = walk_all(&xml(), input).unwrap_err();
        assert_eq!(err.offset(), Some(*offset), "offset on {input:?}: {err}");
        assert!(
            err.to_string().contains(needle),
            "message on {input:?}: {err}"
        );
        assert!(
            err.to_string().contains(&format!("byte {offset}")),
            "house format on {input:?}: {err}"
        );
    }
}

#[test]
fn lex_failures_pass_through_with_expected_sets() {
    let err = walk_all(&xml(), "<a>&nbsp;</a>").unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("byte 3") && text.contains("found `n`") && text.contains("expected"),
        "got: {text}"
    );
    assert_eq!(err.offset(), Some(3));
}

#[test]
fn nesting_limit_guards_untrusted_input() {
    let xml = xml();
    let ok = format!("<r>{}{}</r>", "<a>".repeat(100), "</a>".repeat(100));
    assert!(walk_all(&xml, &ok).is_ok());
    let deep = format!("{}{}", "<a>".repeat(200), "</a>".repeat(200));
    let err = walk_all(&xml, &deep).unwrap_err();
    assert!(err.to_string().contains("nesting past the limit of 128"), "got: {err}");
    let generous = Xml::with_limits(parso_xml::Limits::depth(300));
    assert!(walk_all(&generous, &deep).is_ok());
    // The DOM builder is iterative but its consumers are not: the same
    // limit governs dom().
    assert!(generous.dom(&deep).is_ok());
    assert!(xml.dom(&deep).is_err());
}

// ---------------------------------------------------------------------
// Verdict parity: the walk vs the grammar path

/// Every malformed input (and every well-formed one) gets the same
/// verdict from the streaming walk and the grammar path (parse plus the
/// reductions' context-sensitive checks). This is the discipline that
/// keeps the two paths one language.
#[test]
fn event_walk_and_grammar_path_agree_on_every_verdict() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let xml = xml();
    for input in DOCS.iter().chain(TRAPS.iter()) {
        let walked = walk_all(&xml, input).is_ok();
        let grammared = by_grammar.validate(input).is_ok();
        assert_eq!(
            walked, grammared,
            "accept/reject divergence on {input:?}: walk={walked}"
        );
    }
    // Agreeing is not enough, since what the paths share they get wrong
    // together: a document reads and a trap doesn't.
    for input in DOCS {
        assert!(walk_all(&xml, input).is_ok(), "{input:?}");
    }
    for input in TRAPS {
        assert!(walk_all(&xml, input).is_err(), "{input:?}");
    }
    // The nesting limit is the handle's, so both paths hold to it: at the
    // limit both read, one past it neither does.
    for (limit, depth) in [(128, 128), (128, 129), (3, 3), (3, 4), (1, 1), (1, 2)] {
        let xml = Xml::with_limits(parso_xml::Limits::depth(limit as usize));
        let by_grammar = parso_xml::grammar::XmlGrammar::with_limits(parso_xml::Limits::depth(limit as usize)).unwrap();
        let doc = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        let walked = walk_all(&xml, &doc).is_ok();
        assert_eq!(walked, depth <= limit as usize, "limit {limit}, depth {depth}");
        assert_eq!(by_grammar.validate(&doc).is_ok(), walked, "limit {limit}, depth {depth}");
        // An empty element opens nothing.
        let flat = format!("{}<b/>{}", "<a>".repeat(limit as usize), "</a>".repeat(limit as usize));
        assert!(walk_all(&xml, &flat).is_ok() && by_grammar.validate(&flat).is_ok(), "limit {limit}");
    }
}

/// The DOM and the event stream are one language too, and the grammar
/// path's LR errors render the vocabulary through the labels.
#[test]
fn grammar_errors_name_what_was_expected() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let xml = xml();
    let err = by_grammar.validate("<a b>").unwrap_err().to_string();
    // The `=` has a label now, the words the walks' steps say, so the
    // grammar path and the walks name it alike.
    assert!(
        err.contains("expected '=' after an attribute name, found `>`"),
        "got: {err}"
    );
    let err = by_grammar.validate("<a b=>").unwrap_err().to_string();
    assert!(
        err.contains("expected a double-quoted value or a single-quoted value, found `>`"),
        "got: {err}"
    );
    // Text at the top level has no token now, so the scan refuses it first.
    let err = by_grammar.validate("tail<a/>").unwrap_err().to_string();
    assert!(err.contains("byte 0") && err.contains("found `t`"), "got: {err}");
    for doc in DOCS {
        assert_eq!(xml.dom(doc).is_ok(), by_grammar.validate(doc).is_ok(), "on {doc:?}");
    }
}

/// The grammar path's errors are at the byte of the whole input: the
/// token the LR walk refused, read from the scanner's own spans, and the
/// input's end where the grammar wanted more. A byte order mark is
/// passed over, and the same bytes after it refuse at the same bytes.
#[test]
fn grammar_errors_are_at_the_byte_of_the_whole_input() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let bom = "\u{FEFF}";
    for (shift, mark) in [(0, ""), (3, bom)] {
        // The token refused, and what it was.
        let err = by_grammar.validate(&format!("{mark}<a b>")).unwrap_err();
        assert_eq!(err.offset(), Some(shift + 4), "{err}");
        assert_eq!(err.found(), Some(&Found::Text(">".into())), "{err}");
        let err = by_grammar.validate(&format!("{mark}<a b=\"c\" x=>")).unwrap_err();
        assert_eq!(err.offset(), Some(shift + 11), "{err}");
        // The input's end, where more was wanted.
        let err = by_grammar.validate(&format!("{mark}<a><b>")).unwrap_err();
        assert_eq!(err.offset(), Some(shift + 6), "{err}");
        assert_eq!(err.found(), Some(&Found::End), "{err}");
        assert!(matches!(err.kind(), ErrorKind::Eof { .. }), "{err}");
        let err = by_grammar.validate(&format!("{mark}<a b=")).unwrap_err();
        assert_eq!(err.offset(), Some(shift + 5), "{err}");
        assert!(matches!(err.kind(), ErrorKind::Eof { .. }), "{err}");
        // The scan's own refusal, at its byte of the whole input.
        let err = by_grammar.validate(&format!("{mark}<a/>tail")).unwrap_err();
        assert_eq!(err.offset(), Some(shift + 4), "{err}");
        assert!(err.to_string().contains("found `t`"), "{err}");
    }
}

// ---------------------------------------------------------------------
// The grammar path's semantic checks: which fault, and how deep

/// The findings of `validate`'s checks over the reductions, which carry
/// no offsets: the kinds the event walks report at a byte.
fn duplicate(name: &str) -> ErrorKind {
    ErrorKind::Duplicate { what: "attribute", name: name.to_string(), first: None }
}

fn mismatched(open: &str, found: &str) -> ErrorKind {
    ErrorKind::Syntax {
        expected: Expected::Names(vec![format!("`</{open}>`").into()]),
        found: Found::Text(format!("</{found}>")),
        contexts: Vec::new(),
    }
}

fn no_pi_target() -> ErrorKind {
    ErrorKind::Syntax { expected: "a processing instruction's target".into(), found: "none".into(), contexts: Vec::new() }
}

fn no_character(reference: &str) -> ErrorKind {
    ErrorKind::Syntax { expected: "a reference to a character".into(), found: Found::Text(reference.to_string()), contexts: Vec::new() }
}

fn too_deep(limit: usize) -> ErrorKind {
    ErrorKind::Limit { what: "nesting", limit }
}

/// A document of several faults is refused for one, pinned: every name
/// check over the whole document before any value or depth check; among
/// names, a tag's duplicate attributes before its end tag, its end tag
/// before its contents, and its contents in order; among values and
/// depth, one walk in document order, an element's depth at its close
/// before what it holds. Each fault alone is the anchor it is held to.
#[test]
fn semantic_faults_keep_their_priority() {
    let cases: &[(&str, usize, ErrorKind)] = &[
        // Each fault alone, at the nesting limit the cases below use.
        ("<a><??></a>", 128, no_pi_target()),
        ("<a b=\"&#xD800;\"/>", 128, no_character("&#xD800;")),
        ("<a x=\"1\" x=\"2\"/>", 128, duplicate("x")),
        ("<a></b>", 128, mismatched("a", "b")),
        ("<a><b></b></a>", 1, too_deep(1)),
        ("<a><b><c></c></b></a>", 2, too_deep(2)),
        // Names before values and depth, wherever in the document each stands.
        ("<a><??><b y=\"1\" y=\"2\"/></a>", 128, duplicate("y")),
        ("<a><b y=\"1\" y=\"2\"></b></a>", 1, duplicate("y")),
        // A tag's duplicate attributes before its end tag, and its end
        // tag before its contents.
        ("<a x=\"1\" x=\"2\"></b>", 128, duplicate("x")),
        ("<a><b x=\"1\" x=\"2\"></b></c>", 128, mismatched("a", "c")),
        // Contents in order, whichever fault each child has.
        ("<a><b x=\"1\" x=\"2\"></b><c></d></a>", 128, duplicate("x")),
        ("<a><c></d><b x=\"1\" x=\"2\"></b></a>", 128, mismatched("c", "d")),
        // Values and depth in one walk: document order, an element's
        // depth at its close before what it holds.
        ("<a b=\"&#xD800;\"><??></a>", 128, no_character("&#xD800;")),
        ("<a b=\"ok &amp; &#38; &#xD800;\"/>", 128, no_character("&#xD800;")),
        ("<a><??><b><c>&#xD800;</c></b></a>", 2, no_pi_target()),
        ("<a><b><c><??></c></b></a>", 2, too_deep(2)),
    ];
    for (input, limit, want) in cases {
        let by_grammar = parso_xml::grammar::XmlGrammar::with_limits(Limits::depth(*limit)).unwrap();
        let err = by_grammar.validate(input).expect_err(&format!("{input:?} is accepted"));
        assert_eq!(err.kind(), want, "on {input:?}");
    }
}

/// The summaries a parse's reductions fold into keep the walk's own
/// findings. A depth finding stands at its element's close against the
/// values around it: after the tag's own attribute values, before what
/// the element holds, after an outer tag's values. Each tag's names are
/// its own, though an outer tag is reduced only after all it holds. And
/// the duplicate named is the walks': of sixteen distinct names, a pair
/// past them and then one of the first again, the last — looked for
/// among the first before it over the whole tag, before the set looks
/// past them — where the pair alone is the set's finding.
#[test]
fn summary_findings_order_depth_with_values_and_name_as_the_walk_does() {
    let xml = xml();
    for (input, limit, want) in [
        ("<a><b t=\"&#xD800;\"></b></a>", 1, no_character("&#xD800;")),
        ("<a><??><b><c/></b></a>", 2, no_pi_target()),
        ("<a><b t=\"1\"><??></b></a>", 1, too_deep(1)),
        ("<a t=\"&#xD800;\"><b></b></a>", 1, no_character("&#xD800;")),
    ] {
        let by_grammar = parso_xml::grammar::XmlGrammar::with_limits(Limits::depth(limit)).unwrap();
        let err = by_grammar.validate(input).expect_err(&format!("{input:?} is accepted"));
        assert_eq!(err.kind(), &want, "on {input:?}");
    }
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    by_grammar.validate("<c q=\"1\"><c q=\"2\"/></c>").unwrap();
    assert_eq!(by_grammar.validate("<c q=\"1\"><c p=\"2\" p=\"3\"/></c>").unwrap_err().kind(), &duplicate("p"));
    let mut doc = String::from("<r");
    for i in 0..16 {
        doc.push_str(&format!(" a{i}='1'"));
    }
    let pair_then_first = format!("{doc} q='1' q='2' a0='3'/>");
    assert!(walk_all(&xml, &pair_then_first).unwrap_err().to_string().contains("attribute `a0` given twice"));
    assert_eq!(by_grammar.validate(&pair_then_first).unwrap_err().kind(), &duplicate("a0"));
    let pair_alone = format!("{doc} q='1' q='2'/>");
    assert!(walk_all(&xml, &pair_alone).unwrap_err().to_string().contains("attribute `q` given twice"));
    assert_eq!(by_grammar.validate(&pair_alone).unwrap_err().kind(), &duplicate("q"));
}

/// Ten thousand elements deep, validated on a 1 MiB stack: the semantic
/// checks fold summaries from the reductions without recursion. One
/// element deeper is the limit's refusal, and a name fault at the
/// bottom is still found.
#[test]
fn deep_documents_validate_on_a_small_stack() {
    parso_test_support::small(|| {
        let depth = 10_000;
        let by_grammar = parso_xml::grammar::XmlGrammar::with_limits(Limits::depth(depth)).unwrap();
        let nested = |open: usize, innermost: &str, close: usize| {
            format!("{}{innermost}{}", "<a>".repeat(open), "</a>".repeat(close))
        };
        by_grammar.validate(&nested(depth, "", depth)).unwrap();
        let err = by_grammar.validate(&nested(depth + 1, "", depth + 1)).unwrap_err();
        assert_eq!(err.kind(), &too_deep(depth), "{err}");
        // The innermost `a` closed as a `b`, under ten thousand others.
        let err = by_grammar.validate(&nested(depth, "</b>", depth - 1)).unwrap_err();
        assert_eq!(err.kind(), &mismatched("a", "b"), "{err}");
    });
}

/// An entity-free run is the input's bytes and must borrow, whatever whitespace it holds;
/// only an entity forces the owned build.
#[test]
fn text_borrowing_tiers() {
    use std::borrow::Cow;
    let xml = Xml::new();
    fn first_text<'a>(xml: &Xml, doc: &'a str) -> Cow<'a, str> {
        let mut ev = xml.events(doc);
        ev.next_event().unwrap(); // StartTag
        match ev.next_event().unwrap().unwrap() {
            Event::Text(t) => t,
            other => panic!("expected text, got {other:?}"),
        }
    }
    for doc in ["<a>hello brave new world</a>", "<a>hello  brave</a>", "<a>hello\tbrave\n</a>"] {
        let t = first_text(&xml, doc);
        assert!(matches!(t, Cow::Borrowed(_)), "entity-free text borrows, got {t:?}");
    }
    // Entities decode: owned.
    let t = first_text(&xml, "<a>hello &amp; brave</a>");
    assert!(matches!(t, Cow::Owned(_)), "entity builds");
    assert_eq!(t, "hello & brave");
    // Entity-FIRST runs decode too (the streaming differential caught
    // the probe swallowing a leading entity raw into the prefix).
    let t = first_text(&xml, "<a>&lt;tag&gt;</a>");
    assert!(matches!(t, Cow::Owned(_)), "entity-first run builds");
    assert_eq!(t, "<tag>");
}

/// An event as text, a borrowed one and an owned one alike.
fn render(ev: &Event<'_>) -> String {
    match ev {
        Event::StartTag { name, attrs, self_closing } => format!(
            "start {name} [{}] {:?}",
            attrs.iter().map(|a| format!("{}={}", a.name, a.value)).collect::<Vec<_>>().join(", "),
            self_closing
        ),
        Event::EndTag { name } => format!("end {name}"),
        Event::Text(t) => format!("text {t}"),
        Event::Comment(c) => format!("comment {c}"),
        Event::Cdata(c) => format!("cdata {c}"),
        Event::PI { target, data } => format!("pi {target}|{data}"),
    }
}

/// The resident walk's events, and the offset of its error if any.
fn resident(xml: &Xml, doc: &str) -> (Vec<String>, Option<usize>) {
    let (mut out, mut ev) = (Vec::new(), xml.events(doc));
    loop {
        match ev.next_event() {
            Ok(Some(e)) => out.push(render(&e)),
            Ok(None) => return (out, None),
            Err(e) => return (out, e.offset()),
        }
    }
}

/// The streaming walk's events over windows of `cs` bytes, grown where
/// a token is longer, and the offset of its error if any.
fn drive(xml: &Xml, doc: &str, cs: usize) -> (Vec<String>, Option<usize>) {
    let bytes = doc.as_bytes();
    let mut cur = xml.events_stream();
    let mut win_start = 0usize;
    let mut win_end = cs.min(bytes.len());
    let mut out = Vec::new();
    loop {
        let last = win_end == bytes.len();
        match cur.next_event_step(
            &bytes[win_start..win_end],
            win_start as u64,
            last,
        ) {
            Ok(EventStep::Event(e)) => out.push(render(&e)),
            Ok(EventStep::NeedInput { carry_from }) => {
                let grew = carry_from as usize == win_start;
                win_start = carry_from as usize;
                if grew {
                    win_end = (win_end + cs).min(bytes.len());
                } else {
                    win_end = (win_start + cs).max(win_end).min(bytes.len());
                }
            }
            Ok(EventStep::Done) => return (out, None),
            Err(e) => return (out, e.offset()),
        }
    }
}

#[test]
fn streaming_events_match_resident() {
    // The window-driven event pull (docs/streaming.md) must reproduce
    // the resident events exactly — event sequences (rendered
    // Cow-insensitively), verdicts, and error offsets — at every chunk
    // size, traps included.
    let xml = Xml::new();
    for doc in DOCS.iter().chain(TRAPS.iter()) {
        let (resident, resident_err) = resident(&xml, doc);
        for cs in [1usize, 2, 3, 7, 8, 9, 16, 64, 4096] {
            let streamed = drive(&xml, doc, cs);
            if resident_err.is_some() || streamed.1.is_some() {
                // Lazy vs batch error surfacing: the resident lexes
                // the whole document before its first event, the
                // stream emits until the stuck position — the parity
                // is the verdict and the offset.
                assert_eq!(
                    streamed.1, resident_err,
                    "{doc:?} at chunk {cs}"
                );
            } else {
                assert_eq!(
                    streamed.0, resident,
                    "{doc:?} at chunk {cs}"
                );
            }
        }
    }
}

#[test]
fn reader_wrapper_matches_resident() {
    // The library window driver over a Read source, against the
    // resident events — windows down to 64 bytes to hammer the pump,
    // the keep-slide, and the growth path.
    use std::io::Cursor;

    let xml = Xml::new();
    for doc in DOCS.iter().chain(TRAPS.iter()) {
        let (resident, resident_err) = resident(&xml, doc);
        for win in [64usize, 128, 1024, 8192] {
            let mut streamed = Vec::new();
            let mut err = None;
            let mut r =
                xml.events_reader(Cursor::new(doc.as_bytes())).with_window(win);
            loop {
                match r.next_event() {
                    Ok(Some(e)) => streamed.push(render(&e)),
                    Ok(None) => break,
                    Err(e) => {
                        err = e.offset();
                        break;
                    }
                }
            }
            if resident_err.is_some() || err.is_some() {
                assert_eq!(err, resident_err, "{doc:?} window {win}");
            } else {
                assert_eq!(streamed, resident, "{doc:?} window {win}");
            }
        }
    }
}

#[test]
fn reader_wrapper_grows_past_the_window() {
    // A token longer than the window with bytes still behind it must
    // grow, not livelock (the pump audit's find: growth fired only
    // at eof).
    use std::io::Cursor;
    let long = "<!-- ".to_string()
        + &"token longer than any window. ".repeat(12)
        + " -->";
    let doc = format!("<a>{long}<b/></a>");
    let xml = Xml::new();
    let mut r = xml
        .events_reader(Cursor::new(doc.as_bytes()))
        .with_window(64);
    let mut events = 0usize;
    while let Some(_ev) = r.next_event().unwrap() {
        events += 1;
    }
    assert_eq!(events, 4, "start, comment, self-closing start, end");
}

mod fixtures {
    include!("fixtures.rs");
}

#[test]
fn external_fixtures_walk_every_tier() {
    use fixtures::FIXTURES;
    // deser-xml's documents as INPUTS, our verdicts — every tier must
    // agree on each fixture's verdict, and accepted fixtures must
    // round-trip (print∘lex). Output is not compared against deser.

    let xml = Xml::new();
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for doc in FIXTURES {
        let lexed = xmllex::structural(doc).map(|s| {
            s.spans
                .iter()
                .zip(&s.kinds)
                .map(|(&(start, end), &k)| parso_core::lex::Spanned {
                    kind: k as usize,
                    start: start as usize,
                    len: (end - start) as usize,
                })
                .collect::<Vec<_>>()
        });
        let dommed = xml.dom(doc).is_ok();
        match &lexed {
            Ok(spans) => {
                // print ∘ lex round-trips.
                let printed = print_tokens(doc, spans).expect("a lexed document prints");
                assert!(
                    xmllex::structural(&printed).is_ok(),
                    "re-lex of printed fixtures must succeed"
                );
                // A document the DOM accepts must have walked at least
                // its root events; verdicts agree across tiers.
                // Tier-agreement: if the DOM accepted, the walk did
                // too. The walk can fail EARLIER than the DOM never
                // (same machine) — but a fragment the DOM accepts as
                // rootless must still have walked its events.
                assert!(
                    !dommed || xml.events(doc).next_event().is_ok(),
                    "dom accepted but the walk errors: {doc:?}"
                );
                accepted += 1;
            }
            Err(_) => {
                rejected += 1;
            }
        }
    }
    // The corpus is non-trivial: both verdicts occur.
    assert!(accepted > 5, "accepted {accepted}");
    assert!(rejected >= 1, "rejected {rejected}");
}

/// The scanner↔parser bridge runs at every `Xml::new` — this
/// format's mapping is declared (`terminal '<' = Open; …`) and proved
/// closed, so construction succeeding IS the proof, and a document
/// parses through it. (The print spellings are derived from the rules,
/// free vocabulary included — `\\`'s token is `Closing`, spelled
/// `</` — which core's compat tests hold.)
#[test]
fn the_bridge_proves_at_construction() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    by_grammar.validate("<e>text</e>").unwrap();
    assert!(by_grammar.validate("<e").is_err(), "an unclosed element refuses");
}

/// The tokens beneath the events: the batch the emitted scanner fills and the one the
/// byte engine fills a token at a time, which the walk reads where the scanner refuses
/// a document, are the same tokens on every document, and traps fail with the same
/// message. An input that ends inside a mode is the one split: a batch stops there
/// without an error so the walk can name the unclosed element, where `structural`
/// itself reports it.
#[test]
fn token_batches_agree_with_the_scanner() {
    use parso_core::read::{Batch, Reader};

    fn stream(batch: Batch<'_>) -> Result<Vec<(usize, u32, u32)>, String> {
        let mut cur = Reader::over(batch);
        let mut out = Vec::new();
        while let Some(t) = cur.peek() {
            out.push((t.kind as usize, t.start, t.start + t.len));
            cur.bump();
        }
        cur.is_done().map(|_| out).map_err(|e| e.to_string())
    }

    let reference = |d: &str| -> Result<Vec<(usize, u32, u32)>, String> {
        xmllex::structural_open(d)
            .map(|(s, _depth)| {
                s.spans
                    .iter()
                    .zip(&s.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start, end))
                    .collect()
            })
            .map_err(|e| parso_core::syntax::Lexing::into_syntax(e, d.len()).to_string())
    };

    let mut docs: Vec<&str> = DOCS.to_vec();
    docs.extend(TRAPS.iter().copied());
    docs.extend(crate::fixtures::FIXTURES.iter().copied());
    for d in &docs {
        let r = reference(d);
        let scan = stream(Batch::lexed_by(d, &xmllex::IR));
        assert_eq!(scan, r, "the byte engine's tokens must equal the scanner's: {d}");
        if let Ok((scanned, _open)) = xmllex::structural_open(d) {
            let batch = stream(Batch::new(d, scanned.spans, scanned.kinds));
            assert_eq!(batch, r, "a batch must hand out what it was filled with: {d}");
        }
    }
}

/// `parse_ast` rides the direct-coded tier, so it must match `Lr::parse`
/// on trees and on the errors it renders.
#[test]
fn parse_ast_matches_the_reference_tier() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let grammar = parso_xml::grammar::xml::grammar::grammar();
    let lr = parso_core::lr::Lr::try_compile(&grammar.checked(&parso_xml::grammar::xml::grammar::START).unwrap()).unwrap();
    let convert = |t: &parso_xml::grammar::XmlTok<'_>| -> &'static str {
        use parso_xml::grammar::XmlTok as T;
        match t {
            T::Name(_) => "Name",
            T::EndName(_) => "EndName",
            T::Text(_) => "Text",
            T::Entity(_) => "Entity",
            T::AttrDq(_) => "AttrDq",
            T::AttrSq(_) => "AttrSq",
            T::Comment(_) => "Comment",
            T::Cdata(_) => "Cdata",
            T::PI(_) => "PI",
            T::Doctype(name, _) => name,
        }
    };
    let (mut ok, mut bad) = (0, 0);
    let docs = [
        "<a/>",
        "<a></a>",
        "<a b=\"c\" d='e'>text &amp; more<!-- c --><![CDATA[x]]><?pi y?><f/></a>",
        "<a><b><c>deep</c></b></a>",
        "<a>",
        "</a>",
        "<a b=>",
        "<a b=\"c\"",
        "<a/><b/>",
        "text",
        "<a></b>",
        "<a><",
        "<>",
    ];
    for doc in docs {
        // The modes refuse some of these before a parser sees them, on both paths.
        let Ok(spans) = parso_xml::grammar::lex(doc) else {
            assert!(by_grammar.parse_ast(doc).is_err(), "{doc}");
            bad += 1;
            continue;
        };
        let tokens = by_grammar.map_tokens(doc, &spans).unwrap();
        match (by_grammar.parse_ast(doc), lr.parse(&convert, &tokens)) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a, b, "{doc}");
                ok += 1;
            }
            (Err(_), Err(_)) => bad += 1,
            (a, b) => panic!("{doc}: {:?} vs {:?}", a.is_ok(), b.is_ok()),
        }
    }
    assert!(ok >= 4 && bad >= 4, "{ok} {bad}");
}

/// What one token of lookahead decides in the grammar, and where it
/// doesn't. Regenerate with `UPDATE_GOLDEN=1 cargo test -p parso-xml
/// --test xml`; it moves only with a recorded reason.
#[test]
fn golden_parse_plan() {
    let grammar = parso_xml::grammar::xml::grammar::grammar();
    let dump = grammar.checked(&parso_xml::grammar::xml::grammar::START).unwrap().plan().dump();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write("tests/plan_golden_parse.txt", &dump).unwrap();
        return;
    }
    assert_eq!(dump, include_str!("plan_golden_parse.txt"));
}

// ---------------------------------------------------------------------
// What the walks once refused or let through

/// Every event of `doc` as the reader driver gives it, and its error.
fn read_all(events: parso_xml::ReaderEvents<&[u8]>) -> Result<Vec<String>, parso_xml::Error> {
    let mut events = events;
    let mut out = Vec::new();
    while let Some(e) = events.next_event()? {
        out.push(format!("{e:?}"));
    }
    Ok(out)
}

fn resident_all(xml: &Xml, doc: &str) -> Result<Vec<String>, parso_xml::Error> {
    let mut events = xml.events(doc);
    let mut out = Vec::new();
    while let Some(e) = events.next_event()? {
        out.push(format!("{e:?}"));
    }
    Ok(out)
}

/// A UTF-8 byte order mark before the document is passed over by every
/// path, and an error after it is at its byte of the whole input; it
/// was refused at byte 0.
#[test]
fn a_byte_order_mark_is_passed_over() {
    let xml = xml();
    let doc = "\u{FEFF}<?xml version=\"1.0\"?><a b=\"1\">t</a>";
    let plain = resident_all(&xml, &doc[3..]).unwrap();
    assert_eq!(resident_all(&xml, doc).unwrap(), plain);
    assert_eq!(read_all(xml.events_reader(doc.as_bytes()).with_window(64)).unwrap(), plain);
    assert!(xml.dom(doc).is_ok());
    assert!(parso_xml::grammar::XmlGrammar::new().unwrap().validate(doc).is_ok());
    // A window that holds less than the mark waits for the rest of it.
    let mut cur = xml.events_stream();
    assert!(matches!(cur.next_event_step(&doc.as_bytes()[..2], 0, false), Ok(parso_xml::EventStep::NeedInput { carry_from: 0 })));
    let bad = "\u{FEFF}<a></b>";
    let at = |e: parso_xml::Error| e.offset();
    assert_eq!(at(resident_all(&xml, bad).unwrap_err()), Some(6));
    assert_eq!(at(read_all(xml.events_reader(bad.as_bytes())).unwrap_err()), Some(6));
    // A mark that is not at the start is no whitespace.
    assert!(resident_all(&xml, "<a/>\u{FEFF}").is_err());
}

/// `>` is legal in an attribute's value, and was refused.
#[test]
fn a_greater_than_sign_reads_in_an_attribute_value() {
    let xml = xml();
    for doc in ["<a b=\"x>y\" c='>'/>", "<a b=\"->\"><c d='a>b'>t</c></a>"] {
        let resident = resident_all(&xml, doc).unwrap();
        assert_eq!(read_all(xml.events_reader(doc.as_bytes()).with_window(64)).unwrap(), resident, "{doc}");
        assert!(parso_xml::grammar::XmlGrammar::new().unwrap().validate(doc).is_ok(), "{doc}");
    }
    let root = xml.dom("<a b=\"x>y\"/>").unwrap().root;
    assert_eq!(root.attrs[0].value, "x>y");
    // `<` stays refused, as XML says.
    assert!(resident_all(&xml, "<a b=\"x<y\"/>").is_err());
}

/// The reader driver holds to the handle's nesting limit, as the
/// resident walk does; it did not.
#[test]
fn the_streaming_walk_holds_to_the_nesting_limit() {
    for (limit, depth) in [(3u32, 3usize), (3, 4), (1, 2)] {
        let xml = Xml::with_limits(parso_xml::Limits::depth(limit as usize));
        let doc = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        let resident = resident_all(&xml, &doc);
        let streamed = read_all(xml.events_reader(doc.as_bytes()));
        assert_eq!(streamed, resident, "limit {limit}, depth {depth}");
        assert_eq!(streamed.is_ok(), depth <= limit as usize);
    }
    let err = read_all(Xml::with_limits(parso_xml::Limits::depth(2)).events_reader(b"<a><b><c>".as_slice())).unwrap_err();
    assert_eq!(err.to_string(), "nesting past the limit of 2 at byte 6");
}

/// A tag of many attributes is held to one of each name by the three
/// paths alike, the duplicate found wherever it stands among them.
#[test]
fn many_attributes_are_one_of_each_name() {
    let xml = xml();
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let attrs = |n: usize| (0..n).map(|i| format!(" a{i}=\"{i}\"")).collect::<String>();
    for n in [3, 15, 16, 17, 400] {
        let fine = format!("<r{}/>", attrs(n));
        for (k, dup) in [(0, 0), (n - 1, 0), (n / 2, n - 1)] {
            let doc = format!("<r{} a{dup}=\"x\"{}/>", attrs(k + 1), &attrs(n)[attrs(k + 1).len()..]);
            let walked = walk_all(&xml, &doc).unwrap_err().to_string();
            assert!(walked.contains(&format!("a{dup}")), "{n} {k}: {walked}");
            assert_eq!(read_all(xml.events_reader(doc.as_bytes())).unwrap_err().to_string(), walked);
            assert!(by_grammar.validate(&doc).is_err());
        }
        assert!(walk_all(&xml, &fine).is_ok() && read_all(xml.events_reader(fine.as_bytes())).is_ok() && by_grammar.validate(&fine).is_ok());
    }
}

/// The reader driver's window grows only to its limit, and an event
/// longer than that is refused; it grew without end.
#[test]
fn the_reader_window_grows_to_its_limit_and_no_further() {
    let xml = xml();
    let doc = format!("<a>{}</a>", "x".repeat(1000));
    assert!(read_all(xml.events_reader(doc.as_bytes()).with_window(64).with_max_window(2048)).is_ok());
    let err = read_all(xml.events_reader(doc.as_bytes()).with_window(64).with_max_window(512)).unwrap_err();
    assert_eq!(err.to_string(), "bytes of an event past the limit of 512 at byte 3");
}

/// Bytes that are not UTF-8 are refused by the reader driver wherever a
/// token holds them: a surrogate, an overlong form, a code point past
/// U+10FFFF, a lone continuation byte. The lexer's classes take any byte
/// past ASCII, and the token's text was taken as UTF-8 with a panic.
#[test]
fn the_reader_refuses_bytes_that_are_not_utf8() {
    let xml = xml();
    let bad: [&[u8]; 4] = [b"\xed\xb4\xa9", b"\xe0\x93\xba", b"\xf4\xad\xa8\x91", b"\x80"];
    let places: [(&[u8], &[u8]); 8] = [
        (b"<", b"/>"),
        (b"<a>", b"</a>"),
        (b"<a x='", b"'/>"),
        (b"<a ", b"='1'/>"),
        (b"<a><!--", b"--></a>"),
        (b"<a><![CDATA[", b"]]></a>"),
        (b"<a><?p ", b"?></a>"),
        (b"<a></a", b">"),
    ];
    for bytes in bad {
        for (before, after) in places {
            let doc = [before, bytes, after].concat();
            for window in [64, 8192] {
                assert!(read_all(xml.events_reader(&doc[..]).with_window(window)).is_err(), "{doc:?}");
            }
        }
    }
    let said = read_all(xml.events_reader(&b"<a>\xed\xb4\xa9</a>"[..])).unwrap_err().to_string();
    assert_eq!(said, "syntax error at byte 3: expected UTF-8 text, found bytes that are not UTF-8");
}

// ---------------------------------------------------------------------
// The batch prototype: the events through the grammar's positioned actions

/// `grammar::events::build` runs the grammar's `semantics;` as a session over
/// the walk's own token batch, a token at a time, and stops after each
/// positioned action (`@opened`, `@dup`, `@start`, `@empty`, `@end`,
/// `@run_text`, `@run_entity`), which is where the walk emits an event.
/// What it makes is held to the walk here: the same events to the `Cow`
/// variant, in the same order, before the end or before the refusal; the
/// same verdict; and on a refusal the walk's own findings to the kind and
/// the byte, a refusal of shape to the byte (its words are the grammar's).
/// The production path is `Events` still; this is the prototype's ground.

/// The walk's events before its end or its refusal, and its error if any.
fn walked<'d>(xml: &Xml, doc: &'d str) -> (Vec<Event<'d>>, Option<Error>) {
    let mut out = Vec::new();
    let mut ev = xml.events(doc);
    loop {
        match ev.next_event() {
            Ok(Some(e)) => out.push(e),
            Ok(None) => return (out, None),
            Err(e) => return (out, Some(e)),
        }
    }
}

/// Whether a refusal is one of the walk's own findings, which the prototype
/// must make the same to the kind: an attribute named twice, the nesting
/// limit, an end tag that closes another element, a reference that names no
/// character, a processing instruction of no target, an element left open at
/// the end, the end before any element, and the scanner's own refusal (the
/// same error object by both). A refusal of shape is the grammar's, in the
/// grammar's words: there the two share the byte. A DOCTYPE the input ends
/// inside is the walk's own word too (`a DOCTYPE`), which the grammar has
/// no rule to say: its refusal there is of shape, at the same byte.
fn finding(kind: &ErrorKind) -> bool {
    match kind {
        ErrorKind::Duplicate { .. } | ErrorKind::Limit { .. } => true,
        ErrorKind::Eof { open: Some(open), .. } => open.what.starts_with("element"),
        ErrorKind::Eof { expected: Expected::Names(names), open: None } => names.len() == 1 && names[0] == "an element",
        ErrorKind::Syntax { expected, found, contexts } => {
            contexts.is_empty()
                && match expected {
                    Expected::Rule(rule) => rule == "a processing instruction's target" || rule == "a reference to a character",
                    Expected::Names(names) => {
                        names.len() == 1 && names[0].starts_with("`</") && names[0].ends_with(">`") && matches!(found, Found::Text(_))
                    }
                    Expected::Bytes(_) => matches!(found, Found::Byte(_)),
                    _ => false,
                }
        }
        _ => false,
    }
}

/// The prototype's reading of `doc` under `limit` must be the walk's: its
/// events, its verdict, and its refusal's byte and, where the walk's is a
/// finding, its kind.
fn assert_agree(doc: &str, limit: usize) {
    let (events, err) = walked(&Xml::with_limits(Limits::depth(limit)), doc);
    let made = build(doc, limit as u32);
    let shown = || format!("{doc:?} (limit {limit})");
    match (err, made.result) {
        (None, Ok(())) => assert_eq!(events, made.events, "the events on {}", shown()),
        (None, Err(e)) => panic!("the walk reads {}, the prototype refuses it: {e}\n  walk: {events:?}\n  made: {:?}", shown(), made.events),
        (Some(e), Ok(())) => panic!("the walk refuses {} ({e}), the prototype reads it\n  walk: {events:?}\n  made: {:?}", shown(), made.events),
        (Some(e), Err(mine)) => {
            assert_eq!(events, made.events, "the events before the refusal on {}: {e} vs {mine}", shown());
            assert_eq!(e.offset(), mine.offset(), "the refusal's byte on {}: {e} vs {mine}", shown());
            if finding(e.kind()) {
                assert_eq!(e.kind(), mine.kind(), "the finding on {}: {e} vs {mine}", shown());
            }
        }
    }
}

/// Every document, every trap and every external fixture: the prototype is
/// the walk, event for event and refusal for refusal.
#[test]
fn the_batch_prototype_agrees_with_the_walk_on_the_corpus() {
    for doc in DOCS.iter().chain(TRAPS.iter()).copied().chain(fixtures::FIXTURES.iter().copied()) {
        assert_agree(doc, 128);
    }
}

/// Runs and references in every order, attributes of both quotes with
/// entities and whitespace, a duplicate at the name before its value is
/// decoded, a bad reference in a value before and after a duplicate, end
/// tags that close another element, markup before the root and after it,
/// empty and self-closing tags, a DOCTYPE with a subset and one left open,
/// a processing instruction of no target, references naming no character
/// in a run's first piece and a later one.
#[test]
fn the_batch_prototype_agrees_on_the_focused_shapes() {
    for doc in [
        "<a>x</a>",
        "<a>&amp;</a>",
        "<a>x&amp;</a>",
        "<a>&amp;x</a>",
        "<a>x&amp;y&#65;z&#x26;w</a>",
        "<a>&lt;tag&gt;</a>",
        "<a> </a>",
        "<a>\t\n </a>",
        "<a>1<b/>2</a>",
        "<a>1&amp;<b/>&lt;2</a>",
        "<r>text <b>bold</b> tail <c/> end</r>",
        "<a>lead &#65; tail</a>",
        "<a>x<![CDATA[y]]>z</a>",
        "<a x=\"1\" y='2'/>",
        "<a x=\"\" y=''/>",
        "<a x=\"&#38;&#x26;&amp;&lt;&gt;&quot;&apos;\"/>",
        "<a x=\"a\tb\nc\r\"/>",
        "<a x=\"x>y\"/>",
        "<a x=\"  padded  \"/>",
        "<a b=\"1\" b=\"2\"/>",
        "<a b=\"&#xD800;\" b=\"x\"/>",
        "<a b=\"x\" b=\"&#xD800;\"/>",
        "<a b=\"&#xD800;\" c=\"x\"/>",
        "<a b=\"x\" c=\"&#xD800;\"/>",
        "<a b='&#xDFFF;' b='1'/>",
        "<a x=\"1\" x=\"2\" y=\"3\"/>",
        "<a x=\"1\" y=\"2\" x=\"3\"/>",
        "<a x=\"1\" y=\"&#xD800;\" x=\"3\"/>",
        "<a b b>",
        "<a b=\"1\" b=\"2\" b>",
        "<a><b></c></a>",
        "<a><b></b></c>",
        "<a><b/><c/></a></b>",
        "<a>text<b>x</b></a>",
        "<!-- c --><?p d?><a><!-- e --><![CDATA[f]]><?g h?></a><!-- i --><?j k?>",
        "<a/>",
        "<a></a>",
        "<a><b/><c></c></a>",
        "<a ></a >",
        "<a\tb='1'\n/>",
        "<!DOCTYPE a><a/>",
        "<!DOCTYPE a [<!-- x -->]><a/>",
        "<!DOCTYPE a [",
        "<!DOCTYPE a",
        "<? x?><a/>",
        "<a><? x?><b/></a>",
        "<a><??></a>",
        "<a>&#xD800;</a>",
        "<a>x&#xD800;</a>",
        "<a>&#1114112;y</a>",
        "<a>x&#110000;y</a>",
    ] {
        assert_agree(doc, 128);
    }
}

/// The end of the input at every byte boundary of every document and every
/// trap: the walk's events before it, and its word for what it ends inside,
/// the prototype's too — a start tag whose `>` is the last byte, a run that
/// runs to the end, a child's end tag whole, a tag cut in its attributes, an
/// end tag cut in its name, a reference cut, a comment cut.
#[test]
fn the_batch_prototype_agrees_at_every_prefix_of_the_corpus() {
    for doc in DOCS.iter().chain(TRAPS.iter()).copied().chain(fixtures::FIXTURES.iter().copied()) {
        for end in 0..=doc.len() {
            if doc.is_char_boundary(end) {
                assert_agree(&doc[..end], 128);
            }
        }
    }
}

/// A byte order mark is passed over, and a refusal after it is at its byte
/// of the whole input: the mark's bytes are not the prototype's offsets'.
#[test]
fn the_batch_prototype_agrees_under_a_byte_order_mark() {
    let bom = "\u{FEFF}";
    for doc in [
        "<a/>",
        "<a>x</a>",
        "<a b=\"1\">&amp;x</a>",
        "<a b>",
        "<a></b>",
        "<a>",
        "<a>x",
        "<a><b/>",
        "<a>&nbsp;</a>",
        "<a b=\"1\" b>",
        "<a><a><a>",
    ] {
        assert_agree(&format!("{bom}{doc}"), 128);
        let plain = build(doc, 128);
        let text = format!("{bom}{doc}");
        let marked = build(&text, 128);
        assert_eq!(marked.events, plain.events, "{doc:?}");
        if let (Err(a), Err(b)) = (plain.result, marked.result) {
            assert_eq!(b.offset(), a.offset().map(|at| at + bom.len()), "{doc:?}: {b}");
        }
    }
    // A mark that is not at the start is no whitespace.
    assert_agree("<a/>\u{FEFF}", 128);
}

/// The prototype holds to the handle's nesting limit as the walk does: at
/// the limit both read, one past it neither does, the refusal at the `<`
/// that trips it; an empty element opens nothing; and a name fault under a
/// tag too deep is the limit's, as the walk finds the depth first.
#[test]
fn the_batch_prototype_holds_to_the_nesting_limit() {
    for limit in [1usize, 2, 3, 128] {
        for depth in [0, limit, limit + 1] {
            let doc = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
            assert_agree(&doc, limit);
        }
        let flat = format!("{}<b/>{}", "<a>".repeat(limit), "</a>".repeat(limit));
        assert_agree(&flat, limit);
        let deep_wrong = format!("{}<b></c>{}", "<a>".repeat(limit), "</a>".repeat(limit));
        assert_agree(&deep_wrong, limit);
        let deep_bad = format!("{}<b x=\"&#xD800;\"/>{}", "<a>".repeat(limit), "</a>".repeat(limit));
        assert_agree(&deep_bad, limit);
        let deep_dup = format!("{}<b x=\"1\" x=\"2\"/>{}", "<a>".repeat(limit), "</a>".repeat(limit));
        assert_agree(&deep_dup, limit);
    }
    // A deep stack cut at the end: the element left open is the innermost.
    assert_agree(&"<a>".repeat(200), 128);
    assert_agree(&format!("{}{}", "<a>".repeat(40), "</a>".repeat(39)), 128);
}

/// A tag of many attributes: a name among the first sixteen looked for over
/// the whole tag before the set looks past them, as the walk finds it, and
/// the one named again at the end refused at its byte by both.
#[test]
fn the_batch_prototype_finds_late_duplicates_as_the_walk_does() {
    let attrs = |n: usize| (0..n).map(|i| format!(" a{i}='1'")).collect::<String>();
    for n in [3usize, 15, 16, 17, 400] {
        let fine = format!("<r{}/>", attrs(n));
        assert_agree(&fine, 128);
        for (k, dup) in [(0, 0), (n - 1, 0), (n / 2, n - 1)] {
            let doc = format!("<r{} a{dup}=\"x\"{}/>", attrs(k + 1), &attrs(n)[attrs(k + 1).len()..]);
            assert_agree(&doc, 128);
        }
    }
    let mut doc = String::from("<r");
    for i in 0..16 {
        doc.push_str(&format!(" a{i}='1'"));
    }
    // Of sixteen distinct names, a pair past them and then one of the first
    // again: the last, looked for among the first over the whole tag; where
    // the pair stands alone, it is the set's finding.
    for tail in [" q='1' q='2' a0='3'/>", " q='1' q='2'/>", " q='1' a0='3' q='2'/>"] {
        let doc = format!("{doc}{tail}");
        assert_agree(&doc, 128);
        assert!(matches!(build(&doc, 128).result.unwrap_err().kind(), ErrorKind::Duplicate { .. }), "{doc}");
    }
}

/// An attribute's name that repeats and is not followed by `=`: the walk
/// says the duplicate at the name, before it reads the `=`. `@dup`'s rule is
/// the name alone, and the walk reduces a rule of one symbol as that symbol
/// is shifted, whatever stands after it — so the prototype says the
/// duplicate at the name too, where a missing `=` is the grammar's to
/// refuse only once the name is looked past. The events before are the
/// same, none here.
#[test]
fn a_duplicate_attribute_name_is_found_at_the_name_whatever_follows_it() {
    for (doc, at, name) in [
        ("<a b=\"1\" b>", 9, "b"),
        ("<a b=\"1\" b c=\"2\">", 9, "b"),
        ("<a b=\"1\" b", 9, "b"),
        ("<a b=\"1\" b  >", 9, "b"),
        ("\u{FEFF}<a b=\"1\" b>", 12, "b"),
        ("<a><b c='1' d='2' c='3'/></a>", 18, "c"),
        ("<a b=\"1\" b=\"2\"/>", 9, "b"),
        ("<a b=\"1\" b=\"x\">t</a>", 9, "b"),
        ("<a b='1' b='&#xD800;'/>", 9, "b"),
        ("<a b=\"1\" b=\"2\" b>", 9, "b"),
    ] {
        let (events, err) = walked(&xml(), doc);
        let err = err.unwrap_or_else(|| panic!("{doc:?} is refused by the walk"));
        assert_eq!(err.kind(), &ErrorKind::Duplicate { what: "attribute", name: name.into(), first: None }, "{doc:?}: {err}");
        assert_eq!(err.offset(), Some(at), "{doc:?}: {err}");
        assert!(doc[at..].starts_with(name), "{doc:?}: the duplicate's byte");
        let made = build(doc, 128);
        let mine = made.result.unwrap_err();
        assert_eq!(made.events, events, "{doc:?}");
        assert_eq!(mine.kind(), err.kind(), "{doc:?}: {mine}");
        assert_eq!(mine.offset(), Some(at), "{doc:?}: {mine}");
    }
}

/// The actions that wait for a token after them, at the end of the input
/// where there is none: the prototype makes the walk's last event all the
/// same — a child's end tag (`<a><b></b>`), a run (`<a>x`, `<a>x&amp;`,
/// `<a>&#65;`), a start tag (`<a>`), a comment (`<a><!-- c -->`) — and says
/// the walk's word for the end, the outer element left open. A run before a
/// scanner's refusal is no event of the walk's, whose look past it failed;
/// its finding is still made (`<a>x&#xD800;`), its text is not (`<a>x&`).
#[test]
fn the_waiting_actions_are_made_at_the_end_and_not_past_a_scanner_s_refusal() {
    for doc in ["<a>", "<a>x", "<a>x&amp;", "<a>&#65;", "<a><b></b>", "<a><!-- c -->", "<a><![CDATA[x]]>", "<a><?p?>", "<a><b/>"] {
        assert_agree(doc, 128);
        let made = build(doc, 128);
        let walked_count = walked(&xml(), doc).0.len();
        assert_eq!(made.events.len(), walked_count, "{doc:?}");
        assert!(matches!(made.result.unwrap_err().kind(), ErrorKind::Eof { open: Some(_), .. }), "{doc:?}");
    }
    for doc in ["<a>x&", "<a>x&#xD800;&", "<a>&nbsp;", "<a/>tail", "<a></a>tail", "<a><b></b>tail"] {
        assert_agree(doc, 128);
    }
    let made = build("<a>x&#xD800;&", 128);
    assert_eq!(made.events.len(), 1, "{:?}", made.events);
    assert!(made.result.unwrap_err().to_string().contains("reference to a character"));
    let made = build("<a>x&", 128);
    assert_eq!(made.events.len(), 1, "{:?}", made.events);
}

/// A token after the root that is no epilog's: the walk emitted the root's
/// end tag on its `>` and refuses the token; `@end` waits for that token, so
/// the prototype feeds the end in its place, makes the end tag, and says the
/// walk's word for the epilog. `@empty` needs no such care: its `/>` is the
/// one symbol of its rule, reduced as the `/>` is shifted, and the refusal
/// after it is the grammar's own, at the same byte.
#[test]
fn a_token_after_the_root_loses_no_end_tag() {
    for (doc, at, needle) in [
        ("<a></a><b/>", 7, "content after the document element"),
        ("<a></a><!DOCTYPE a>", 7, "a DOCTYPE after the document element"),
        ("<a><b/></a><c/>", 11, "content after the document element"),
    ] {
        assert_agree(doc, 128);
        let made = build(doc, 128);
        assert!(matches!(made.events.last(), Some(Event::EndTag { .. })), "{doc:?}: {:?}", made.events);
        let err = made.result.unwrap_err();
        assert_eq!(err.offset(), Some(at), "{doc:?}: {err}");
        assert_eq!(err.to_string(), walked(&xml(), doc).1.unwrap().to_string(), "{doc:?}");
        assert!(err.to_string().contains(needle), "{doc:?}: {err}");
    }
    // A root's end tag of another name, and junk after it: the walk read
    // the end tag and refused its name on the `>`, before it looked at the
    // junk; so does the prototype, the finding the walk's.
    for doc in ["<a></b><c/>", "<a></b><!DOCTYPE a>", "<parent>!child><grand/></child></parent>"] {
        assert_agree(doc, 128);
        let made = build(doc, 128);
        let err = made.result.unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Syntax { .. }), "{doc:?}: {err}");
        assert_eq!(err.kind(), walked(&xml(), doc).1.unwrap().kind(), "{doc:?}");
    }
    for (doc, at) in [("<a/><b/>", 4), ("<a/><!DOCTYPE a>", 4)] {
        assert_agree(doc, 128);
        let made = build(doc, 128);
        assert!(matches!(made.events.last(), Some(Event::StartTag { self_closing: true, .. })), "{doc:?}: {:?}", made.events);
        assert_eq!(made.result.unwrap_err().offset(), Some(at), "{doc:?}");
    }
}

// ---------------------------------------------------------------------
// The pull reader: the batch prototype's session as `next_event`, step by
// step against the specialized walk — event, `Cow` variant, cursor,
// `skip_blank` and `source_from` at every step, the refusal at the end.

use parso_xml::EventSource;
use parso_xml::__private::{SemanticEvents, semantic_events_budgeted, semantic_events_with};

/// Every budget the reader is held to the walk under: a stop an event, the
/// default, and the powers of two around it.
const BUDGETS: [u32; 6] = [1, 2, 4, 8, 16, 32];

/// An event as text, the `Cow` variants shown: a text run and an attribute
/// value that borrow are marked, so a reader that owned what the walk
/// borrows is told apart.
fn shaped(e: &Event<'_>) -> String {
    let cow = |c: &Cow<'_, str>| match c {
        Cow::Borrowed(t) => format!("~{t:?}"),
        Cow::Owned(t) => format!("${t:?}"),
    };
    match e {
        Event::StartTag { name, attrs, self_closing } => format!(
            "start {name} [{}] {self_closing}",
            attrs.iter().map(|a| format!("{}={}", a.name, cow(&a.value))).collect::<Vec<_>>().join(", ")
        ),
        Event::EndTag { name } => format!("end {name}"),
        Event::Text(t) => format!("text {}", cow(t)),
        Event::Comment(c) => format!("comment {c:?}"),
        Event::Cdata(c) => format!("cdata {c:?}"),
        Event::PI { target, data } => format!("pi {target}|{data:?}"),
    }
}

/// One step of the two readers side by side, `blank` saying whether the
/// step skips blank text first as a typed read does, the pull reader's step
/// stopping after `budget` commits: the cursor and the source before it,
/// the event or the refusal after it, and the cursor then.
fn steps_agree(doc: &str, limit: usize, blank: bool) {
    for budget in BUDGETS {
        steps_agree_budgeted(doc, limit, blank, budget);
    }
}

fn steps_agree_budgeted(doc: &str, limit: usize, blank: bool, budget: u32) {
    let mut walk = Xml::with_limits(Limits::depth(limit)).events(doc);
    let mut pull: SemanticEvents<'_> = semantic_events_budgeted(doc, limit as u32, budget);
    let mut step = 0usize;
    loop {
        assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?} (limit {limit}, step {step}): the cursor before");
        assert_eq!(pull.source_from(walk.byte_offset()), EventSource::source_from(&walk, walk.byte_offset()), "{doc:?}: the source before step {step}");
        assert_eq!(pull.source_from(doc.len()), EventSource::source_from(&walk, doc.len()), "{doc:?}: the source at the end");
        assert_eq!(pull.source_from(doc.len() + 1), EventSource::source_from(&walk, doc.len() + 1), "{doc:?}: the source past the end");
        if blank {
            assert_eq!(pull.skip_blank(), EventSource::skip_blank(&mut walk), "{doc:?}: skipping blank at step {step}");
            assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?}: the cursor after skipping blank at step {step}");
        }
        match (walk.next_event(), pull.next_event()) {
            (Ok(Some(a)), Ok(Some(b))) => {
                assert_eq!(shaped(&b), shaped(&a), "{doc:?} (limit {limit}, step {step})");
                assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?}: the cursor after step {step}");
                step += 1;
            }
            (Ok(None), Ok(None)) => {
                assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?}: the cursor at the end");
                // The end said again.
                assert_eq!(walk.next_event().unwrap(), None);
                assert_eq!(pull.next_event().unwrap(), None);
                assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?}: the cursor at the end, again");
                break;
            }
            (Err(a), Err(b)) => {
                assert_eq!(a.offset(), b.offset(), "{doc:?} (limit {limit}, step {step}): {a} vs {b}");
                if finding(a.kind()) {
                    assert_eq!(a.kind(), b.kind(), "{doc:?} (limit {limit}, step {step}): {a} vs {b}");
                }
                assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?}: the cursor after the refusal {a}");
                // The pull reader keeps its refusal; the walk's state past one is its own.
                assert_eq!(pull.next_event().unwrap_err().offset(), a.offset(), "{doc:?}: the pull's refusal again");
                break;
            }
            (a, b) => panic!("{doc:?} (limit {limit}, step {step}): {a:?} vs {b:?}"),
        }
    }
}

/// Every document, trap, fixture and byte prefix, with and without blank
/// text skipped between events: the pull reader is the walk step for step.
#[test]
fn the_pull_reader_agrees_with_the_walk_step_by_step() {
    for doc in DOCS.iter().chain(TRAPS.iter()).copied().chain(fixtures::FIXTURES.iter().copied()) {
        steps_agree(doc, 128, false);
        steps_agree(doc, 128, true);
    }
    for doc in DOCS.iter().chain(TRAPS.iter()).copied() {
        for end in 0..=doc.len() {
            if doc.is_char_boundary(end) {
                steps_agree(&doc[..end], 128, false);
                steps_agree(&doc[..end], 128, true);
            }
        }
    }
}

/// A step makes a batch of events and then refuses: the events come first,
/// one a call, each with the cursor the walk stands at after its own, then
/// the refusal with the walk's cursor at it — the nesting limit's, a
/// reference to no character, an end tag of another name, the scanner's —
/// and said again. The same on a deep document, a batch at a time.
#[test]
fn the_events_of_a_batch_come_before_its_refusal_each_at_its_cursor() {
    let deep = format!("{}<b/>{}", "<a>".repeat(2000), "</a>".repeat(2000));
    for budget in BUDGETS {
        for (doc, limit) in [
            ("<a><b/><c></a>", 128usize),
            ("<a><b/></a>", 1),
            ("<a><b/>&#xD800;</a>", 128),
            ("<a><b/>&x</a>", 128),
            ("<a><b/><c/>", 128),
            ("<a><b/>  <c d='1'>&amp;</c></a>  ", 128),
            (deep.as_str(), 128),
        ] {
            let walk_of = || Xml::with_limits(Limits::depth(limit)).events(doc);
            let (events, err) = walked(&Xml::with_limits(Limits::depth(limit)), doc);
            let mut pull: SemanticEvents<'_> = semantic_events_budgeted(doc, limit as u32, budget);
            let mut cursors = Vec::new();
            for expected in &events {
                let made = pull.next_event().expect("an event before the refusal");
                assert_eq!(shaped(&made.expect("an event")), shaped(expected), "{doc:?} (limit {limit}, budget {budget})");
                cursors.push(pull.byte_offset());
            }
            let mut walk = walk_of();
            let mut walk_cursors = Vec::new();
            while let Ok(Some(_)) = walk.next_event() {
                walk_cursors.push(walk.byte_offset());
            }
            assert_eq!(cursors, walk_cursors, "{doc:?} (limit {limit}, budget {budget}): a cursor an event");
            match err {
                Some(e) => {
                    let refused = pull.next_event().expect_err("the refusal after the events");
                    assert_eq!(refused.offset(), e.offset(), "{doc:?} (limit {limit}, budget {budget}): {refused}");
                    assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?} (limit {limit}, budget {budget}): the cursor after the refusal");
                    assert_eq!(pull.next_event().unwrap_err().offset(), refused.offset(), "{doc:?}: said again");
                }
                None => {
                    assert_eq!(pull.next_event().unwrap(), None, "{doc:?} (limit {limit}, budget {budget}): the end after the events");
                    assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?} (limit {limit}, budget {budget}): the cursor at the end");
                }
            }
        }
    }
}

/// A byte order mark before the document: the cursor and the source are the
/// whole input's on both readers, and the skipping of blank text too.
#[test]
fn the_pull_reader_agrees_with_the_walk_under_a_byte_order_mark() {
    let bom = "\u{FEFF}";
    for doc in [
        "<a/>",
        "<a>x</a>",
        "<a>  <b> y </b>\n</a>",
        "<a b=\"1\">&amp;x</a>",
        "<a b>",
        "<a></b>",
        "<a>",
        "<a>x",
        "<a><b/>",
        "<a>&nbsp;</a>",
        "<a b=\"1\" b>",
        "<a><a><a>",
    ] {
        steps_agree(&format!("{bom}{doc}"), 128, false);
        steps_agree(&format!("{bom}{doc}"), 128, true);
    }
    let doc = format!("{bom}<a>  <b/>\n</a>");
    let mut pull: SemanticEvents<'_> = semantic_events_with(&doc, 128);
    assert_eq!(pull.byte_offset(), bom.len(), "the cursor is at the first token, past the mark");
    assert!(matches!(pull.next_event(), Ok(Some(Event::StartTag { .. }))));
    assert_eq!(pull.byte_offset(), bom.len() + 3);
    assert!(pull.skip_blank().is_ok());
    assert_eq!(pull.byte_offset(), bom.len() + 5, "past the blank run");
}

/// The nesting limit is the handle's on the pull reader too.
#[test]
fn the_pull_reader_holds_to_the_nesting_limit() {
    for limit in [1usize, 2, 3, 128] {
        for depth in [0, limit, limit + 1] {
            steps_agree(&format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth)), limit, false);
        }
        steps_agree(&format!("{}<b/>{}", "<a>".repeat(limit), "</a>".repeat(limit)), limit, false);
    }
}

/// The waiting actions at the end and the scanner's refusal, the root's end
/// tag followed by junk, and the cursor at each: one event a call, whatever
/// the step's budget, the refusal after them, said again.
#[test]
fn the_pull_reader_keeps_the_batch_fallbacks_step_by_step() {
    for budget in BUDGETS {
        fallbacks_step_by_step(budget);
    }
    // The cursor after a refusal is the walk's: the token after the one the
    // grammar refused, the scanner's offset where it refused.
    for budget in BUDGETS {
        for (doc, at) in [("<a b>", 5), ("<a>&nbsp;", 3), ("<a></b>", 7), ("<a>", 3), ("<a><a><a>", 9)] {
            let mut pull: SemanticEvents<'_> = semantic_events_budgeted(doc, 128, budget);
            while pull.next_event().is_ok_and(|e| e.is_some()) {}
            assert!(pull.byte_offset() > 0, "{doc:?}: the walk went in");
            assert_eq!(pull.byte_offset(), at, "{doc:?} (budget {budget}): the cursor after the refusal");
        }
    }
}

fn fallbacks_step_by_step(budget: u32) {
    for (doc, events) in [
        ("<a>", 1),
        ("<a>x", 2),
        ("<a><b></b>", 3),
        ("<a>x&#xD800;", 1),
        ("<a>x&", 1),
        ("<a/>tail", 1),
        ("<a></a><b/>", 2),
        ("<a></b><c/>", 1),
        ("<a b=\"1\" b>", 0),
    ] {
        let mut pull: SemanticEvents<'_> = semantic_events_budgeted(doc, 128, budget);
        let mut got = Vec::new();
        for _ in 0..events {
            got.push(shaped(&pull.next_event().unwrap().expect("an event")));
        }
        assert_eq!(pull.next_event().is_err(), true, "{doc:?}: the refusal after {got:?}");
        assert_eq!(pull.next_event().is_err(), true, "{doc:?}: said again");
        assert_eq!(pull.next_event().unwrap_err().offset(), walk_all(&xml(), doc).unwrap_err().offset(), "{doc:?}");
        let mut walk = xml().events(doc);
        while walk.next_event().is_ok_and(|e| e.is_some()) {}
        assert_eq!(pull.byte_offset(), walk.byte_offset(), "{doc:?} (budget {budget}): the cursor after the refusal");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig { cases: 2048, ..proptest::prelude::ProptestConfig::default() })]

    /// A document overwritten, inserted into or cut, one to three times,
    /// by XML's own bytes or any: the resident walk, the grammar and the
    /// streaming walk over small windows say the same verdict, the two
    /// walks the same offset where they refuse and the same events where
    /// they read; and the batch prototype is the resident walk, events,
    /// verdict and refusal.
    #[test]
    fn the_three_readers_agree_on_damage(
        doc in proptest::sample::select(DOCS),
        hits in proptest::collection::vec(
            (proptest::prelude::any::<proptest::sample::Index>(), proptest::prop_oneof![proptest::sample::select(b"<>&/\"'=?!-[]; ;a#x".to_vec()), proptest::prelude::any::<u8>()], 0u8..3),
            1..4,
        ),
    ) {
        let mut bytes = doc.as_bytes().to_vec();
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
        }
        let Ok(text) = std::str::from_utf8(&bytes) else { return Ok(()) };
        let xml = xml();
        let (events, err) = resident(&xml, text);
        let grammared = parso_xml::grammar::XmlGrammar::new().unwrap().validate(text).is_ok();
        proptest::prop_assert_eq!(err.is_none(), grammared, "{:?}", text);
        proptest::prop_assert_eq!(walk_all(&xml, text).is_ok(), grammared, "{:?}", text);
        for cs in [1usize, 3, 64] {
            let (streamed, at) = drive(&xml, text, cs);
            proptest::prop_assert_eq!(at, err, "{:?} at chunk {}", text, cs);
            if err.is_none() {
                proptest::prop_assert_eq!(&streamed, &events, "{:?} at chunk {}", text, cs);
            }
        }
        assert_agree(text, 128);
        steps_agree(text, 128, false);
        steps_agree(text, 128, true);
    }
}

/// A tag of 160,000 attributes is read by both walks in time linear in
/// them, each name looked for among those before it in a set past the
/// sixteenth, and one named again at the end is refused.
#[test]
fn many_attributes_are_read_in_linear_time() {
    let xml = Xml::new();
    let attrs: String = (0..160_000).map(|i| format!(" a{i}='1'")).collect();
    let doc = format!("<r{attrs}/>");
    let again = format!("<r{attrs} a159999='2'/>");
    let t = std::time::Instant::now();
    assert_eq!(resident_all(&xml, &doc).unwrap().len(), 1);
    assert_eq!(read_all(xml.events_reader(doc.as_bytes())).unwrap().len(), 1);
    let (resident, streamed) = (resident_all(&xml, &again).unwrap_err(), read_all(xml.events_reader(again.as_bytes())).unwrap_err());
    assert!(resident.to_string().contains("a159999"), "{resident}");
    assert_eq!(resident.to_string(), streamed.to_string());
    assert_eq!(resident.offset(), Some(again.rfind("a159999").unwrap()));
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
}
