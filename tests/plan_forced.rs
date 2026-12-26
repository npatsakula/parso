//! How many of a lexer's states are code only changes speed: with any number
//! forced, the rest walked by the IR's tables, the tokens and the errors are
//! those of the default, on every surface a lexer emits. With one state coded
//! all but a token's first byte is the tables', so the code is held to them.
#![cfg(feature = "macros")]

use parso::lex::LexError;
use parso_test_support::Rng;

type Out = Result<(Vec<(u32, u32)>, Vec<u8>), LexError>;

/// One lexer's entry points in a common form. Emitted `Structural`s are
/// distinct types per module, hence the macro.
struct Surfaces {
    name: &'static str,
    lex: fn(&str) -> Out,
    pull: fn(&str) -> Out,
    structural: fn(&str) -> Out,
    /// The chunked source, its default bound, collected to the end.
    chunks: fn(&str) -> Out,
}

/// `$module`'s tokens by `TokenSource`, a chunk at a time into one buffer
/// reused across them, to the end; an error drops what came before it, as
/// `structural` does.
macro_rules! by_chunks {
    ($module:ident) => {
        (|t: &str| {
            let mut src = $module::TokenSource::new(t);
            let mut out = $module::Structural { spans: vec![], kinds: vec![] };
            let (mut spans, mut kinds) = (vec![], vec![]);
            loop {
                match src.next_chunk(&mut out)? {
                    $module::Chunk::More => {
                        assert!(!out.spans.is_empty() && out.spans.len() <= $module::TokenSource::CHUNK);
                    }
                    $module::Chunk::End(_) => {
                        assert!(out.spans.len() <= $module::TokenSource::CHUNK);
                        spans.extend_from_slice(&out.spans);
                        kinds.extend_from_slice(&out.kinds);
                        return Ok((spans, kinds));
                    }
                }
                spans.extend_from_slice(&out.spans);
                kinds.extend_from_slice(&out.kinds);
            }
        }) as fn(&str) -> Out
    };
}

macro_rules! surfaces {
    ($module:ident) => {
        Surfaces {
            name: stringify!($module),
            lex: |t| $module::lex(t).map(|s| (s.spans, s.kinds)),
            pull: |t| {
                let (bytes, mut pos) = (t.as_bytes(), 0);
                let (mut spans, mut kinds, mut failed) = (vec![], vec![], Default::default());
                while let Some((kind, start, len)) = $module::next_token(bytes, &mut pos, &mut failed)? {
                    assert!(len > 0, "an empty token would never end the loop");
                    spans.push((start as u32, (start + len) as u32));
                    kinds.push(kind);
                }
                Ok((spans, kinds))
            },
            structural: |t| $module::structural(t).map(|s| (s.spans, s.kinds)),
            chunks: by_chunks!($module),
        }
    };
}

/// Numbers, strings, escapes, keywords and punctuation: every decision applies.
macro_rules! rich {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' ' '\n' '\t'];
                Str = '"' ([^'"' '\\'] | '\\' ['"' '\\' 'n'] | '\\' 'u' ['0'..='9' 'a'..='f'] ['0'..='9' 'a'..='f'])* '"';
                Num = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
                LBrace = '{';
                RBrace = '}';
                Comma = ',';
                Colon = ':';
                True = "true";
                Null = "null";
            }
        }
    };
}

rich!(RichDefault);
rich!(Rich1, states = 1);
rich!(Rich2, states = 2);
rich!(Rich3, states = 3);
rich!(Rich5, states = 5);
rich!(Rich8, states = 8);
rich!(Rich13, states = 13);
rich!(Rich21, states = 21);

/// A required run, a run in a non-ASCII-range class beside it, and a different
/// range, so word walks meet other bounds than the digits.
macro_rules! other_ranges {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' '];
                Tag = '#' ['a'..='f']+ ('.' ['0'..='9' 'x']+)?;
                Comma = ',';
                Semi = ';';
            }
        }
    };
}

other_ranges!(OtherDefault);
other_ranges!(Other1, states = 1);
other_ranges!(Other2, states = 2);
other_ranges!(Other4, states = 4);

/// A text run over a class of many ranges that continues through high bytes:
/// what a structural run arm walks.
macro_rules! words {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' ' '\n'];
                Word = [^'<' '>' '/' '=' '"' ' ' '\n']+;
                Eq = '=';
                Lt = '<';
                Gt = '>';
            }
        }
    };
}

words!(WordsDefault);
words!(Words1, states = 1);
words!(Words2, states = 2);
words!(Words3, states = 3);

/// Bodies that need an automaton: a quoted form with checked entities, and a
/// `<`-family with comments, whose close spans several bytes.
macro_rules! markup {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' ' '\n'];
                Word = [^'<' '>' '"' '&' ' ' '\n']+;
                Attr = '"' ([^'"' '<' '&'] | '&' ("lt" | "amp") ';')* '"';
                Lt = '<';
                LtSlash = "</";
                Comment = '<' '!' '-' '-' ([^'-'] | '-' [^'-'])* '-'? '-' '-' '>';
                Gt = '>';
            }
        }
    };
}

markup!(MarkupDefault);
markup!(Markup1, states = 1);
markup!(Markup3, states = 3);
markup!(Markup6, states = 6);
markup!(Markup10, states = 10);
markup!(Markup16, states = 16);

/// States no layout of blocks and loops takes whole: after the first `x`
/// the pairs are a knot come into at two places, at an `x` and at a `y`;
/// and a token whose start is come back to, alone in its lexer.
macro_rules! knot {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' '];
                Pairs = 'x'? ('x' 'y')* 'z';
                Dot = '.';
            }
        }
    };
}

knot!(KnotDefault);
knot!(Knot1, states = 1);
knot!(Knot2, states = 2);
knot!(Knot4, states = 4);

macro_rules! again {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' '];
                Round = ('p' 'q')* 'r';
            }
        }
    };
}

again!(AgainDefault);
again!(Again1, states = 1);

/// Modes: a tag's own tokens, a string that is left by its close, and a
/// kind that changes the mode among final states that do not.
macro_rules! moded {
    ($name:ident $(, $($plan:tt)*)?) => {
        parso::lexer! {
            $(#[plan($($plan)*)])?
            pub $name {
                ws = [' ' '\n'];
                Open = '<' => push tag;
                Word = [^'<' ' ' '\n']+;
                mode tag {
                    ws = [' '];
                    Name = ['a'..='z']+ ('-' ['a'..='z' '0'..='9']+)*;
                    Eq = '=';
                    Comma = ',';
                    Semi = ';';
                    Quote = '"' => push text;
                    Close = '>' => pop;
                    Slash = "/>" => pop;
                }
                mode text {
                    Chars = [^'"' '&' '<']+;
                    Entity = '&' ("lt" | "amp" | '#' ['0'..='9']+) ';';
                    End = '"' => pop;
                }
            }
        }
    };
}

moded!(ModedDefault);
moded!(Moded1, states = 1);
moded!(Moded2, states = 2);
moded!(Moded4, states = 4);

/// Run lengths 0–24 cross every word boundary the walks have.
fn rich_token(r: &mut Rng, out: &mut String) {
    match r.below(9) {
        0..=2 => {
            if r.below(3) == 0 {
                out.push('-');
            }
            if r.below(6) == 0 {
                out.push('0');
            } else {
                out.push((b'1' + r.below(9) as u8) as char);
                let n = r.below(25);
                r.digits(out, n);
            }
            if r.below(3) == 0 {
                out.push('.');
                let n = r.below(25);
                r.digits(out, n);
            }
            if r.below(4) == 0 {
                out.push(if r.below(2) == 0 { 'e' } else { 'E' });
                match r.below(3) {
                    0 => out.push('+'),
                    1 => out.push('-'),
                    _ => {}
                }
                let n = r.below(25);
                r.digits(out, n);
            }
        }
        3..=4 => {
            out.push('"');
            for _ in 0..r.below(40) {
                match r.below(14) {
                    0 => out.push_str("\\\""),
                    1 => out.push_str("\\u0a"),
                    2 => out.push('é'),
                    _ => out.push((b'a' + r.below(26) as u8) as char),
                }
            }
            out.push('"');
        }
        5 => out.push_str(["{", "}", ",", ":"][r.below(4) as usize]),
        6 => out.push_str(["true", "null"][r.below(2) as usize]),
        _ => out.push_str([" ", "\n", "\t  "][r.below(3) as usize]),
    }
}

fn other_token(r: &mut Rng, out: &mut String) {
    match r.below(4) {
        0 | 1 => {
            out.push('#');
            for _ in 0..r.below(25) {
                out.push((b'a' + r.below(6) as u8) as char);
            }
            if r.below(2) == 0 {
                out.push('.');
                for _ in 0..r.below(25) {
                    out.push(if r.below(5) == 0 { 'x' } else { (b'0' + r.below(10) as u8) as char });
                }
            }
        }
        2 => out.push_str([",", ";"][r.below(2) as usize]),
        _ => out.push(' '),
    }
}

/// A few tokens, sometimes damaged. Stays valid UTF-8: the lexers take `&str`.
fn document(r: &mut Rng, token: fn(&mut Rng, &mut String)) -> String {
    let mut s = String::new();
    for _ in 0..1 + r.below(12) {
        token(r, &mut s);
        if r.below(2) == 0 {
            s.push(' ');
        }
    }
    if r.below(3) == 0 && !s.is_empty() {
        let mut at = r.below(s.len() as u64) as usize;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        match r.below(3) {
            0 => {
                s.remove(at);
            }
            1 => s.insert(at, ['"', '\\', '.', 'e', '-', '#', '~', 'é'][r.below(8) as usize]),
            _ => s.truncate(at),
        }
    }
    s
}

/// Words of every class edge: ASCII neighbours of the excluded bytes, controls,
/// and two, three and four-byte characters, so high bytes meet the walk.
fn word_token(r: &mut Rng, out: &mut String) {
    // U+80, U+BF and U+10FFFF hold the lowest and highest continuation bytes.
    const CHARS: [char; 15] = ['a', 'Z', '0', ';', '?', '\u{1}', '\u{7f}', 'é', '€', '𝄞', '.', '-', '\u{80}', '\u{bf}', '\u{10ffff}'];
    match r.below(5) {
        0 => out.push('='),
        1 => out.push('<'),
        2 => out.push('>'),
        _ => {
            for _ in 0..1 + r.below(24) {
                out.push(CHARS[r.below(15) as usize]);
            }
        }
    }
    // A byte no token starts with, so some documents are errors.
    if r.below(30) == 0 {
        out.push('/');
    }
    out.push(if r.below(3) == 0 { '\n' } else { ' ' });
}

/// Bodies of every length around the word walks, with entities, high bytes and
/// near-closes in them, plus the forms that fail inside a body.
fn markup_token(r: &mut Rng, out: &mut String) {
    const BODY: [&str; 10] = ["a", "é", "€", "𝄞", "\u{80}", "\u{10ffff}", "-", "&lt;", "&amp;", "--x"];
    let body = |r: &mut Rng, out: &mut String, pick: u64| {
        for _ in 0..r.below(40) {
            out.push_str(BODY[r.below(pick) as usize]);
        }
    };
    match r.below(12) {
        0..=3 => {
            out.push('"');
            body(r, out, 9);
            out.push('"');
        }
        4 | 5 => {
            out.push_str("<!--");
            body(r, out, 7);
            out.push_str("-->");
        }
        6 => out.push_str("\"bad&nope;\""),
        7 => out.push_str("<!-- never closed --"),
        8 => out.push_str("</"),
        9 => out.push('<'),
        10 => out.push('>'),
        _ => out.push_str("word"),
    }
    out.push(' ');
}

fn truncations(s: &str) -> impl Iterator<Item = &str> {
    (0..=s.len()).filter(|&i| s.is_char_boundary(i)).map(|i| &s[..i])
}

/// The first document where a surface of `b` differs from `a`.
fn first_divergence(a: &Surfaces, b: &Surfaces, docs: &[String]) -> Option<String> {
    let surfaces: [(&str, fn(&str) -> Out, fn(&str) -> Out); 4] = [
        ("lex", a.lex, b.lex),
        ("pull", a.pull, b.pull),
        ("structural", a.structural, b.structural),
        ("chunks", a.chunks, b.chunks),
    ];
    for doc in docs {
        for t in truncations(doc).step_by(1 + doc.len() / 8) {
            for (name, fa, fb) in surfaces {
                let (x, y) = (fa(t), fb(t));
                if x != y {
                    return Some(format!(
                        "{} {name} on {t:?}:\n  default {x:?}\n  forced  {y:?}",
                        b.name
                    ));
                }
            }
        }
        for (name, fa, fb) in surfaces {
            let (x, y) = (fa(doc), fb(doc));
            if x != y {
                return Some(format!("{} {name} on {doc:?}:\n  default {x:?}\n  forced  {y:?}", b.name));
            }
        }
    }
    None
}

/// The first document where `a`'s chunked source is not its `structural`
/// and its `lex`: every forced budget is held to the default's chunked
/// scan beside, so each is held to the default whole.
fn first_chunk_divergence(a: &Surfaces, docs: &[String]) -> Option<String> {
    let chunked = Surfaces { name: "chunks", lex: a.chunks, pull: a.chunks, structural: a.chunks, chunks: a.chunks };
    first_divergence(a, &chunked, docs)
}

fn corpus(seed: u64, token: fn(&mut Rng, &mut String), n: usize) -> Vec<String> {
    let mut r = Rng(seed);
    (0..n).map(|_| document(&mut r, token)).collect()
}

fn rich_variants() -> Vec<Surfaces> {
    vec![
        surfaces!(rich1), surfaces!(rich2), surfaces!(rich3), surfaces!(rich5),
        surfaces!(rich8), surfaces!(rich13), surfaces!(rich21),
    ]
}

#[test]
fn every_forced_budget_matches_the_default_on_rich_tokens() {
    let docs = corpus(0x1234_5678_9ABC_DEF1, rich_token, 300);
    let base = surfaces!(richdefault);
    let (mut ok, mut err, mut long_runs) = (0, 0, 0);
    for d in &docs {
        match (base.structural)(d) {
            Ok((spans, kinds)) => {
                ok += 1;
                long_runs += spans.iter().zip(&kinds).filter(|((s, e), k)| {
                    **k == 1 && e - s >= 17
                }).count();
            }
            Err(_) => err += 1,
        }
    }
    assert!(ok > 40 && err > 40, "the corpus must exercise both paths: {ok} ok, {err} err");
    assert!(long_runs > 25, "long runs must cross word boundaries: {long_runs}");
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    for v in rich_variants() {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_budget_matches_the_default_on_other_ranges() {
    let docs = corpus(0xDEAD_BEEF_0BAD_F00D, other_token, 300);
    let base = surfaces!(otherdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    for v in [surfaces!(other1), surfaces!(other2), surfaces!(other4)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_budget_matches_the_default_on_words() {
    let docs = corpus(0xFEED_FACE_CAFE_BEEF, word_token, 300);
    let base = surfaces!(wordsdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    for v in [surfaces!(words1), surfaces!(words2), surfaces!(words3)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_budget_matches_the_default_on_markup() {
    let docs = corpus(0xABAD_1DEA_F00D_CAFE, markup_token, 300);
    let base = surfaces!(markupdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    for v in [surfaces!(markup1), surfaces!(markup3), surfaces!(markup6), surfaces!(markup10), surfaces!(markup16)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

/// The harness has to be able to see the bug it exists for: a walk that stops
/// early once a run reaches a second word.
#[test]
fn a_wrong_variant_is_caught() {
    fn wrong(t: &str) -> Out {
        richdefault::structural(t).map(|s| {
            let spans = s
                .spans
                .iter()
                .zip(&s.kinds)
                .map(|(&(a, b), &k)| if k == 1 && b - a > 8 { (a, b - 1) } else { (a, b) })
                .collect();
            (spans, s.kinds)
        })
    }
    let base = surfaces!(richdefault);
    let bad = Surfaces { name: "wrong", structural: wrong, ..surfaces!(richdefault) };
    let docs = corpus(0x1234_5678_9ABC_DEF1, rich_token, 200);
    let found = first_divergence(&base, &bad, &docs).expect("the harness must notice");
    assert!(found.contains("wrong structural"), "{found}");
}

fn pieces(seed: u64, pieces: &'static [&'static str], n: usize) -> Vec<String> {
    let mut r = Rng(seed);
    (0..n).map(|_| (0..r.below(14)).map(|_| pieces[r.below(pieces.len() as u64) as usize]).collect()).collect()
}

#[test]
fn every_forced_budget_matches_the_default_on_knots() {
    let docs = pieces(0x0DDB_A11C_0FFE_E000, &["x", "y", "z", ".", " ", "xy", "xyxy", "xxyxyz", "xyxyxyz"], 4000);
    let base = surfaces!(knotdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 100 && ok < 3900, "both paths: {ok} of {}", docs.len());
    let long = docs.iter().filter_map(|d| (base.structural)(d).ok()).flat_map(|(spans, _)| spans).filter(|(s, e)| e - s >= 6).count();
    assert!(long > 20, "tokens that go round the knot: {long}");
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    for v in [surfaces!(knot1), surfaces!(knot2), surfaces!(knot4)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
    let docs = pieces(0x5EED_5EED_5EED_5EED, &["p", "q", "r", " ", "pq", "pqr"], 2000);
    let base = surfaces!(againdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 100 && ok < 1900, "both paths: {ok} of {}", docs.len());
    if let Some(d) = first_chunk_divergence(&base, &docs) {
        panic!("{d}");
    }
    if let Some(d) = first_divergence(&base, &surfaces!(again1), &docs) {
        panic!("{d}");
    }
}

/// A lexer with modes: its one surface, the scan with the modes left open,
/// with a budget forced and by the IR's interpreter.
#[test]
fn every_forced_budget_matches_the_default_on_modes() {
    type Open = Result<(Vec<(u32, u32)>, Vec<u8>, usize), String>;
    macro_rules! open {
        ($module:ident) => {
            (|t: &str| $module::structural_open(t).map(|(s, depth)| (s.spans, s.kinds, depth)).map_err(|e| format!("{e:?}"))) as fn(&str) -> Open
        };
    }
    let by_ir: fn(&str) -> Open = |t| {
        modeddefault::IR
            .spans_open(t)
            .map(|(spans, depth)| {
                (spans.iter().map(|s| (s.start as u32, (s.start + s.len) as u32)).collect(), spans.iter().map(|s| s.kind as u8).collect(), depth)
            })
            .map_err(|e| format!("{e:?}"))
    };
    let docs = pieces(
        0xA5A5_5A5A_1234_4321,
        &["<", ">", "/>", "a", "b-1", "=", ",", ";", "\"", "&lt;", "&#12;", "&", " ", "\n", "é", "word", "x y", "-", "/"],
        6000,
    );
    let base = open!(modeddefault);
    let chunked: fn(&str) -> Open = |t| {
        let mut src = modeddefault::TokenSource::new(t);
        let mut out = modeddefault::Structural { spans: vec![], kinds: vec![] };
        let (mut spans, mut kinds) = (vec![], vec![]);
        loop {
            match src.next_chunk(&mut out).map_err(|e| format!("{e:?}")) {
                Ok(modeddefault::Chunk::More) => {
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                }
                Ok(modeddefault::Chunk::End(depth)) => {
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                    return Ok((spans, kinds, depth));
                }
                Err(e) => return Err(e),
            }
        }
    };
    let (ok, deep) = (docs.iter().filter(|d| base(d).is_ok()).count(), docs.iter().filter(|d| matches!(base(d), Ok((_, _, depth)) if depth > 0)).count());
    assert!(ok > 300 && ok < 5700 && deep > 100, "both paths, and inputs that end inside a mode: {ok} and {deep} of {}", docs.len());
    for (name, other) in [("the IR", by_ir), ("chunks", chunked), ("1", open!(moded1)), ("2", open!(moded2)), ("4", open!(moded4))] {
        for doc in &docs {
            for t in truncations(doc) {
                assert_eq!(base(t), other(t), "{name} on {t:?}");
            }
        }
    }
}
