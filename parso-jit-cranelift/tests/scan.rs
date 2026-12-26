//! The compiled scan held to the interpreter's: the same kinds and
//! spans, the same error at the same byte, at the ends of its buffers,
//! through its modes and under threads.

#![cfg(all(target_arch = "aarch64", target_os = "macos"))]

use parso_dsl::handle::{Handle, Scan};
use parso_dsl::text;
use parso_jit_cranelift::Cranelift;
use std::sync::Arc;

/// Modes that are pushed, left and gone to, a number that may have to
/// give back a dot, a string with escapes, one that ends at any of four
/// bytes, whitespace of two bytes and of ten, and a comment the grammar
/// does not see.
const TPL: &str = r#"tpl {
    ws    = [' ' '\n'];
    Num   = ['0'..='9']+ ( '.' ['0'..='9']+ )?;
    Id    = ['a'..='z'] ['a'..='z' '0'..='9' '_']*;
    Str   = '"' ( [^'"' '\\'] | '\\' [^'\u{0}'] )* '"';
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
        [Handle::build(&parser), Handle::build_with(&parser, Arc::new(Cranelift::new())), Handle::build_with(&parser, Arc::new(Cranelift::checked()))].map(Result::unwrap);
    assert_eq!((interp.declined(), jit.declined(), checked.declined()), (None, None, None));
    [interp, jit, checked]
}

fn lexed(handle: &Handle, input: &str) -> Result<Scan, (usize, String)> {
    handle.lex(input).map_err(|e| (e.offset, e.message))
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
        let want = handles[0].parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset, e.message));
        for handle in &handles[1..] {
            assert_eq!(handle.parse(input).map(|tree| tree.tape().to_vec()).map_err(|e| (e.offset, e.message)), want, "{input:?}");
        }
    }
}

/// Whitespace that is no set of bytes is not compiled: the handle says
/// so and lexes by the interpreter.
#[test]
fn a_lexer_it_does_not_compile_is_declined() {
    let text = "t { ws = [' ' '\u{a0}']; Id = ['a'..='z']+; start doc; rule doc { = \"none\", doc Id = \"more\" } }";
    let parser = text::parser(text).unwrap();
    let (interp, jit) = (Handle::build(&parser).unwrap(), Handle::build_with(&parser, Arc::new(Cranelift::checked())).unwrap());
    assert_eq!(jit.declined(), Some("mode 0's whitespace is an automaton, which is not compiled"));
    for input in ["a b\u{a0}c", "a 1", ""] {
        assert_eq!(lexed(&jit, input), lexed(&interp, input));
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
                        own = Handle::build_with(parser, Arc::new(Cranelift::new())).unwrap();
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
