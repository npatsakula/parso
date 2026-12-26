//! Scan decisions only change speed: every forced shape gives the same tokens
//! and the same errors as the default plan, on every surface a lexer emits.
#![cfg(feature = "macros")]

use parso::lex::LexError;

type Out = Result<(Vec<(u32, u32)>, Vec<u8>), LexError>;

/// One lexer's entry points in a common form. Emitted `Structural`s are
/// distinct types per module, hence the macro.
struct Surfaces {
    name: &'static str,
    lex: fn(&str) -> Out,
    pull: fn(&str) -> Out,
    structural: fn(&str) -> Out,
}

macro_rules! surfaces {
    ($module:ident) => {
        Surfaces {
            name: stringify!($module),
            lex: |t| $module::lex(t).map(|s| (s.spans, s.kinds)),
            pull: |t| {
                let (bytes, mut pos) = (t.as_bytes(), 0);
                let (mut spans, mut kinds) = (vec![], vec![]);
                while let Some((kind, start, len)) = $module::next_token(bytes, &mut pos)? {
                    assert!(len > 0, "an empty token would never end the loop");
                    spans.push((start as u32, (start + len) as u32));
                    kinds.push(kind);
                }
                Ok((spans, kinds))
            },
            structural: |t| $module::structural(t).map(|s| (s.spans, s.kinds)),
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
rich!(RichBytes, staged_run = bytes);
rich!(RichSwar, staged_run = swar);
rich!(RichHead2, staged_run = head2);
rich!(RichHead4, staged_run = head4);
rich!(RichHead8, staged_run = head8);
rich!(RichSite0, staged_run(0) = swar);
rich!(RichSite1, staged_run(1) = head4);
rich!(RichSite2, staged_run(2) = head8, staged_run(0) = head2);
rich!(RichSplit, single_byte_arms = split);
rich!(RichMerged, single_byte_arms = merged);
rich!(RichDispatch, body_skip = dispatch);
rich!(RichBody1, body_skip = head1);
rich!(RichBody2, body_skip = head2);
rich!(RichBody4, body_skip = head4);
rich!(RichAll, staged_run = swar, single_byte_arms = split, body_skip = dispatch);
rich!(RichAll2, staged_run = head8, body_skip = head4);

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
other_ranges!(OtherSwar, staged_run = swar);
other_ranges!(OtherHead4, staged_run = head4);
other_ranges!(OtherSite, staged_run(0) = head2);
other_ranges!(OtherSplit, single_byte_arms = split);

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
words!(WordsCompares, run_test = compares);
words!(WordsTable, run_test = table);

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
markup!(MarkupWalk, dfa_skip = walk);
markup!(MarkupNeedles, dfa_skip = needles);
markup!(MarkupNeedlesTable, dfa_skip = needles, run_test = table);

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn digits(&mut self, out: &mut String, n: u64) {
        for _ in 0..n {
            out.push((b'0' + self.below(10) as u8) as char);
        }
    }
}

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
    let surfaces: [(&str, fn(&str) -> Out, fn(&str) -> Out); 3] = [
        ("lex", a.lex, b.lex),
        ("pull", a.pull, b.pull),
        ("structural", a.structural, b.structural),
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

fn corpus(seed: u64, token: fn(&mut Rng, &mut String), n: usize) -> Vec<String> {
    let mut r = Rng(seed);
    (0..n).map(|_| document(&mut r, token)).collect()
}

fn rich_variants() -> Vec<Surfaces> {
    vec![
        surfaces!(richbytes), surfaces!(richswar), surfaces!(richhead2),
        surfaces!(richhead4), surfaces!(richhead8), surfaces!(richsite0),
        surfaces!(richsite1), surfaces!(richsite2), surfaces!(richsplit),
        surfaces!(richmerged), surfaces!(richdispatch), surfaces!(richbody1),
        surfaces!(richbody2), surfaces!(richbody4), surfaces!(richall),
        surfaces!(richall2),
    ]
}

#[test]
fn every_forced_shape_matches_the_default_on_rich_tokens() {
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
    for v in rich_variants() {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_shape_matches_the_default_on_other_ranges() {
    let docs = corpus(0xDEAD_BEEF_0BAD_F00D, other_token, 300);
    let base = surfaces!(otherdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    for v in [surfaces!(otherswar), surfaces!(otherhead4), surfaces!(othersite), surfaces!(othersplit)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_shape_matches_the_default_on_words() {
    let docs = corpus(0xFEED_FACE_CAFE_BEEF, word_token, 300);
    let base = surfaces!(wordsdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    for v in [surfaces!(wordscompares), surfaces!(wordstable)] {
        if let Some(d) = first_divergence(&base, &v, &docs) {
            panic!("{d}");
        }
    }
}

#[test]
fn every_forced_shape_matches_the_default_on_markup() {
    let docs = corpus(0xABAD_1DEA_F00D_CAFE, markup_token, 300);
    let base = surfaces!(markupdefault);
    let ok = docs.iter().filter(|d| (base.structural)(d).is_ok()).count();
    assert!(ok > 40 && ok < 260, "both paths: {ok} of {}", docs.len());
    for v in [surfaces!(markupwalk), surfaces!(markupneedles), surfaces!(markupneedlestable)] {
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
