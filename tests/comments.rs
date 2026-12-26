//! `comment "#";` and `comment "/*" "*/";`: the tokens, the mode and the
//! `ignore` the long form is, written in one line.

#![cfg(feature = "macros")]

use parso::dsl::{print, text};

parso::lexer! {
    Short {
        ws = [' ' '\t' '\n'];
        Word = ['a'..='z']+;
        Slash = '/';
        Star = '*';
        comment "#";
        comment "/*" "*/";
        comment "//";
    }
}

// The same, as the long form says it.
parso::lexer! {
    Long {
        ws = [' ' '\t' '\n'];
        Word = ['a'..='z']+;
        Slash = '/';
        Star = '*';
        Comment = "#" => push comment;
        Comment1 = "/*" ( [^'*'] | '*'+ [^'*' '/'] )* '*'+ '/';
        Comment2 = "//" => push comment;
        mode comment {
            CommentText = [^'\n']+;
            CommentEnd = '\n' => pop;
        }
    }
}

parso::parser! {
    pub conf {
        ws = [' ' '\t' '\n'];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        comment "#";
        comment "/*" "*/";
        start doc;
        rule doc { pairs:pair* }
        rule pair { key:Id "=" value:Num }
    }
}

const INPUTS: [&str; 13] = [
    "a b",
    "a # b c\nd",
    "a # b",
    "a #",
    "a /* b * / c */ d",
    "a /**/ b /***/ c /* ** */",
    "a // b /* c\nd",
    "a / b * c",
    "/* a /* b */",
    "#\n#\n",
    // No closing: a slash and a star, the block being no token.
    "a /* b",
    "a /* b */ c */",
    "/*/",
];

/// The short form lexes as the long one, kind for kind and byte for byte,
/// and is left open where the long one is.
#[test]
fn a_comment_lexes_as_its_long_form() {
    for input in INPUTS {
        let (short, short_open) = short::structural_open(input).unwrap();
        let (long, long_open) = long::structural_open(input).unwrap();
        assert_eq!((short.kinds, short.spans, short_open), (long.kinds, long.spans, long_open), "{input:?}");
    }
    assert_eq!(short::structural("a # b").map(|_| ()).is_err(), long::structural("a # b").is_err());
    assert_eq!(short::K_Comment, long::K_Comment);
    assert_eq!(short::K_CommentEnd, long::K_CommentEnd);
}

/// `parser!` ignores every token a comment makes, and an input may end
/// inside a line comment.
#[test]
fn a_parser_sees_no_comment() {
    let tree = conf::parse("a = 1 # one\n/* two\n */ b = 2 # the end").unwrap();
    assert_eq!(tree.pairs.len(), 2);
    assert!(conf::parse("a = 1 #").is_ok());
    assert!(conf::parse("a = /* 1 */ 2").is_ok());
    assert!(conf::parse("a = 1 /* open").is_err());
    assert!(conf::parse("a # = 1\n").is_err());
}

/// The shorthand is what is printed and read back, its tokens are said
/// in the halves.
#[test]
fn a_comment_says_what_it_was_written_as() {
    assert!(short::DSL.contains("    comment \"#\";\n    comment \"/*\" \"*/\";\n    comment \"//\";\n"), "{}", short::DSL);
    assert!(!short::DSL.contains("CommentText"), "{}", short::DSL);
    assert_eq!(print::lexer(&text::lexer(short::DSL).unwrap()), short::DSL);
    assert!(conf::DSL.contains("    comment \"#\";\n    comment \"/*\" \"*/\";\n"), "{}", conf::DSL);
    assert_eq!(print::parser(&text::parser(conf::DSL).unwrap()), conf::DSL);
    assert!(conf::grammar::DSL.contains("ignore Comment, Comment1, CommentText, CommentEnd;"), "{}", conf::grammar::DSL);
    assert_eq!(print::grammar(&text::grammar(conf::grammar::DSL).unwrap()), conf::grammar::DSL);
}
