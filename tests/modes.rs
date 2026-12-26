//! The moded lexer: the DSL, the reversibility laws, the byte engine
//! against the reference, and the three shapes a stack of states exists
//! for.

#![cfg(feature = "macros")]

use parso_core::cfg::Tok;
use parso::ir::LexIr;
use parso_core::compat::{Bridge, Term};
use parso::lex::{LexCtorError, Lexed, Lexer, Spanned, Step};
use parso::modes::{
    Mode, ModeStack, ModeToken, ModedCtorError, ModedLexError, ModedLexer,
    Transition,
};
use parso_core::re::Re;
use proptest::prelude::*;

parso::lexer! {
    Comments {
        ws = [' ' '\n'];
        Word = ['a'..='z']+;
        Open = "/*" => push comment;

        mode comment {
            Inner = "/*" => push comment;
            Close = "*/" => pop;
            Star = "*";
            Slash = "/";
            Body = [^'*' '/']+;
        }
    }
}

parso::lexer! {
    Tpl {
        ws = [' ' '\n'];
        Ident = ['a'..='z']+;
        LBrace = "{" => push main;
        RBrace = "}" => pop;
        Tick = "`" => push text;

        mode text {
            End = "`" => pop;
            Interp = "${" => push main;
            Dollar = "$";
            Chars = [^'`' '$']+;
        }
    }
}

parso::lexer! {
    Sh {
        ws = [' '];
        Word = ['a'..='z']+;
        Quote = "\"" => push dq;
        LParen = "(" => push main;
        RParen = ")" => pop;

        mode dq {
            DqEnd = "\"" => pop;
            Sub = "$(" => push main;
            Dollar = "$";
            Chars = [^'"' '$']+;
        }
    }
}

parso::grammar! {
    tpl_grammar {
        tokens tpl;
        start value;
        terminal '{' = LBrace;
        terminal '}' = RBrace;
        terminal '`' = Tick;
        terminal 'E' = End;
        terminal 'I' = Interp;

        rule value {
            Ident           = "id",
            '{' value '}'   = "block",
            '`' chunks 'E'  = "template",
        }
        rule chunks {
            chunk chunks = "more",
                         = "done",
        }
        rule chunk {
            Chars           = "chars",
            Dollar          = "dollar",
            'I' value '}'   = "interp",
        }
    }
}

parso::lexer! {
    Markup {
        ws = [' ' '\n'];
        Open = "<" => push tag;
        Note = "!" ['a'..='z']+;

        mode tag {
            ws = [' ' '\n'];
            Name = ['a'..='z']+;
            Enter = ">" => goto content;
            Empty = "/>" => pop;
        }

        mode content {
            Text = [^'<']+;
            Child = "<" => push tag;
            Closing = "</" => goto close;
        }

        mode close {
            ws = [' ' '\n'];
            EndName = ['a'..='z']+;
            End = ">" => pop;
        }
    }
}

fn kinds(spans: &[Spanned]) -> Vec<usize> {
    spans.iter().map(|s| s.kind).collect()
}

fn texts(tokens: &[Lexed<char>]) -> Vec<String> {
    tokens.iter().map(|(_, t)| t.iter().collect()).collect()
}

// ---- the shapes ----

#[test]
fn comments_nest() {
    let tokens = comments::lexer().lex("a /* b /* c */ d */ e".chars()).unwrap();
    assert_eq!(
        texts(&tokens),
        ["a", "/*", " b ", "/*", " c ", "*/", " d ", "*/", "e"]
    );
    assert_eq!(comments::kind_of(tokens[3].0), comments::Comments::Inner);
    assert_eq!(comments::kind_of(tokens[8].0), comments::Comments::Word);
}

#[test]
fn a_lone_star_and_slash_stay_inside_the_comment() {
    let tokens = comments::lexer().lex("/* a*b/c */".chars()).unwrap();
    assert_eq!(texts(&tokens), ["/*", " a", "*", "b", "/", "c ", "*/"]);
}

#[test]
fn templates_interpolate_with_nested_braces_and_templates() {
    let src = "`a ${ { x } } b${`in ${y}`}$c`";
    let tokens = tpl::lexer().lex(src.chars()).unwrap();
    assert_eq!(
        texts(&tokens),
        [
            "`", "a ", "${", "{", "x", "}", "}", " b", "${", "`", "in ", "${", "y", "}", "`",
            "}", "$", "c", "`"
        ]
    );
}

#[test]
fn shell_substitutions_nest_quotes() {
    let src = r#""a $(echo "b c" (d)) e""#;
    let tokens = sh::lexer().lex(src.chars()).unwrap();
    assert_eq!(
        texts(&tokens),
        ["\"", "a ", "$(", "echo", "\"", "b c", "\"", "(", "d", ")", ")", " e", "\""]
    );
}

#[test]
fn raw_modes_keep_their_whitespace_and_print_it_back() {
    let src = "`  a  b  `";
    let tokens = tpl::lexer().lex(src.chars()).unwrap();
    assert_eq!(texts(&tokens), ["`", "  a  b  ", "`"]);
    let printed: String = tpl::lexer().print(&tokens).unwrap().into_iter().collect();
    assert_eq!(printed, src);
}

#[test]
fn printing_normalizes_only_outside_raw_modes() {
    let src = "x   /*  y  */   z";
    let tokens = comments::lexer().lex(src.chars()).unwrap();
    let printed: String = comments::lexer().print(&tokens).unwrap().into_iter().collect();
    // The separator is the smallest whitespace character, here the newline.
    assert_eq!(printed, "x\n/*  y  */\nz");
}

// ---- errors ----

#[test]
fn an_unclosed_comment_is_an_error_at_the_end() {
    assert_eq!(
        comments::lexer().lex("a /* b /* c */".chars()),
        Err(ModedLexError::Unclosed { depth: 1 })
    );
    assert_eq!(
        comments::IR.spans("a /* b /* c */"),
        Err(ModedLexError::Unclosed { depth: 1 })
    );
}

#[test]
fn a_pop_at_the_base_is_an_error_at_the_token() {
    assert_eq!(
        tpl::lexer().lex("x }".chars()),
        Err(ModedLexError::PopAtBase { offset: 2 })
    );
    assert_eq!(
        tpl::IR.spans("x }"),
        Err(ModedLexError::PopAtBase { offset: 2 })
    );
}

/// A token of the wrong mode does not match there at all.
#[test]
fn modes_scope_their_tokens() {
    let Err(ModedLexError::Stuck(err)) = comments::lexer().lex("*/".chars()) else {
        panic!("`*/` is not a token of the top level");
    };
    assert_eq!(err.offset, 0);
}

#[test]
fn deep_nesting_costs_no_call_stack() {
    let depth = 200_000;
    let src = "/*".repeat(depth) + &"*/".repeat(depth);
    let spans = comments::IR.spans(&src).unwrap();
    assert_eq!(spans.len(), 2 * depth);
}

// ---- printing refuses what would not lex back ----

#[test]
fn print_refuses_what_would_not_lex_back() {
    let lexer = tpl::lexer();
    let tick = tpl::K_Tick as usize;
    let end = tpl::K_End as usize;
    let chars = tpl::K_Chars as usize;
    let tok = |kind: usize, text: &str| (kind, text.chars().collect::<Vec<_>>());

    let fine = [tok(tick, "`"), tok(chars, "ab"), tok(end, "`")];
    assert!(lexer.print(&fine).is_some());

    // Abutting `Chars` spell one `Chars`.
    let merges = [tok(tick, "`"), tok(chars, "a"), tok(chars, "b"), tok(end, "`")];
    assert_eq!(lexer.print(&merges), None);
    // `$` then `{` would spell `${`.
    let dollar = tpl::K_Dollar as usize;
    let merges = [tok(tick, "`"), tok(dollar, "$"), tok(chars, "{"), tok(end, "`")];
    assert_eq!(lexer.print(&merges), None);
    // Unbalanced, both ways.
    assert_eq!(lexer.print(&[tok(tick, "`")]), None);
    assert_eq!(lexer.print(&[tok(tpl::K_RBrace as usize, "}")]), None);
    // A token of another mode.
    assert_eq!(lexer.print(&[tok(chars, "a")]), None);
    // A text outside its token's language.
    assert_eq!(lexer.print(&[tok(tick, "x"), tok(end, "`")]), None);
    // No such kind.
    assert_eq!(lexer.print(&[(tpl::KIND_COUNT, vec!['a'])]), None);
}

// ---- construction checks ----

fn sym(c: char) -> Re<char> {
    Re::sym(c)
}

fn t(re: Re<char>) -> ModeToken<char> {
    ModeToken { re, then: Transition::Stay }
}

fn ws_mode(tokens: Vec<ModeToken<char>>) -> Mode<char> {
    Mode { ws: Some((' ', sym(' '))), tokens }
}

fn word(s: &str) -> Re<char> {
    Re::string(s.chars())
}

/// `(a)b` lexes to `(`, `a`, `)`, `b`, which prints as `(a) b`. A token
/// spelling that string would swallow the whole run on the way back, and
/// the crossing is only visible through the raw mode.
#[test]
fn adjacency_is_checked_through_raw_modes() {
    let build = |main_extra: Option<&str>| {
        let mut main = vec![
            ModeToken { re: sym('('), then: Transition::Push(1) },
            t(sym('b')),
        ];
        main.extend(main_extra.map(|s| t(word(s))));
        ModedLexer::new(vec![
            ws_mode(main),
            Mode {
                ws: None,
                tokens: vec![t(sym('a')), ModeToken { re: sym(')'), then: Transition::Pop }],
            },
        ])
    };
    assert!(build(None).is_ok());
    assert_eq!(
        build(Some("(a) b")).unwrap_err(),
        ModedCtorError::Check {
            mode: 0,
            error: LexCtorError::AdjacentTokensConflict(0, 2),
        }
    );
    // Without the separator nothing crosses it.
    assert_eq!(
        build(Some("(a)b")).map(|_| ()),
        Ok(()),
        "this one lexes as itself, longest match, both ways"
    );
}

/// The direct half is today's check 5, using the separator of the mode
/// the token lands in.
#[test]
fn adjacency_uses_the_destination_modes_separator() {
    let build = |long: &str| {
        ModedLexer::new(vec![
            ws_mode(vec![
                ModeToken { re: sym('<'), then: Transition::Push(1) },
                t(word(long)),
            ]),
            Mode {
                ws: Some(('_', sym('_'))),
                tokens: vec![
                    t(sym('a')),
                    ModeToken { re: sym('>'), then: Transition::Pop },
                ],
            },
        ])
    };
    assert!(build("< x").is_ok());
    assert_eq!(
        build("<_x").unwrap_err(),
        ModedCtorError::Check {
            mode: 0,
            error: LexCtorError::AdjacentTokensConflict(0, 1),
        }
    );
}

#[test]
fn raw_modes_still_get_the_other_checks() {
    let raw = |tokens| {
        ModedLexer::new(vec![
            ws_mode(vec![ModeToken { re: sym('"'), then: Transition::Push(1) }]),
            Mode { ws: None, tokens },
        ])
    };
    let close = || ModeToken { re: sym('"'), then: Transition::Pop };
    assert_eq!(
        raw(vec![close(), t(Re::Eps)]).unwrap_err(),
        ModedCtorError::Check { mode: 1, error: LexCtorError::Nullable }
    );
    assert_eq!(
        raw(vec![close(), t(sym('"'))]).unwrap_err(),
        ModedCtorError::Check {
            mode: 1,
            error: LexCtorError::OverlappingTokens(1, 2),
        }
    );
    // Whitespace characters are ordinary here, not a conflict.
    assert!(raw(vec![close(), t(sym(' '))]).is_ok());
}

#[test]
fn malformed_tables_are_named() {
    assert_eq!(ModedLexer::<char>::new(vec![]).unwrap_err(), ModedCtorError::NoModes);
    assert_eq!(
        ModedLexer::new(vec![ws_mode(vec![])]).unwrap_err(),
        ModedCtorError::EmptyMode { mode: 0 }
    );
    assert_eq!(
        ModedLexer::new(vec![ws_mode(vec![ModeToken {
            re: sym('a'),
            then: Transition::Push(7),
        }])])
        .unwrap_err(),
        ModedCtorError::UnknownMode { kind: 0, mode: 7 }
    );
}

// ---- the emitted scan ----

fn same_as_the_byte_engine<E: std::fmt::Debug + PartialEq>(
    src: &str,
    bytes: &LexIr,
    scan: impl Fn(&str) -> Result<(Vec<(u32, u32)>, Vec<u8>), E>,
    wrap: impl Fn(E) -> ModedLexError,
) {
    let reference = bytes.spans(src).map(|spans| {
        (
            spans.iter().map(|s| (s.start as u32, (s.start + s.len) as u32)).collect::<Vec<_>>(),
            spans.iter().map(|s| s.kind as u8).collect::<Vec<_>>(),
        )
    });
    assert_eq!(scan(src).map_err(wrap), reference, "{src:?}");
}

#[test]
fn the_emitted_scan_matches_the_byte_engine() {
    for src in ["a /* b /* c */ d */ e", "/* open /* more */", "*/", "a", "", " ", "/", "a /* b *", "ü"] {
        same_as_the_byte_engine(src, &comments::IR, |s| comments::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
    }
    for src in ["`a ${ { x } } b${`in ${y}`}$c`", "`", "`${", "}", "`a$", "{ { }"] {
        same_as_the_byte_engine(src, &tpl::IR, |s| tpl::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
    }
    for src in ["<a> x 'y' > <b/>z<c>w</c>\n</a> !note <d/>", "<a", "<a>", "</a>", ">", "<a>é</a>", "<a/></", "<a></a> <"] {
        same_as_the_byte_engine(src, &markup::IR, |s| markup::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
    }
}

// ---- the chunked source: `structural_open`'s tokens, depth and errors, a
// bound of tokens at a time into the caller's buffer ----

/// The chunk sizes the sources are cut at: around the default's 64 and
/// past it.
const CHUNK_SIZES: [usize; 13] = [1, 2, 3, 7, 31, 32, 63, 64, 65, 127, 128, 200, 1000];

/// `$lexer` on `$doc`, read in chunks of `$size` tokens into one buffer
/// and collected to the end: the tokens of every chunk and the depth the
/// last one ended at — or the error a chunk gave, as `structural_open`
/// gives it with the tokens it had scanned dropped.
macro_rules! chunked {
    ($lexer:ident, $doc:expr, $size:expr) => {{
        let mut src = $lexer::TokenSource::new($doc);
        let mut out = $lexer::Structural { spans: vec![], kinds: vec![] };
        let (mut spans, mut kinds) = (vec![], vec![]);
        loop {
            match src.next_chunk_with_limit(&mut out, $size) {
                Ok($lexer::Chunk::More) => {
                    assert!(!out.spans.is_empty() && out.spans.len() <= $size, "a chunk before the end has one token at least and {} at most", $size);
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                }
                Ok($lexer::Chunk::End(depth)) => {
                    assert!(out.spans.len() <= $size);
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                    break Ok((spans, kinds, depth));
                }
                Err(e) => break Err(e),
            }
        }
    }};
}

/// `$lexer` on `$doc` in chunks of every size in `$sizes` is
/// `structural_open` on it, tokens, depth and error.
macro_rules! chunks_agree {
    ($lexer:ident, $doc:expr, $sizes:expr) => {{
        let doc: &str = $doc;
        let whole = $lexer::structural_open(doc).map(|(s, depth)| (s.spans, s.kinds, depth));
        for size in $sizes {
            assert_eq!(chunked!($lexer, doc, size), whole, "{} on {doc:?} in chunks of {size}", stringify!($lexer));
        }
    }};
}

/// Every shape a stack of modes exists for — nested comments, a raw text
/// with interpolations that push the top mode and pop back into it, a
/// quote with substitutions, an element whose modes goto each other —
/// at every chunk size: the tokens and open depth of `structural_open`,
/// or its error, a stuck byte, a pop at the base, a token that ends
/// inside a mode being the end at that depth. And every size to one past
/// a document's token count, so every place a chunk's bound can fall on
/// does: on a token that changes the mode as much as anywhere else.
#[test]
fn moded_chunks_agree_with_structural_open_at_every_size() {
    for doc in ["a /* b /* c */ d */ e", "/* open /* more */", "*/", "a", "", " ", "/", "a /* b *", "ü", "a */", "/* a /* b", "/*a*/", "*", "/* / */"] {
        chunks_agree!(comments, doc, CHUNK_SIZES);
    }
    for doc in ["`a ${ { x } } b${`in ${y}`}$c`", "`", "`${", "}", "`a$", "{ { }", "x }", "$", "`a`", "", "a `b` c", "`a ${}`"] {
        chunks_agree!(tpl, doc, CHUNK_SIZES);
    }
    for doc in [r#""a $(echo "b c" (d)) e""#, "\"", "\"a", "\"$(x", ")", "", "\"a\" b", "\"$(a)"] {
        chunks_agree!(sh, doc, CHUNK_SIZES);
    }
    for doc in ["<a> x 'y' > <b/>z<c>w</c>\n</a> !note <d/>", "<a", "<a>", "</a>", ">", "<a>é</a>", "<a/></", "<a></a> <", "<a>t</a>", "", " "] {
        chunks_agree!(markup, doc, CHUNK_SIZES);
    }
    for size in 1..=13 {
        chunks_agree!(comments, "a /* b */ c", [size]);
        chunks_agree!(tpl, "`a ${x} b`", [size]);
        chunks_agree!(sh, "\"a$(b)c\"", [size]);
    }
    for size in 1..=10 {
        chunks_agree!(markup, "<a>t</a>", [size]);
    }
}

/// A pop at the base and a stuck byte: the error after the chunk's valid
/// tokens gives them first with `More` (never emitting the illegal popping
/// token itself), the error on the next call, the same one on every call
/// after and no tokens with it; one before any token is the call's own.
#[test]
fn moded_errors_are_sticky_and_follow_their_tokens() {
    let mut src = tpl::TokenSource::new("x }");
    let mut out = tpl::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Ok(tpl::Chunk::More));
    assert_eq!((out.spans.clone(), out.kinds.clone()), (vec![(0, 1)], vec![tpl::K_Ident]));
    let pop = ModedLexError::PopAtBase { offset: 2 };
    assert_eq!(tpl::structural_open("x }"), Err(pop.clone()));
    assert_eq!(src.next_chunk(&mut out), Err(pop.clone()));
    assert!(out.spans.is_empty() && out.kinds.is_empty(), "no tokens with the error");
    assert_eq!(src.next_chunk(&mut out), Err(pop));
    assert!(out.spans.is_empty());
    // One token a chunk: the valid token is yielded, then PopAtBase on the next call.
    let mut src = tpl::TokenSource::new("x }");
    assert_eq!(src.next_chunk_with_limit(&mut out, 1), Ok(tpl::Chunk::More));
    assert_eq!(out.spans.clone(), vec![(0, 1)]);
    assert_eq!(src.next_chunk_with_limit(&mut out, 1), Err(ModedLexError::PopAtBase { offset: 2 }));
    assert!(out.spans.is_empty());
    // The pop alone: never emitted, the error is the call's own.
    let mut src = tpl::TokenSource::new("}");
    assert_eq!(src.next_chunk(&mut out), Err(ModedLexError::PopAtBase { offset: 0 }));
    assert!(out.spans.is_empty());
    assert!(out.spans.is_empty());
    let mut src = comments::TokenSource::new("*/");
    let mut out = comments::Structural { spans: vec![], kinds: vec![] };
    let stuck = comments::structural_open("*/").unwrap_err();
    assert!(matches!(stuck, ModedLexError::Stuck(_)));
    assert_eq!(src.next_chunk(&mut out), Err(stuck.clone()));
    assert!(out.spans.is_empty());
    assert_eq!(src.next_chunk(&mut out), Err(stuck));
    let mut src = comments::TokenSource::new("a */");
    assert_eq!(src.next_chunk(&mut out), Ok(comments::Chunk::More));
    assert_eq!(out.spans.clone(), vec![(0, 1)]);
    let stuck = comments::structural_open("a */").unwrap_err();
    assert_eq!(src.next_chunk(&mut out), Err(stuck.clone()));
    assert_eq!(src.next_chunk(&mut out), Err(stuck));
    // Stuck inside a mode, after its tokens.
    let mut src = markup::TokenSource::new("<a/></");
    let mut out = markup::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Ok(markup::Chunk::More));
    assert_eq!(out.spans.clone(), vec![(0, 1), (1, 2), (2, 4), (4, 5)]);
    let stuck = markup::structural_open("<a/></").unwrap_err();
    assert_eq!(src.next_chunk(&mut out), Err(stuck.clone()));
    assert_eq!(src.next_chunk(&mut out), Err(stuck));
}

/// `$lexer` on `$doc`, three tokens a chunk: the chunks make the whole
/// scan's tokens, the last is the end at `$depth` and no error, and the
/// end comes again at the same depth with no tokens.
macro_rules! ends_open {
    ($lexer:ident, $doc:expr, $depth:expr) => {{
        let mut src = $lexer::TokenSource::new($doc);
        let mut out = $lexer::Structural { spans: vec![], kinds: vec![] };
        let (mut spans, mut kinds, mut chunks) = (vec![], vec![], 0);
        loop {
            match src.next_chunk_with_limit(&mut out, 3).unwrap() {
                $lexer::Chunk::More => {
                    chunks += 1;
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                }
                $lexer::Chunk::End(depth) => {
                    assert_eq!(depth, $depth, "{} on {:?}", stringify!($lexer), $doc);
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                    break;
                }
            }
        }
        let (whole, open) = $lexer::structural_open($doc).unwrap();
        assert_eq!(open, $depth);
        assert_eq!((spans, kinds), (whole.spans, whole.kinds));
        assert_eq!(src.next_chunk(&mut out), Ok($lexer::Chunk::End($depth)));
        assert!(out.spans.is_empty() && out.kinds.is_empty());
        chunks
    }};
}

/// An input ending inside modes is the end at that depth, however the
/// chunks fall: what `structural_open` reports, and `structural`'s error
/// is the caller's to make of it. The count is the chunks before the end.
#[test]
fn an_input_ending_inside_modes_ends_at_that_depth() {
    assert_eq!(ends_open!(comments, "/* a /* b", 2), 1);
    assert_eq!(ends_open!(tpl, "`${", 2), 0);
    assert_eq!(ends_open!(tpl, "`", 1), 0);
    assert_eq!(ends_open!(sh, "\"a $(b", 2), 1);
    assert_eq!(ends_open!(markup, "<a>", 1), 0);
    assert_eq!(ends_open!(markup, "<a>t", 1), 1);
    assert_eq!(ends_open!(markup, "<a></a>", 0), 1);
    assert_eq!(ends_open!(comments, "/* a /* b */ c */", 0), 2);
}

/// `reset` is the start of the next input with nothing of the last left:
/// the stack back at the top mode after an input that ended inside one,
/// a sticky error forgotten, the buffer's capacity kept; the default
/// bound holds on a long document, a full chunk that used the input up
/// is the end in that call, and deep nesting streams a chunk at a time.
#[test]
fn a_moded_source_resets_its_stack_and_error() {
    // The stack: an input that ended inside a mode, then one of the top mode's.
    let mut src = markup::TokenSource::new("<a>");
    let mut out = markup::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Ok(markup::Chunk::End(1)));
    // In the content mode the whole of this would be one `Text`.
    src.reset("!x !y");
    assert_eq!(src.next_chunk(&mut out), Ok(markup::Chunk::End(0)));
    assert_eq!(out.kinds.clone(), vec![markup::K_Note, markup::K_Note]);
    assert_eq!(src.next_chunk(&mut out), Ok(markup::Chunk::End(0)));
    assert!(out.spans.is_empty());
    let (cap_spans, cap_kinds) = (out.spans.capacity(), out.kinds.capacity());
    // The default bound, on a long document of the same lexer's.
    let long = "<a>t</a>".repeat(100);
    src.reset(&long);
    let (mut calls, mut total) = (0, 0);
    loop {
        match src.next_chunk(&mut out).unwrap() {
            markup::Chunk::More => {
                assert_eq!(out.spans.len(), markup::TokenSource::CHUNK);
                calls += 1;
            }
            markup::Chunk::End(depth) => {
                assert_eq!(depth, 0);
                break;
            }
        }
        total += out.spans.len();
    }
    total += out.spans.len();
    let whole = markup::structural_open(&long).unwrap().0.spans.len();
    assert_eq!(total, whole);
    assert_eq!(calls, whole / markup::TokenSource::CHUNK);

    // The error: a pop at the base, then the same lexer's tokens read right.
    let mut src = tpl::TokenSource::new("x }");
    let mut out = tpl::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Ok(tpl::Chunk::More));
    assert!(src.next_chunk(&mut out).is_err());
    src.reset("`a`");
    assert_eq!(src.next_chunk_with_limit(&mut out, 3), Ok(tpl::Chunk::End(0)));
    assert_eq!(out.kinds.clone(), vec![tpl::K_Tick, tpl::K_Chars, tpl::K_End]);
    // An empty input, and the capacity kept.
    src.reset("");
    assert_eq!(src.next_chunk(&mut out), Ok(tpl::Chunk::End(0)));
    assert!(out.spans.is_empty() && out.kinds.is_empty());
    assert!(out.spans.capacity() >= cap_spans && out.kinds.capacity() >= cap_kinds, "the capacity is kept");

    // Deep nesting, seven tokens a chunk, to the base again.
    let deep = format!("{}{}", "/*".repeat(300), "*/".repeat(300));
    let mut src = comments::TokenSource::new(&deep);
    let mut out = comments::Structural { spans: vec![], kinds: vec![] };
    let (mut total, mut most) = (0, 0);
    loop {
        match src.next_chunk_with_limit(&mut out, 7).unwrap() {
            comments::Chunk::More => {
                assert!(out.spans.len() <= 7);
                total += out.spans.len();
                most += 1;
            }
            comments::Chunk::End(depth) => {
                assert_eq!(depth, 0);
                total += out.spans.len();
                break;
            }
        }
    }
    assert_eq!((total, most), (600, 600 / 7));
}

// ---- goto ----

#[test]
fn goto_moves_through_an_element_in_one_stack_slot() {
    let src = "<a> x 'y' > <b/>z<c>w</c>\n</a> !note <d/>";
    let tokens = markup::lexer().lex(src.chars()).unwrap();
    assert!(texts(&tokens).contains(&" x 'y' > ".to_string()), "{tokens:?}");
    let printed: String = markup::lexer().print(&tokens).unwrap().into_iter().collect();
    assert_eq!(markup::lexer().lex(printed.chars()).unwrap(), tokens);
    assert_eq!(markup::IR.spans(src).unwrap(), markup::lexer().lex_spans(src.chars()).unwrap());
    for size in 1..=src.len() {
        assert_eq!(stream(&markup::IR, src, size).unwrap(), markup::IR.spans(src).unwrap());
    }

    // However many elements go by, the stack holds only what is open.
    let long = format!("<r>{}</r>", "<a>t</a>".repeat(10_000));
    let (bytes, mut stack, mut most) = (&markup::IR, ModeStack::new(), 0);
    for s in bytes.spans(&long).unwrap() {
        stack.apply(bytes.then(s.kind)).unwrap();
        most = most.max(stack.depth());
    }
    assert_eq!((most, stack.depth()), (2, 0));
}

#[test]
fn goto_at_the_base_changes_the_base() {
    let mut stack = ModeStack::new();
    stack.apply(Transition::Goto(3)).unwrap();
    assert_eq!((stack.current(), stack.depth()), (3, 0));
    assert!(stack.apply(Transition::Pop).is_err());
}

#[test]
fn goto_to_an_unknown_mode_is_named() {
    assert_eq!(
        ModedLexer::new(vec![ws_mode(vec![ModeToken {
            re: sym('a'),
            then: Transition::Goto(7),
        }])])
        .unwrap_err(),
        ModedCtorError::UnknownMode { kind: 0, mode: 7 }
    );
}

/// Popping from a mode nothing pushes still lands somewhere when a goto led there:
/// `]` lands in `main`, whose separator a longer token can cross.
#[test]
fn adjacency_follows_a_pop_back_through_gotos() {
    let build = |extra: Option<&str>| {
        let mut close = vec![ModeToken { re: sym(']'), then: Transition::Pop }];
        close.extend(extra.map(|s| t(word(s))));
        ModedLexer::new(vec![
            ws_mode(vec![ModeToken { re: sym('<'), then: Transition::Push(1) }, t(sym('b'))]),
            ws_mode(vec![ModeToken { re: sym('>'), then: Transition::Goto(2) }]),
            ws_mode(close),
        ])
    };
    assert!(build(None).is_ok());
    assert_eq!(
        build(Some("] b")).unwrap_err(),
        ModedCtorError::Check {
            mode: 2,
            error: LexCtorError::AdjacentTokensConflict(3, 4),
        }
    );
}

/// A goto lands in its target: `>` here is followed by the raw mode, not by `main`'s
/// separator, so the crossing goes through the raw mode's exit.
#[test]
fn adjacency_follows_a_goto_into_a_raw_mode() {
    let build = |extra: Option<&str>| {
        let mut tag = vec![ModeToken { re: sym('>'), then: Transition::Goto(2) }];
        tag.extend(extra.map(|s| t(word(s))));
        ModedLexer::new(vec![
            ws_mode(vec![ModeToken { re: sym('<'), then: Transition::Push(1) }, t(sym('b'))]),
            ws_mode(tag),
            Mode {
                ws: None,
                tokens: vec![t(sym('x')), ModeToken { re: sym(']'), then: Transition::Pop }],
            },
        ])
    };
    assert!(build(None).is_ok());
    assert_eq!(
        build(Some(">x] b")).unwrap_err(),
        ModedCtorError::Check {
            mode: 1,
            error: LexCtorError::AdjacentTokensConflict(2, 3),
        }
    );
}

// ---- the bridge to a grammar ----

fn parse_template(src: &str) -> Vec<String> {
    let grammar = tpl_grammar::grammar();
    let parser = grammar.checked(&tpl_grammar::START).unwrap().lr().expect("LR(1)");
    let bridge = Bridge::new(
        &grammar,
        tpl::lexer().regexes(),
        &tpl_grammar::TERMINALS,
        &tpl_grammar::TERMINAL_KINDS,
    )
    .expect("the bridge closes over a flat kind space");
    let tokens: Vec<Tok<char, (&'static str, String)>> = tpl::lexer()
        .lex(src.chars())
        .unwrap()
        .into_iter()
        .map(|(kind, text)| match bridge.term_of(kind).unwrap() {
            Term::Exact(c) => Tok::Exact(*c),
            Term::Payload(p) => Tok::Payload((*p, text.into_iter().collect())),
        })
        .collect();
    parser
        .parse(&|x: &(&'static str, String)| x.0, &tokens)
        .iter()
        .map(|ast| format!("{ast:?}"))
        .collect()
}

#[test]
fn moded_tokens_parse_through_a_strict_bridge() {
    let trees = parse_template("`a ${ { x } } b${`in ${y}`}$c`");
    assert_eq!(trees.len(), 1, "{trees:?}");
    assert!(trees[0].contains("prod: template"), "{}", trees[0]);
    assert!(trees[0].contains("prod: interp"), "{}", trees[0]);
    assert!(trees[0].contains(r#"("Chars", "in ")"#), "{}", trees[0]);
}

// ---- the laws, on random lexers ----

/// A random token language over a small alphabet, kept short so random
/// inputs hit it.
fn lang(alphabet: &'static [char]) -> impl Strategy<Value = Re<char>> {
    let leaf = prop::sample::select(alphabet).prop_map(Re::sym);
    leaf.prop_recursive(2, 6, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.concat(b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| a.union(b)),
            inner.prop_map(|a| a.clone().concat(a.star())),
        ]
    })
}

const MAIN: &[char] = &['a', 'b', ' '];
const RAW: &[char] = &['a', 'c', ' '];

/// `main` (ws ` `) opens a raw mode with `(` and pops out of a `[`
/// interpolation with `]`; the raw mode closes with `)` and interpolates
/// with `[`. Random bodies, fixed skeleton: most draws survive the checks.
fn lexer_strategy() -> impl Strategy<Value = ModedLexer<char>> {
    (
        proptest::collection::vec(lang(MAIN), 1..3),
        proptest::collection::vec(lang(RAW), 1..3),
    )
        .prop_filter_map("the checks decline this draw", |(main, raw)| {
            let mut main_tokens = vec![
                ModeToken { re: sym('('), then: Transition::Push(1) },
                ModeToken { re: sym(']'), then: Transition::Pop },
            ];
            main_tokens.extend(main.into_iter().map(t));
            let mut raw_tokens = vec![
                ModeToken { re: sym(')'), then: Transition::Pop },
                ModeToken { re: sym('['), then: Transition::Push(0) },
            ];
            raw_tokens.extend(raw.into_iter().map(t));
            ModedLexer::new(vec![
                ws_mode(main_tokens),
                Mode { ws: None, tokens: raw_tokens },
            ])
            .ok()
        })
}

/// The same with an element's shape: `main` pushes `tag`, whose `>` goes to the raw
/// `body`, whose `)` goes to `close`, whose `]` pops.
fn goto_lexer_strategy() -> impl Strategy<Value = ModedLexer<char>> {
    (
        proptest::collection::vec(lang(MAIN), 1..3),
        proptest::collection::vec(lang(RAW), 1..3),
    )
        .prop_filter_map("the checks decline this draw", |(main, raw)| {
            let mut main_tokens = vec![ModeToken { re: sym('('), then: Transition::Push(1) }];
            main_tokens.extend(main.into_iter().map(t));
            let mut body = vec![
                ModeToken { re: sym(')'), then: Transition::Goto(3) },
                ModeToken { re: sym('('), then: Transition::Push(1) },
            ];
            body.extend(raw.into_iter().map(t));
            ModedLexer::new(vec![
                ws_mode(main_tokens),
                ws_mode(vec![
                    ModeToken { re: sym('['), then: Transition::Goto(2) },
                    ModeToken { re: sym(']'), then: Transition::Pop },
                    t(sym('a')),
                ]),
                Mode { ws: None, tokens: body },
                ws_mode(vec![ModeToken { re: sym(']'), then: Transition::Pop }, t(sym('b'))]),
            ])
            .ok()
        })
}

fn input() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        prop::sample::select(&['a', 'b', 'c', ' ', '(', ')', '[', ']'][..]),
        0..24,
    )
    .prop_map(|v| v.into_iter().collect())
}

/// Replays the input through `scan_step`, cut into chunks of `size`.
fn stream(bytes: &LexIr, src: &str, size: usize) -> Result<Vec<Spanned>, ModedLexError> {
    let data = src.as_bytes();
    let mut stack = ModeStack::new();
    let mut out = Vec::new();
    let mut pos = 0u64;
    let mut base = 0usize;
    let mut upto = size.min(data.len());
    loop {
        let last = upto == data.len();
        match bytes.scan_step(stack.current(), &data[base..upto], base as u64, &mut pos, last) {
            Step::Token { kind, start, end } => {
                stack
                    .apply(bytes.then(kind))
                    .map_err(|_| ModedLexError::PopAtBase { offset: start as usize })?;
                out.push(Spanned {
                    kind,
                    start: start as usize,
                    len: (end - start) as usize,
                });
            }
            Step::NeedInput { carry_from } => {
                assert!(!last, "more input asked for past the last chunk");
                base = carry_from as usize;
                upto = (upto + size).min(data.len());
            }
            Step::Done => {
                return match stack.depth() {
                    0 => Ok(out),
                    depth => Err(ModedLexError::Unclosed { depth }),
                };
            }
            Step::Stuck(e) => return Err(ModedLexError::Stuck(e)),
        }
    }
}

/// A lexer of the first draw, or one whose modes `goto` each other.
fn any_lexer() -> impl Strategy<Value = ModedLexer<char>> {
    prop_oneof![lexer_strategy(), goto_lexer_strategy()]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    /// `lex(s) = Ok(ts)` ⟹ `print(ts) = Some(s′)` and `lex(s′) = Ok(ts)`.
    #[test]
    fn whatever_lexes_prints_and_lexes_back(lexer in any_lexer(), s in input()) {
        if let Ok(tokens) = lexer.lex(s.chars()) {
            let printed = lexer.print(&tokens);
            prop_assert!(printed.is_some(), "{s:?} lexed to {tokens:?}");
            prop_assert_eq!(lexer.lex(printed.unwrap()), Ok(tokens));
        }
    }

    /// `print(ts) = Some(s)` ⟹ `lex(s) = Ok(ts)`, on token sequences no
    /// lexer produced: every lexed run, with a token dropped or doubled.
    #[test]
    fn whatever_prints_lexes_back(
        lexer in any_lexer(),
        s in input(),
        edit in 0usize..24,
        double in any::<bool>(),
    ) {
        if let Ok(mut tokens) = lexer.lex(s.chars())
            && !tokens.is_empty()
        {
            let at = edit % tokens.len();
            if double {
                tokens.insert(at, tokens[at].clone());
            } else {
                tokens.remove(at);
            }
            if let Some(printed) = lexer.print(&tokens) {
                prop_assert_eq!(lexer.lex(printed), Ok(tokens));
            }
        }
    }

    /// The IR agrees with the reference, verdict and spans.
    #[test]
    fn the_ir_agrees(lexer in any_lexer(), s in input()) {
        let Ok(ir) = LexIr::of_modes(&lexer) else {
            return Ok(());
        };
        match (lexer.lex_spans(s.chars()), ir.spans(&s)) {
            (Ok(reference), Ok(fast)) => prop_assert_eq!(reference, fast),
            (Err(ModedLexError::Stuck(a)), Err(ModedLexError::Stuck(b))) => {
                prop_assert_eq!(a.offset, b.offset);
            }
            (a, b) => prop_assert_eq!(a, b),
        }
    }

    /// Streaming with the caller's stack matches the resident walk at
    /// every chunk size.
    #[test]
    fn streaming_agrees_at_every_chunk_size(lexer in any_lexer(), s in input()) {
        let Ok(ir) = LexIr::of_modes(&lexer) else {
            return Ok(());
        };
        let whole = ir.spans(&s);
        // The IR's stream is its whole read, an error with its expected set.
        for size in 1..=s.len().max(1) {
            prop_assert_eq!(&stream(&ir, &s, size), &whole, "size {}", size);
        }
    }

    /// The emitted scan gives the byte engine's tokens and verdict on these lexers,
    /// mostly on input close to what each one accepts.
    #[test]
    fn the_emitted_scan_agrees(
        parts in proptest::collection::vec(
            prop::sample::select(&[
                "<", "</", ">", "/>", "a", "b ", " ", "\n", "'", "!x", "é", "/*", "*/", "*", "/",
                "`", "${", "}", "{", "$", "\"", "$(", "(", ")", "x",
            ][..]),
            0..30,
        ),
    ) {
        let src = parts.concat();
        same_as_the_byte_engine(&src, &markup::IR, |s| markup::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
        same_as_the_byte_engine(&src, &comments::IR, |s| comments::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
        same_as_the_byte_engine(&src, &tpl::IR, |s| tpl::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
        same_as_the_byte_engine(&src, &sh::IR, |s| sh::structural(s).map(|t| (t.spans, t.kinds)), |e| e);
    }

    /// One mode with whitespace is a plain lexer: the same accept set.
    #[test]
    fn one_mode_is_a_plain_lexer(tokens in proptest::collection::vec(lang(MAIN), 1..4)) {
        let plain = Lexer::new(' ', sym(' '), tokens.clone()).is_ok();
        let moded = ModedLexer::new(vec![ws_mode(tokens.into_iter().map(t).collect())]).is_ok();
        prop_assert_eq!(plain, moded);
    }
}

// ---- the shapes, split everywhere ----

#[test]
fn the_shapes_stream_identically_at_every_chunk_size() {
    let cases: [(&LexIr, &str); 3] = [
        (&comments::IR, "a /* b /* c */ d */ e"),
        (&tpl::IR, "`a ${ { x } } b${`in ${y}`}$c`"),
        (&sh::IR, r#""a $(echo "b c" (d)) e""#),
    ];
    for (bytes, src) in cases {
        let whole = bytes.spans(src).unwrap();
        assert!(!kinds(&whole).is_empty());
        for size in 1..=src.len() {
            assert_eq!(stream(bytes, src, size).unwrap(), whole, "{src:?} at {size}");
        }
    }
}

/// Same bytes, two modes, two answers, and nothing remembered between
/// calls: the mode is an argument, and the stack is the caller's.
#[test]
fn the_step_is_pure_and_the_stack_is_the_callers() {
    let bytes = &tpl::IR;
    for _ in 0..2 {
        assert!(matches!(
            bytes.scan_step(0, b"$", 0, &mut 0, true),
            Step::Stuck(_)
        ));
        let mut pos = 0;
        let Step::Token { kind, start: 0, end: 1 } = bytes.scan_step(1, b"$", 0, &mut pos, true)
        else {
            panic!("`$` is a token of the text mode");
        };
        assert_eq!(kind, tpl::K_Dollar as usize);
        assert_eq!(pos, 1);
    }
}

/// A lexer's `IR` is a constant the macro wrote; it is the IR made of
/// the lexer while the program runs, and lexes as the byte engine does.
#[test]
fn the_baked_ir_is_the_ir_of_the_lexer() {
    assert_eq!(markup::IR, LexIr::of_modes(&markup::lexer()).unwrap());
    assert_eq!(tpl::IR, LexIr::of_modes(&tpl::lexer()).unwrap());
    assert_eq!(comments::IR, LexIr::of_modes(&comments::lexer()).unwrap());
    assert_eq!(sh::IR, LexIr::of_modes(&sh::lexer()).unwrap());
    for ir in [&markup::IR, &tpl::IR, &comments::IR, &sh::IR] {
        ir.verify().unwrap();
    }
    // `LITERALS` is what a bridge reads of the lexer's rules
    for (literals, lexer) in [(markup::LITERALS, markup::lexer()), (tpl::LITERALS, tpl::lexer())] {
        let of_rules: Vec<Option<String>> = lexer
            .regexes()
            .iter()
            .map(|re| re.literal().map(|chars| chars.into_iter().collect()))
            .collect();
        assert_eq!(literals.iter().map(|l| l.map(str::to_string)).collect::<Vec<_>>(), of_rules);
        assert!(literals.iter().any(Option::is_some) && literals.iter().any(Option::is_none));
    }
    let src = "`a ${ { x } } b${`in ${y}`}$c`";
    let mut by_ir = Vec::new();
    let open = tpl::IR.lex_str(src, |kind, from, to| by_ir.push((kind, from, to))).unwrap();
    let (spans, left) = tpl::IR.spans_open(src).unwrap();
    assert_eq!((by_ir, open), (spans.iter().map(|t| (t.kind, t.start, t.start + t.len)).collect(), left));
}

// ---- a use in a mode: the include lane's mode form ----

/// The parser a `use` includes: a sum, whose `+` is written as the text
/// it is and not declared a token of its own.
mod inner {
    parso::parser! {
        pub sum {
            ws = [' '];
            let digit = ['0'..='9'];
            Num = digit+;
            start sum;
            rule sum { lhs:Num "+" rhs:Num }
        }
    }
}

// The `${ expr }` template: `interp` is the mode the string is read in,
// `${` entering it and `}` leaving, and the sum included in it — so what
// stands between the two is the included parser's language, its `+` the
// mode's own token, the same text as the top level's.
parso::parser! {
    pub interp {
        use inner::sum as d in interp;
        ws = [' '];
        Word = ['a'..='z']+;
        Plus = "+";
        Open = "${" => push interp;
        mode interp { ws = [' ']; Close = "}" => pop; }
        start tpl;
        rule tpl { parts:part+ }
        rule part {
            sum = "sum",
            Open on:d_sum Close = "interp",
        }
        rule sum { lhs:Word "+" rhs:Word }
    }
}

/// The same text both outside the mode and inside it: `+` is the top
/// level's `Plus` there and the mode's `DPlus` in it, one text two
/// tokens, and a rule that writes it says the one of where it is —
/// the includer's own rule the top level's, the included rule the
/// mode's.
#[test]
fn a_use_in_a_mode_parses_the_included_language_between_the_braces() {
    let text = "left + right ${ 1 + 2 } after + more";
    let tree = interp::parse(text).expect("the one text parses on both sides of the mode");
    let interp::Tpl { parts, .. } = &tree;
    // Outside the mode: the includer's own `+`, its rule its own.
    let interp::PartKind::Sum(outer) = &parts[0].kind else { panic!("the first part is a sum: {parts:?}") };
    assert_eq!((outer.lhs, outer.rhs), ("left", "right"));
    assert_eq!(outer.span().range(), 0..12);
    // Inside the mode: the included `d_sum` between `${` and `}`, its
    // `+` the mode's token and not the top level's.
    let interp::PartKind::Interp { on: inner } = &parts[1].kind else { panic!("the second part is an interpolation: {parts:?}") };
    let interp::DSum { lhs, rhs, .. } = inner;
    assert_eq!((*lhs, *rhs), ("1", "2"));
    assert_eq!(inner.span().range(), 16..21);
    assert_eq!(parts[1].span().range(), 13..23);
    // The rest is the top level's again, the mode left.
    let interp::PartKind::Sum(after) = &parts[2].kind else { panic!("the last part is a sum: {parts:?}") };
    assert_eq!((after.lhs, after.rhs), ("after", "more"));
    // The union is flat: whoever includes this one fetches the mode and
    // its tokens, and no `use` of its own.
    assert!(interp::DSL.contains("mode interp") && !interp::DSL.contains("use "), "{}", interp::DSL);
    // A sum cut short in the mode is refused where it stops, and a
    // token of the mode is not one of the top level outside it.
    assert!(interp::parse("${ 1 + }").unwrap_err().offset().is_some());
    assert!(interp::parse("1 + 2").is_err(), "the mode's tokens are not the top level's");
}

// ---- Shared tokens across modes with distinct transitions ----

parso::parser! {
    pub shared_modes {
        ws = [' '];
        ignore Note = "/*" [^'*']* "*/";
        Word = ['a'..='z']+;
        Brace = '{' => push inner;
        mode inner {
            ws = [' '];
            ignore Note = "/*" [^'*']* "*/";
            Word = ['a'..='z']+;
            Num = ['0'..='9']+;
            Brace = '{' => push inner;
            End = '}' => pop;
        }
        start doc;
        rule doc { parts:item+ }
        rule item {
            Word = "word",
            Brace inner:entry* End = "block",
        }
        rule entry {
            Word = "word",
            Num = "num",
            Brace inner:entry* End = "nested",
        }
    }
}

#[test]
fn shared_tokens_across_modes_work_in_aot_handle_and_print() {
    let input = "alpha /* c1 */ { beta 1 /* c2 */ { gamma 2 } } delta";
    let tree = shared_modes::parse(input).expect("shared tokens parse");
    assert_eq!(tree.parts.len(), 3);

    // Handle (interpreter) agrees and preserves exact lossless print.
    let handle = shared_modes::handle();
    assert!(handle.parse(input).is_ok());
    let lossless = handle.lossless(input.as_bytes()).expect("lossless");
    assert_eq!(lossless.print(), input.as_bytes());

    // Lexer print round-trips a scan containing shared tokens in both modes.
    let lex_in = "alpha { beta 1 { gamma 2 } } delta";
    let scan = shared_modes::token::structural(lex_in).expect("scan");
    let tokens: Vec<(u32, &[u8])> = scan
        .kinds
        .iter()
        .zip(&scan.spans)
        .map(|(&k, &(a, b))| (u32::from(k), &lex_in.as_bytes()[a as usize..b as usize]))
        .collect();
    let printed = handle.print(&tokens).expect("handle::print round-trip");
    assert_eq!(String::from_utf8(printed).unwrap(), lex_in);

    // Shared `Word` and `Note` share one flat kind (not duplicated per mode).
    let kinds = handle.kinds();
    assert_eq!(kinds.iter().filter(|k| k.as_str() == "Word").count(), 1, "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| k.as_str() == "Note").count(), 1, "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| k.as_str() == "Brace").count(), 1, "{kinds:?}");
}

// ---- Path B (total_states > 512) & shared-token spelling selection ----

parso::lexer! {
    pub Pathb {
        ws = [' '];
        Lit = ['a'];
        Enter = '{' => push inner;
        BigA = ['x']{300};
        mode inner {
            ws = [' '];
            Lit = 'a';
            Exit = '}' => pop;
            BigB = ['y']{300};
            Word = ['z']+;
        }
    }
}

#[test]
fn path_b_moded_scanner_resets_left_local_and_picks_literal_spelling() {
    // Shared token `Lit` was defined as class `['a']` in main and literal `'a'` in inner.
    assert_eq!(pathb::LITERALS[pathb::K_Lit as usize], Some("a"));

    // Transitioning into `inner`, matching non-leaving `Word`, and leaving via `Exit`
    // must match the IR engine identically (no stale `left_local` carry-over in Path B).
    let input = "a { a zz } a";
    let got = pathb::structural(input).expect("Path B scan");
    let ir_spans = pathb::IR.spans(input).expect("IR scan");
    assert_eq!(got.kinds.len(), ir_spans.len());
    for ((k, &(a, b)), ir) in got.kinds.iter().zip(&got.spans).zip(&ir_spans) {
        assert_eq!(*k as usize, ir.kind);
        assert_eq!((a as usize, (b - a) as usize), (ir.start, ir.len));
    }
}
