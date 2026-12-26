//! The compiled scan held to the interpreter's: the same kinds and
//! spans, the same error at the same byte, at the ends of its buffers,
//! through its modes and under threads.

#![cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]

use parso_dsl::handle::{Handle, Scan};
use parso_dsl::text;
use parso_core::ir_walk::{Backend, Interp};
use parso_jit_cranelift::Cranelift;
use std::sync::Arc;

/// Modes that are pushed, left and gone to, a number that may have to
/// give back a dot, a string with escapes and no control character, one
/// that ends at any of four bytes, whitespace of two bytes and of ten,
/// and a comment the grammar does not see.
const TPL: &str = r#"tpl {
    ws    = [' ' '\n'];
    Num   = ['0'..='9']+ ( '.' ['0'..='9']+ )?;
    Id    = ['a'..='z'] ['a'..='z' '0'..='9' '_']*;
    Str   = '"' ( [^'"' '\\' '\u{0}'..='\u{1f}'] | '\\' [^'\u{0}'] )* '"';
    Open  = '{' => push main;
    Close = '}' => pop;
    Tag   = '<' => push tag;
    Hash  = '#' => push comment;
    mode tag {
        ws   = [' ' '\t' '\n' '\r' ',' ';' '!' '?' '@' '~'];
        Name = ['a'..='z']+;
        Sq   = '\'' [^'\'' '<' '>' '&']* '\'';
        Eq   = '=' => goto value;
        End  = '>' => pop;
    }
    mode value {
        Val = ['0'..='9' 'a'..='f']+ => goto tag;
    }
    mode comment {
        Words   = [^'\n']+;
        EndLine = '\n' => pop;
    }
    ignore Hash, Words, EndLine;
    start doc;
    rule doc { = "none", doc item = "more" }
    rule item { Num = "num", Id = "id", Str = "str", Open doc Close = "block", Tag attrs End = "tag" }
    rule attrs { = "none", attrs Name = "flag", attrs Name Eq Val = "pair", attrs Sq = "quoted" }
}"#;

fn handles(text: &str) -> [Handle; 3] {
    let parser = text::parser(text).unwrap();
    let [interp, jit, checked] =
        [Arc::new(Interp) as Arc<dyn Backend>, Arc::new(Cranelift::new()), Arc::new(Cranelift::checked())].map(|backend| Handle::build(&parser).unwrap().with_backend(backend));
    assert_eq!((interp.declined(), jit.declined(), checked.declined()), (None, None, None));
    [interp, jit, checked]
}

fn lexed(handle: &Handle, input: &str) -> Result<Scan, (usize, String)> {
    handle.lex(input).map_err(|e| (e.offset().unwrap(), e.message()))
}

/// The three handles lex `input` alike; whether it was taken.
fn alike(handles: &[Handle; 3], input: &str) -> bool {
    let want = lexed(&handles[0], input);
    assert_eq!(lexed(&handles[1], input), want, "{input:?}");
    assert_eq!(lexed(&handles[2], input), want, "{input:?}");
    want.is_ok()
}

/// Every text of up to five of these pieces.
#[test]
fn every_short_input_is_lexed_as_the_interpreter_lexes_it() {
    let handles = handles(TPL);
    let pieces = ["a", "7", ".", "\"", "\\", "{", "}", "<", ">", "=", "#", "\n", " ", "é", ",", "'", "&"];
    let (mut taken, mut refused) = (0, 0);
    for len in 0..=5u32 {
        for mut code in 0..pieces.len().pow(len) {
            let input: String = (0..len)
                .map(|_| {
                    let piece = pieces[code % pieces.len()];
                    code /= pieces.len();
                    piece
                })
                .collect();
            match alike(&handles, &input) {
                true => taken += 1,
                false => refused += 1,
            }
        }
    }
    println!("{taken} taken, {refused} refused");
    assert!(taken > 50_000 && refused > 50_000, "{taken} {refused}");
}

/// Past the first room of each buffer and at the end of the input:
/// tokens a byte apart, modes thousands deep, runs longer than a word of
/// every way and of whitespace, and each cut at every byte.
#[test]
fn long_inputs_and_every_cut_of_them() {
    let handles = handles(TPL);
    let deep = format!("{}{}", "{".repeat(5000), "}".repeat(5000));
    let long = [
        "a ".repeat(50_000),
        "{}".repeat(30_000),
        deep.clone(),
        deep[..7000].to_string(),
        format!("{} x", "{<".repeat(3000)),
        format!("\"{}\" {} {}.{} {}", "ж\\\"plain text of some length ".repeat(300), "1".repeat(3000), "2".repeat(41), "3".repeat(17), "name_0".repeat(500)),
        format!("a{}b{}c", " ".repeat(1001), "\n".repeat(77)),
        format!("<a{}b =0f{}c 'é{}'>", "\t".repeat(90), ",;!?@~ \r\n".repeat(40), "quoted \"text\" of some length ж".repeat(200)),
        format!("a # {} é", "words ".repeat(400)),
    ];
    let mut taken = 0;
    for input in &long {
        taken += usize::from(alike(&handles, input));
    }
    assert_eq!(taken, 7);
    let mixed = "ab 12.5 7. \"s\\\"t é\" {x{<a b=1f c>}} # note é\n<k=0 'q é 0123456789abcdef'>12345678901234567890.1234567890 \"0123456789abcdef\" # end";
    let mut cuts = 0;
    for at in (0..=mixed.len()).filter(|at| mixed.is_char_boundary(*at)) {
        alike(&handles, &mixed[..at]);
        alike(&handles, &format!("{}{}", " ".repeat(at % 19), &mixed[at..]));
        cuts += 1;
    }
    assert!(cuts > 90);
    // A comment may be the last thing there is; a block may not.
    assert!(alike(&handles, "a # the end"));
    assert!(!alike(&handles, "a {"));
    assert!(!alike(&handles, "a { # the end"));
}

/// Texts made of pieces by chance, a few hundred pieces long.
#[test]
fn made_texts_are_lexed_alike() {
    let handles = handles(TPL);
    let pieces = [
        "name", "x_1", "42", "3.14", "\"str\"", "\"e\\\\s\\\"c\"", "\"é ж\"", "{a}", "{{}}", "<a b=c0 d>", "<>", "<'' a 'quoted é = \"text\"'>", "# c\n", " ", "  ", "        ", "\n", "\n    ",
        // Refused, or left open.
        "0.", "{", "}", "<", ">", "=", "#", "\t", "é", "\\", ".",
    ];
    let (mut seed, mut taken) = (0x9E37_79B9_7F4A_7C15u64, 0);
    for _ in 0..3000 {
        let mut input = String::new();
        loop {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // The pieces that are refused come seldom.
            let piece = (seed >> 8) as usize % if seed % 64 == 0 { pieces.len() } else { pieces.len() - 11 };
            input.push_str(pieces[piece]);
            if seed >> 40 & 255 == 0 {
                break;
            }
        }
        taken += usize::from(alike(&handles, &input));
    }
    println!("{taken} taken of 3000");
    assert!(taken > 100 && taken < 2900, "{taken}");
}

/// A whole parse by the compiled scan and walk is the interpreter's.
#[test]
fn a_handle_parses_as_it_did() {
    let handles = handles(TPL);
    for input in ["a 1 \"s\" {b {c}} <k=0f flag 'q'> # c\n d", "", "{ # c", "a } b", "<a=>", "1.2.3", "{{{{a}}}}"] {
        let want = handles[0].parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset().unwrap(), e.message()));
        for handle in &handles[1..] {
            assert_eq!(handle.parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset().unwrap(), e.message())), want, "{input:?}");
        }
    }
}

/// The three scans of an IR: the interpreter's, compiled, and checked.
fn scans(ir: parso_core::ir::LexIr) -> [Arc<dyn parso_core::ir::CompiledScan>; 3] {
    use parso_core::ir_walk::{Backend, Interp};
    let ir = &Arc::new(ir);
    let ignored = vec![false; ir.kinds()];
    [Interp.scan(ir, &ignored), Cranelift::new().scan(ir, &ignored), Cranelift::checked().scan(ir, &ignored)].map(Result::unwrap)
}

/// The three scans lex `input` alike; whether it was taken.
fn scanned_alike(scans: &[Arc<dyn parso_core::ir::CompiledScan>; 3], input: &str) -> bool {
    let run = |scan: &Arc<dyn parso_core::ir::CompiledScan>| {
        let (mut kinds, mut spans) = (Vec::new(), Vec::new());
        scan.scan(input, &mut kinds, &mut spans).map(|end| (kinds, spans, end))
    };
    let want = run(&scans[0]);
    assert_eq!(run(&scans[1]), want, "{input:?}");
    assert_eq!(run(&scans[2]), want, "{input:?}");
    want.is_ok()
}

/// Whitespace that is no set of bytes: spaces, a space of two bytes, and
/// comments of `/* */` and `//`, skipped by the gap's own automaton,
/// longest first; a comment left open is the interpreter's error, or
/// tokens where the tokens take it.
#[test]
fn whitespace_of_comments_is_skipped_as_the_interpreter_skips_it() {
    use parso_core::lex::Lexer;
    use parso_core::re::Re;
    let s = |x: &str| Re::string(x.chars());
    let block = s("/*").concat(Re::not_set(['*']).union(Re::sym('*').plus().concat(Re::not_set(['*', '/']))).star()).concat(Re::sym('*').plus()).concat(Re::sym('/'));
    let line = s("//").concat(Re::not_set(['\n']).star());
    let ws = Re::union_all([Re::set([' ', '\n', '\u{a0}']), block, line]);
    let tokens = vec![Re::set('a'..='z').plus(), Re::set('0'..='9').plus(), Re::sym('*'), s("**"), Re::sym('-')];
    let ir = parso_core::ir::LexIr::of_text(&Lexer::new(' ', ws, tokens).unwrap()).unwrap();
    assert!(ir.dump().contains("ws an automaton"), "{}", ir.dump());
    let scans = scans(ir);
    let pieces = ["a", "1", " ", "\n", "/", "*", "\u{a0}", "/*x*/", "//", "é", "**/"];
    let (mut taken, mut refused) = (0, 0);
    for len in 0..=6u32 {
        for mut code in 0..pieces.len().pow(len) {
            let input: String = (0..len)
                .map(|_| {
                    let piece = pieces[code % pieces.len()];
                    code /= pieces.len();
                    piece
                })
                .collect();
            match scanned_alike(&scans, &input) {
                true => taken += 1,
                false => refused += 1,
            }
        }
    }
    assert!(taken > 300_000 && refused > 100_000, "{taken} {refused}");
    let long = [
        format!("a /* {} */ b // {}\n c", "a comment ** of / some * length é ".repeat(300), "x".repeat(5000)),
        format!("a{}b", "\u{a0} \n".repeat(3000)),
        format!("a /* {}", "open ** / ".repeat(400)),
        "a /* */* b".to_string(),
        "a /** / */ b ***/".to_string(),
        "1 //".to_string(),
    ];
    for input in &long {
        scanned_alike(&scans, input);
        for at in (0..=input.len()).step_by(7).filter(|at| input.is_char_boundary(*at)) {
            scanned_alike(&scans, &input[..at]);
            scanned_alike(&scans, &input[at..]);
        }
    }
    for input in ["a /* b", "a /* b *", "/*/", "é"] {
        assert!(!scanned_alike(&scans, input), "{input:?}");
    }
    assert!(scanned_alike(&scans, "a /* b */ 1 // c"));
}

/// The same through a handle: whitespace of a space of two bytes in a
/// mode pushed, which a handle's lexer may have.
#[test]
fn whitespace_of_two_bytes_in_a_mode_is_skipped_alike() {
    let text = r#"two {
    ws    = [' ' '\n'];
    Id    = ['a'..='z']+;
    Open  = '(' => push inner;
    mode inner {
        ws    = [' ' '\u{a0}' '\u{2003}'];
        Word  = ['a'..='z' '-']+;
        Close = ')' => pop;
    }
    start doc;
    rule doc { = "none", doc item = "more" }
    rule item { Id = "id", Open words Close = "group" }
    rule words { = "none", words Word = "word" }
}"#;
    let handles = handles(text);
    let pieces = ["a", " ", "\n", "(", ")", "-", "\u{a0}", "\u{2003}", "é", "\u{a0}\u{a0}"];
    for len in 0..=6u32 {
        for mut code in 0..pieces.len().pow(len) {
            let input: String = (0..len)
                .map(|_| {
                    let piece = pieces[code % pieces.len()];
                    code /= pieces.len();
                    piece
                })
                .collect();
            alike(&handles, &input);
        }
    }
    assert!(alike(&handles, &format!("a ({} b) c", "w\u{a0}\u{2003} ".repeat(3000))));
}

/// A mode whose tokens merged are past the cap of states, an automaton
/// a token in the IR, `Tables::Apart`: each walked from the token's
/// start, the longest taken and the later of two as long.
#[test]
fn a_mode_past_the_cap_is_compiled_a_token_at_a_time() {
    // An `a` thirteen from the end: 2^13 states to know it by.
    let late = format!("['a' 'b']* 'a' {}", "['a' 'b'] ".repeat(12));
    let text = format!(
        r#"late {{
    ws    = ' ';
    Late  = {late};
    Num   = ['0'..='9']+;
    Str   = '"' [^'"']* '"';
    Shl   = "<<";
    Lt    = '<';
    start doc;
    rule doc {{ = "none", doc item = "more" }}
    rule item {{ Late = "late", Num = "num", Str = "str", Shl = "shl", Lt = "lt" }}
}}"#
    );
    let tokens = &text[..text.find("    start").unwrap()];
    let ir = text::lexer(&format!("{tokens}}}")).unwrap().lower().unwrap().ir().unwrap().unwrap();
    assert!(ir.dump().contains("past the cap of states"));
    let handles = handles(&text);
    let long = format!("{} 12 <<< \"é\" {} ab", "ab".repeat(20), "b".repeat(13));
    for input in [long.as_str(), "abbbbbbbbbbbb 7", "abbbbbbbbbbbbb", "bbbbbbbbbbbbb", "ab", "12 \"open", "<<<<", "12x", "", "  ", "?", "aaaaaaaaaaaaaa b"] {
        alike(&handles, input);
    }
    let pieces = ["a", "b", "abbbbbbbbbbbb", "1", " ", "<", "\"", "x", "ab"];
    for len in 0..=5u32 {
        for mut code in 0..pieces.len().pow(len) {
            let input: String = (0..len)
                .map(|_| {
                    let piece = pieces[code % pieces.len()];
                    code /= pieces.len();
                    piece
                })
                .collect();
            alike(&handles, &input);
        }
    }
}

/// What is not compiled is declined, the handle lexing by the
/// interpreter: whitespace that may be no bytes, and a mode of more
/// states than the code is made of.
#[test]
fn a_lexer_it_does_not_compile_is_declined() {
    use parso_core::ir::LexIr;
    use parso_core::ir_walk::Backend;
    use parso_core::lex::Lexer;
    use parso_core::re::Re;
    // Five tokens, each a letter thirteen from the end of a run of two
    // letters, 2^13 states each to know it by: more than the code is
    // made of, all of them.
    let late = |x: char, y: char| (0..12).fold(Re::set([x, y]).star().concat(Re::sym(x)), |re, _| re.concat(Re::set([x, y])));
    let tokens = vec![late('a', 'b'), late('c', 'd'), late('e', 'f'), late('g', 'h'), late('i', 'j')];
    let ir = Arc::new(LexIr::of_text(&Lexer::new(' ', Re::sym(' '), tokens).unwrap()).unwrap());
    let declined = Cranelift::checked().scan(&ir, &[false; 5]).err().map(|why| why.0);
    assert!(declined.as_ref().is_some_and(|why| why.ends_with("states are more than are compiled")), "{declined:?}");
    match Lexer::new(' ', Re::sym(' ').star(), vec![Re::set('a'..='z').plus()]) {
        Ok(lexer) => {
            let ir = Arc::new(LexIr::of_text(&lexer).unwrap());
            assert_eq!(Cranelift::checked().scan(&ir, &[false]).err().map(|why| why.0).as_deref(), Some("mode 0's whitespace may be no bytes"));
        }
        // No lexer has it, only an IR made by hand.
        Err(_) => {}
    }
}

#[test]
fn scans_run_while_others_are_compiled_and_freed() {
    let [interp, jit, _] = handles(TPL);
    let parser = text::parser(TPL).unwrap();
    let inputs = ["a 12.5 \"s\" {b}", "<a b=0f>{{x}} # c\n y", "a } b", "1. \"open", &"{ a ".repeat(200)];
    let want: Vec<_> = inputs.iter().map(|input| lexed(&interp, input)).collect();
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let (jit, parser, inputs, want) = (&jit, &parser, &inputs, &want);
            scope.spawn(move || {
                for round in 0..200 {
                    let own;
                    let handle = if thread % 2 == 0 {
                        own = Handle::build(parser).unwrap().with_backend(Arc::new(Cranelift::new()));
                        &own
                    } else {
                        jit
                    };
                    for _ in 0..if thread % 2 == 0 { 1 } else { 200 } {
                        for (input, want) in inputs.iter().zip(want) {
                            assert_eq!(&lexed(handle, input), want, "thread {thread} round {round}");
                        }
                    }
                }
            });
        }
    });
}

/// A token that must end in `/` after names and dots, beside names and a
/// dot: in `a.a.a…` the walk from each name reads to the end and backs
/// up. A backup that far is the interpreter's, which learns from it; the
/// tokens are the same either way.
#[test]
fn a_walk_that_backs_up_far_is_lexed_alike() {
    use parso_core::lex::Lexer;
    use parso_core::re::Re;
    let name = Re::set('a'..='z').plus();
    let path = Re::set(('a'..='z').chain(['.'])).plus().concat(Re::sym('/'));
    let ir = parso_core::ir::LexIr::of_text(&Lexer::new(' ', Re::sym(' '), vec![name, Re::sym('.'), path]).unwrap()).unwrap();
    let scans = scans(ir);
    let far = format!("x{}", ".a".repeat(40));
    for input in ["a.a.a", "a.a/a.a", "a.b.c/d", "a. a.b/", &"ab.".repeat(40), &format!("{}/", "a.".repeat(40)), &format!("{}a/ a", "a.".repeat(40)), &far] {
        assert!(scanned_alike(&scans, input), "{input:?}");
    }
}

/// A way of every byte, `Way::Loop` of the full set, which no lexer's
/// IR has — a body's own bytes are what a way is of — but a hand-made
/// one may hold: it passes `ir::verify`, and the interpreter passes it
/// to the end of the input. The JIT lowered the way itself and asked
/// for a needle or the bytes past ASCII of a set that has none,
/// `expect`ing one at scan.rs's `Needles` arm: a panic on the parent,
/// gone now the ways are lowered once — `Way::search` — which every
/// back end matches, the way of every byte being `Search::Every`.
#[test]
fn a_way_of_every_byte_is_passed_to_the_end_as_it_is_by_the_interpreter() {
    use parso_core::ir::{Alphabet, Tables, Way, baked};
    use parso_core::lex::ByteSet;
    use parso_core::modes::Transition;

    // A token `'a' [any byte]*`: state 1 the start, state 2 the run,
    // which every byte keeps and which ends the token where the input
    // does. Raw: no whole character is asked of it.
    let mut trans = vec![0u16; 3 * 256];
    trans[256 + b'a' as usize] = 2;
    trans[512..].fill(2);
    let ir = baked::ir(
        Alphabet::Raw,
        vec![baked::mode(None, ByteSet::empty(), None, 0, 1, Tables::Merged(baked::automaton(trans.leak(), vec![0u16, 0, 1].leak(), 1, 1, 3, vec![Way::Loop(ByteSet::full())].leak())))].leak(),
        vec![Transition::Stay].leak(),
    );
    ir.verify().unwrap();
    let scans = scans(ir);
    let long = format!("a{}b", "x\u{fffd}\u{10ffff} ".repeat(300));
    for input in ["", "a", "abc", "a b c", "a\u{80}\u{fffd}\u{10ffff}", "ab\0\0", long.as_str()] {
        assert!(scanned_alike(&scans, input), "{input:?}");
    }
    for input in ["b", "ba", " a"] {
        assert!(!scanned_alike(&scans, input), "{input:?}");
    }
}

/// An empty `Tables::Apart(&[])` mode must compile cleanly and refuse any
/// non-whitespace input instead of panicking in `scan.rs::first`.
#[test]
fn empty_apart_mode_declines_input_without_panicking() {
    use parso_core::ir::{Alphabet, Tables, baked};
    use parso_core::lex::ByteSet;
    let ir = baked::ir(
        Alphabet::Raw,
        vec![baked::mode(None, ByteSet::empty(), None, 0, 0, Tables::Apart(std::borrow::Cow::Borrowed(&[])))].leak(),
        vec![].leak(),
    );
    ir.verify().unwrap();
    let scans = scans(ir);
    assert!(scanned_alike(&scans, ""));
    assert!(!scanned_alike(&scans, "a"));
}

#[test]
fn shared_mode_tokens_and_single_mode_stack_match_interpreter() {
    use parso_core::ir::LexIr;
    use parso_core::modes::{Mode, ModeToken, ModedLexer, Transition};
    use parso_core::re::Re;
    use std::sync::Arc;

    // Flat kinds: 0 = '(', 1 = ')', 2 = 'a' (shared across modes), 3 = '#' (ignored shared)
    let m0 = Mode {
        ws: Some((' ', Re::sym(' '))),
        tokens: vec![
            ModeToken { re: Re::sym('('), then: Transition::Push(1) },
            ModeToken { re: Re::sym('a'), then: Transition::Stay },
            ModeToken { re: Re::sym('#'), then: Transition::Stay },
        ],
    };
    let m1 = Mode {
        ws: Some((' ', Re::sym(' '))),
        tokens: vec![
            ModeToken { re: Re::sym(')'), then: Transition::Pop },
            ModeToken { re: Re::sym('a'), then: Transition::Stay },
            ModeToken { re: Re::sym('#'), then: Transition::Stay },
        ],
    };
    let moded = ModedLexer::with_kinds(vec![m0, m1], vec![vec![0, 2, 3], vec![1, 2, 3]], 4).unwrap();
    let ir = Arc::new(LexIr::of_modes(&moded).unwrap());
    ir.verify().unwrap();
    let ignored = [false, false, false, true];
    let back = [
        (parso_core::ir_walk::Interp.scan(&ir, &ignored).unwrap()),
        (parso_jit_cranelift::Cranelift::new().scan(&ir, &ignored).unwrap()),
        (parso_jit_cranelift::Cranelift::checked().scan(&ir, &ignored).unwrap()),
    ];
    for input in ["", "a #", "(a #)", "(a) a #", "(a", "a)"] {
        let mut ref_k = Vec::new();
        let mut ref_s = Vec::new();
        let want = back[0].scan(input, &mut ref_k, &mut ref_s);
        for compiled in &back[1..] {
            let mut got_k = Vec::new();
            let mut got_s = Vec::new();
            let got = compiled.scan(input, &mut got_k, &mut got_s);
            assert_eq!(got, want, "input {input:?}");
            if want.is_ok() {
                assert_eq!(got_k, ref_k, "kinds {input:?}");
                assert_eq!(got_s, ref_s, "spans {input:?}");
            }
        }
    }

    // 1-mode lexer with self Push(0)/Pop transitions.
    let single = ModedLexer::new(vec![Mode {
        ws: Some((' ', Re::sym(' '))),
        tokens: vec![
            ModeToken { re: Re::sym('('), then: Transition::Push(0) },
            ModeToken { re: Re::sym(')'), then: Transition::Pop },
            ModeToken { re: Re::sym('a'), then: Transition::Stay },
        ],
    }])
    .unwrap();
    let sir = Arc::new(LexIr::of_modes(&single).unwrap());
    sir.verify().unwrap();
    let s_ign = [false, false, false];
    let sback = [
        parso_core::ir_walk::Interp.scan(&sir, &s_ign).unwrap(),
        parso_jit_cranelift::Cranelift::new().scan(&sir, &s_ign).unwrap(),
        parso_jit_cranelift::Cranelift::checked().scan(&sir, &s_ign).unwrap(),
    ];
    for input in ["", "a", "(a)", "((a))", "(a", ")"] {
        let mut ref_k = Vec::new();
        let mut ref_s = Vec::new();
        let want = sback[0].scan(input, &mut ref_k, &mut ref_s);
        for compiled in &sback[1..] {
            let mut got_k = Vec::new();
            let mut got_s = Vec::new();
            let got = compiled.scan(input, &mut got_k, &mut got_s);
            assert_eq!(got, want, "single-mode input {input:?}");
            if want.is_ok() {
                assert_eq!(got_k, ref_k, "single-mode kinds {input:?}");
                assert_eq!(got_s, ref_s, "single-mode spans {input:?}");
            }
        }
    }
}

#[test]
fn baked_multimode_ir_with_empty_mode_then_matches_interpreter() {
    use parso_core::ir::{Alphabet, Tables, baked};
    use parso_core::lex::ByteSet;
    use parso_core::modes::Transition;
    use std::sync::Arc;

    // Mode 0: '(' -> kind 0 (Push 1); Mode 1: ')' -> kind 1 (Pop)
    let mut t0 = vec![0u16; 3 * 256];
    t0[256 + b'(' as usize] = 2;
    let mut t1 = vec![0u16; 3 * 256];
    t1[256 + b')' as usize] = 2;
    let ir = Arc::new(baked::ir(
        Alphabet::Utf8,
        vec![
            baked::mode(
                None,
                ByteSet::empty(),
                None,
                0,
                1,
                Tables::Merged(baked::automaton(t0.leak(), vec![0u16, 0, 1].leak(), 1, 1, 2, &[])),
            ),
            baked::mode(
                None,
                ByteSet::empty(),
                None,
                1,
                1,
                Tables::Merged(baked::automaton(t1.leak(), vec![0u16, 0, 1].leak(), 1, 1, 2, &[])),
            ),
        ]
        .leak(),
        vec![Transition::Push(1), Transition::Pop].leak(),
    ));
    ir.verify().unwrap();
    let ignored = [false, false];
    let back = [
        parso_core::ir_walk::Interp.scan(&ir, &ignored).unwrap(),
        parso_jit_cranelift::Cranelift::new().scan(&ir, &ignored).unwrap(),
        parso_jit_cranelift::Cranelift::checked().scan(&ir, &ignored).unwrap(),
    ];
    for input in ["", "()", "(", ")"] {
        let mut ref_k = Vec::new();
        let mut ref_s = Vec::new();
        let want = back[0].scan(input, &mut ref_k, &mut ref_s);
        for compiled in &back[1..] {
            let mut got_k = Vec::new();
            let mut got_s = Vec::new();
            let got = compiled.scan(input, &mut got_k, &mut got_s);
            assert_eq!(got, want, "baked input {input:?}");
            if want.is_ok() {
                assert_eq!(got_k, ref_k, "baked kinds {input:?}");
                assert_eq!(got_s, ref_s, "baked spans {input:?}");
            }
        }
    }
}
