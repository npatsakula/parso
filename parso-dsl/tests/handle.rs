//! A parser built while a program runs, from its text: what it lexes.

use parso_dsl::handle::Handle;
use parso_dsl::text;

const CALC: &str = r#"calc {
    ws      = [' ' '\n'];
    Num     = ['0'..='9']+;
    Id      = ['a'..='z']+;
    Comment = '#' [^'\n']*;
    start expr;
    ignore Comment;
    rule expr {
        left { expr "+" expr = "add" }
        left { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren",
    }
}"#;

/// Tokens by their names and their bytes, the ones a rule's text made
/// before the declared ones, and an ignored token not among them.
#[test]
fn a_parser_of_text_lexes() {
    let handle = Handle::build(&text::parser(CALC).unwrap()).unwrap();
    assert_eq!(handle.kinds(), ["Plus", "Star", "LParen", "RParen", "Num", "Id", "Comment"]);
    let input = "a + 12 * (b) # the rest";
    let scan = handle.lex(input).unwrap();
    let names: Vec<&str> = scan.kinds.iter().map(|kind| handle.kinds()[*kind as usize].as_str()).collect();
    assert_eq!(names, ["Id", "Plus", "Num", "Star", "LParen", "Id", "RParen"]);
    let texts: Vec<&str> = scan.spans.iter().map(|(start, end)| &input[*start as usize..*end as usize]).collect();
    assert_eq!(texts, ["a", "+", "12", "*", "(", "b", ")"]);
    assert_eq!(handle.lex_bytes(input.as_bytes()).unwrap(), scan);

    let refused = handle.lex("a + ?").unwrap_err();
    assert_eq!(refused.offset, 4);
    assert_eq!(handle.lex_bytes(b"a + \xFF").unwrap_err().offset, 4);
}

/// What a handle is refused for before it lexes anything.
#[test]
fn a_description_is_refused() {
    let refused = |text: &str| match Handle::build(&text::parser(text).unwrap()) {
        Ok(_) => panic!("taken: {text}"),
        Err(error) => error.message,
    };
    let ignores = CALC.replace("ignore Comment;", "ignore Remark;");
    assert_eq!(refused(&ignores), "`Remark` is no token of the lexer");
    let ambiguous = CALC.replace("left { expr \"*\" expr = \"mul\" }", "").replace("left { expr \"+\" expr = \"add\" }", "").replace("Num = \"num\",", "expr \"+\" expr = \"add\", Num = \"num\",");
    assert!(refused(&ambiguous).starts_with("the grammar is ambiguous: `Id '+' Id '+' Id` parses to two or more trees"));
}
