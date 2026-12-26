//! What `parso` says, held to the character.

use parso_cli::{Env, Exit, Outcome, USAGE, run};
use parso_core::diagnostic::Config;

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/");

/// `parso <args>`, files read from tests/data, drawn in ASCII.
fn parso(args: &str) -> Outcome {
    let args: Vec<String> = args.split_whitespace().map(String::from).collect();
    let read = |path: &str| -> std::io::Result<Vec<u8>> {
        match path {
            "-" => Ok(b"1+2".to_vec()),
            _ => std::fs::read(format!("{DATA}{path}")),
        }
    };
    run(&args, &Env { read: &read, config: Config::ascii() })
}

#[test]
fn check_says_a_description_is_built() {
    let out = parso("check calc.parso");
    assert_eq!(out, Outcome { stdout: "calc.parso: `calc` is built: 16 tokens, 1 rules\n".into(), stderr: String::new(), code: Exit::Done });
}

#[test]
fn check_draws_a_refusal_over_the_description() {
    let out = parso("check ambiguous.parso");
    assert_eq!((out.code, out.stdout.as_str()), (Exit::Refused, ""));
    let head = "\
Error[parso::refused]: the grammar is ambiguous: `Num '+' Num '+' Num` parses to two or more trees
   ,-[ambiguous.parso:8:19]
   |
 8 |         e \"+\" e = \"add\",
   |                   --^--
   |                     `-- a production of a tree of it: `e → e '+' e` (\"add\")
";
    assert!(out.stderr.starts_with(head), "{}", out.stderr);
    assert!(out.stderr.contains("Help: say how \"add\" groups by a tier"), "{}", out.stderr);
}

#[test]
fn a_description_that_does_not_read_is_drawn_where_it_stops() {
    let out = parso("check broken.parso");
    assert_eq!(out.code, Exit::Refused);
    let drawn = "\
Error[parso::refused]: classes contain character literals
   ,-[broken.parso:2:11]
   |
 2 |     ws = [\" \"];
   |           -^-
---'
";
    assert_eq!(out.stderr, drawn);
}

#[test]
fn parse_prints_the_tree_as_s_expressions() {
    let out = parso("parse calc.parso calc.txt");
    let tree = "\
(expr:add
  (expr:list
    (expr:id (Id \"f\"))
    (expr:id (Id \"x\"))
    (expr:paren
      (expr:apply
        (expr:id (Id \"g\"))
        (expr:id (Id \"y\"))))
    (expr:num (Num \"1\")))
  (expr:mul
    (expr:num (Num \"2\"))
    (expr:num (Num \"3\"))))
";
    assert_eq!(out, Outcome { stdout: tree.into(), stderr: String::new(), code: Exit::Done });
    let spans = parso("parse calc.parso - --spans");
    let tree = "\
(expr:add @0..3
  (expr:num @0..1 (Num @0..1 \"1\"))
  (expr:num @2..3 (Num @2..3 \"2\")))
";
    assert_eq!(spans.stdout, tree);
}

#[test]
fn parse_draws_a_syntax_error_over_the_input() {
    let out = parso("parse calc.parso refused.txt");
    let drawn = "\
Error[parso::syntax]: expected `expr`, found `*`
   ,-[refused.txt:1:5]
   |
 1 | 1 + * 2
   |     ^
   |     `-- expected `expr`
---'
";
    assert_eq!(out, Outcome { stdout: String::new(), stderr: drawn.into(), code: Exit::Refused });
}

#[test]
fn ebnf_and_report_say_the_description() {
    let ebnf = parso("ebnf calc.parso");
    assert_eq!(ebnf.code, Exit::Done);
    assert!(ebnf.stdout.starts_with("expr   ::= Id \"=>\" expr\n"), "{}", ebnf.stdout);
    assert!(ebnf.stdout.contains("Num    ::= [0-9]+\n"), "{}", ebnf.stdout);
    let report = parso("report calc.parso");
    assert_eq!(report.code, Exit::Done);
    assert!(report.stdout.contains("unambiguous, being LR(1)"), "{}", report.stdout);
}

#[test]
fn a_wrong_use_says_how_to_use_it() {
    for args in ["", "bogus x", "parse calc.parso", "check calc.parso --spans", "check calc.parso --what"] {
        let out = parso(args);
        assert_eq!(out.code, Exit::Usage, "{args}");
        assert!(out.stderr.starts_with("parso: ") && out.stderr.ends_with(USAGE), "{args}: {}", out.stderr);
    }
    assert_eq!(parso("--help").stdout, USAGE);
    let missing = parso("check none.parso");
    assert_eq!(missing.code, Exit::Usage);
    assert!(missing.stderr.starts_with("parso: cannot read `none.parso`"), "{}", missing.stderr);
}

/// The binary: its exit codes and its streams.
#[test]
fn the_binary_exits_as_it_says() {
    let parso = |args: &[&str]| std::process::Command::new(env!("CARGO_BIN_EXE_parso")).current_dir(DATA).args(args).env("NO_COLOR", "1").output().unwrap();
    let ok = parso(&["parse", "calc.parso", "calc.txt"]);
    assert_eq!(ok.status.code(), Some(0));
    assert!(String::from_utf8(ok.stdout).unwrap().starts_with("(expr:add\n"));
    let refused = parso(&["check", "ambiguous.parso"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8(refused.stderr).unwrap().contains("ambiguous.parso:8:19"));
    assert_eq!(parso(&[]).status.code(), Some(2));
}

#[test]
fn ebnf_omits_actions_without_spacing_or_arity_glitches() {
    let args: Vec<String> = ["ebnf", "act.parso"].into_iter().map(String::from).collect();
    let src = b"p { ws = [' ']; A = 'a'; B = 'b'; start s; rule s { A @note B = \"ab\" } }";
    let read = |_: &str| -> std::io::Result<Vec<u8>> { Ok(src.to_vec()) };
    let out = run(&args, &Env { read: &read, config: Config::ascii() });
    assert_eq!(out.code, Exit::Done, "{}", out.stderr);
    assert!(out.stdout.contains("A B"), "{}", out.stdout);
    assert!(!out.stdout.contains("note"), "{}", out.stdout);
}
