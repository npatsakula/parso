//! XML-on-parso against its own engines and its own contract: the
//! emitted scanner raced against the runtime tables (full LexError
//! equality), the char and byte engines agreed on offsets, the trap
//! corpus pinned, the value-normalizing round trip, and — the
//! discipline that matters for a two-path crate — verdict parity
//! between the streaming event walk and the grammar path on every
//! malformed input.

use std::borrow::Cow;

use parso_core::lex::LexCtorError;
use parso_core::lex::LexError;
use parso_core::lex::Lexer;
use parso_core::modes::ModedLexError;
use parso_core::re::Re;
use parso_xml::grammar::print_tokens;
use parso_xml::grammar::xmllex;
use parso_xml::Event;
use parso_xml::EventStep;
use parso_xml::Xml;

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
    "<!-- - - ---><a/>",
    "<!-- ---><a/>",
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

#[test]
fn construction_checks_pass() {
    let lexer = parso_xml::grammar::xmllex::lexer();
    let grammar = parso_xml::grammar::xml_grammar::grammar();
    assert_eq!(grammar.validate(&parso_xml::grammar::xml_grammar::START), Ok(()));
    assert_eq!(
        grammar.check_ambiguity(&parso_xml::grammar::xml_grammar::START, 5),
        Ok(parso_core::cfg::Ambiguity::SeemsUnambiguous)
    );
    // Mixed content as an eight-way item list is LR(1)-clean: the
    // grammar rides the promoted engine, not the span forest.
    assert!(grammar.compile(&parso_xml::grammar::xml_grammar::START).unwrap().uses_lr());
    // Theorem 5 on a real grammar: LR(1) ⟹ NU(item_1).
    assert_eq!(
        grammar.noncanonically_unambiguous(&parso_xml::grammar::xml_grammar::START, 1),
        parso_core::nu::NuVerdict::Proven
    );
    let _ = lexer.compile_bytes().unwrap();
}

/// The first token drafts, and the exact check that rejected each —
/// the executable version of the crate-lore paragraphs. The shipped
/// token set is what remains after the checks taught these lessons.
#[test]
fn first_drafts_are_rejected_by_the_checks() {
    let ws = || Re::set([' ', '\t', '\n', '\r']);
    let attr_dq = || {
        let body = Re::not_set(['"', '<', '>', '&']);
        Re::sym('"').concat(body.star()).concat(Re::sym('"'))
    };

    // Draft 1: a broad text token, "anything but <". It can *start*
    // with whitespace, so check 3 fires first (no token may be
    // prefix-compatible with whitespace) — before check 5 even gets
    // to the separator-continuation problem.
    let text_broad = Re::not_set(['<']).plus();
    assert_eq!(
        Lexer::new('\t', ws(), vec![text_broad]).unwrap_err(),
        LexCtorError::TokenWhitespaceOverlap(0)
    );

    // Draft 2: a text token that *contains* the separator — words
    // joined by interior spaces, the honest "text run" spelling. Check
    // 5: the token plus separator extends into itself (ab-space-cd
    // plus space is a prefix of ab-space-cd-space-ef), so printing two
    // text runs could re-lex as one. This is check 5's teaching: text
    // tokens exclude whitespace entirely and the consumer rejoins.
    let word = Re::set('a'..='z').plus();
    let text_interior = word.clone().concat(Re::sym('\t').concat(word).star());
    assert_eq!(
        Lexer::new('\t', ws(), vec![text_interior]).unwrap_err(),
        LexCtorError::AdjacentTokensConflict(0, 0),
        "a token continuing past the separator cannot exist"
    );

    // Draft 3: a Word that admits quotes (real XML text carries bare
    // quotes). Check 2: it overlaps the quoted attribute value.
    let word_quotes =
        Re::not_set(['<', '>', '/', '&', '=', ' ', '\t', '\n', '\r']).plus();
    assert_eq!(
        Lexer::new('\t', ws(), vec![word_quotes.clone(), attr_dq()]).unwrap_err(),
        LexCtorError::OverlappingTokens(0, 1)
    );

    // Draft 4: a bare-quote token, so text could carry quotes as
    // their own token. Check 5 again, and sneakier: quote + separator
    // is a prefix of a quoted value (quote-space-quote is a value), so
    // a printed bare quote could merge into the next attribute. The
    // checks choose reversible quoted values over bare quotes in text.
    let quote = Re::sym('"');
    assert_eq!(
        Lexer::new('\t', ws(), vec![quote, attr_dq()]).unwrap_err(),
        LexCtorError::AdjacentTokensConflict(0, 1)
    );

    // Draft 5: a Word that admits `=`. Check 2 against `Eq`: maximal
    // munch would eat the separator of every attribute. `=` leaves
    // Word and text runs admit the Eq token instead.
    let word_eq =
        Re::not_set(['<', '>', '/', '&', '"', '\'', ' ', '\t', '\n', '\r']).plus();
    assert_eq!(
        Lexer::new('\t', ws(), vec![word_eq, Re::sym('=')]).unwrap_err(),
        LexCtorError::OverlappingTokens(0, 1)
    );

    // Draft 6: a Word that admits `>`. Check 2 against the `Gt`
    // punctuation: `<a>` would lex as one Word and tags would never
    // close. Bare `>` in text must be `&gt;`.
    let word_gt =
        Re::not_set(['<', '/', '&', '=', '"', '\'', ' ', '\t', '\n', '\r']).plus();
    assert_eq!(
        Lexer::new('\t', ws(), vec![word_gt, Re::sym('>')]).unwrap_err(),
        LexCtorError::OverlappingTokens(0, 1)
    );

    // Draft 7: a Word that admits `/`. Not a construction-check
    // failure — a *maximal munch* failure the checks cannot see,
    // because the languages stay disjoint: `<a/>` lexes as Word `a/`
    // plus a stray `>`, and no self-closing tag ever closes. `/`
    // leaves Word, the bare `Slash` token carries it in text, and the
    // lex result is pinned here.
    let word_slash =
        Re::not_set(['<', '>', '&', '=', '"', '\'', ' ', '\t', '\n', '\r']).plus();
    let lexer = Lexer::new('\t', ws(), vec![word_slash, Re::sym('<'), Re::sym('>')]).unwrap();
    let lexed = lexer.lex("<a/>".chars()).unwrap();
    // One Word `a/` — the slash eaten into the name, `<a/>` destroyed:
    // three tokens, no self-closing element ever recognized.
    assert_eq!(lexed.len(), 3, "{lexed:?}");
    assert_eq!(lexed[1].1, vec!['a', '/'], "{lexed:?}");

    // What the drafts have in common is one token set for the whole document, where a
    // `>` or a quote has to mean one thing. The shipped lexer has modes, so text and tags
    // have different tokens, and each mode passes the checks.
    assert!(parso_xml::grammar::xmllex::lexer().compile_bytes().is_some());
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
    let lexer = parso_xml::grammar::xmllex::lexer();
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
    let lexer = parso_xml::grammar::xmllex::lexer();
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
/// (content `a-`, `]`, `arr[1]`, `??` are all legal).
#[test]
fn comment_cdata_pi_boundaries() {
    // Legal: dashes that never sit adjacent, or one trailing dash.
    for doc in [
        "<!-- x --><a/>",
        "<!-- - --><a/>",
        "<!--a---><a/>",
        "<!-- - - - ---><a/>",
        "<a><!--a---></a>",
        "<!--\ttab\tbody\t--><a/>",
    ] {
        assert!(emitted(doc).is_ok(), "{doc:?} must lex");
        assert_eq!(walk_all(&xml(), doc), Ok(()), "{doc:?} must walk");
    }
    // Illegal: `--` inside a comment body.
    for doc in ["<!-- -- -->", "<a><!-- x -- y --></a>"] {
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
/// verdict from the streaming walk and the grammar path (parse plus
/// the AST's context-sensitive checks). This is the discipline that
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
    // docs/streaming.md rung 2b's acceptance bar: the window-driven
    // event pull must reproduce the resident events exactly — event
    // sequences (rendered Cow-insensitively), verdicts, and error
    // offsets — at every chunk size, traps included.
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
    // docs/typed.md rung 5: deser-xml's documents as INPUTS, our
    // verdicts — every tier must agree on each fixture's verdict, and
    // accepted fixtures must round-trip (print∘lex). This is the
    // corpus-enrichment half of the rung; output comparison against
    // deser is explicitly not part of it.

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

/// The scanner↔parser bridge (C1) runs at every `Xml::new` — this
/// format's mapping is declared (`terminal '<' = Open; …`) and proved
/// closed; the print spellings are derived from the rules, free
/// vocabulary included (`\\`'s token is `Closing`, spelled `</`).
#[test]
fn the_bridge_proves_at_construction() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    assert_eq!(by_grammar.bridge().exact_spelling('\\'), Some("</"));
    assert_eq!(by_grammar.bridge().exact_spelling('?'), Some("/>"));
    assert_eq!(by_grammar.bridge().exact_spelling('W'), None);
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
    let grammar = parso_xml::grammar::xml_grammar::grammar();
    let lr = parso_core::lr::Lr::try_compile(&grammar, &parso_xml::grammar::xml_grammar::START).unwrap();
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
            T::TopComment(_) => "TopComment",
            T::Cdata(_) => "Cdata",
            T::PI(_) => "PI",
            T::TopPI(_) => "TopPI",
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
    let grammar = parso_xml::grammar::xml_grammar::grammar();
    let dump = grammar.parse_plan(&parso_xml::grammar::xml_grammar::START).dump();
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

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig { cases: 2048, ..proptest::prelude::ProptestConfig::default() })]

    /// A document overwritten, inserted into or cut, one to three times,
    /// by XML's own bytes or any: the resident walk, the grammar and the
    /// streaming walk over small windows say the same verdict, the two
    /// walks the same offset where they refuse and the same events where
    /// they read.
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
    }
}
