//! TOML as parso sees it, one `parser!`: the tokens in modes and the
//! rules whose tables say whether the tokens are a document;
//! `document.rs` builds it from the tokens.

use parso_macros::parser;

parser! {
    pub toml {
        let digit    = ['0'..='9'];
        let hex      = ['0'..='9' 'a'..='f' 'A'..='F'];
        let newline  = '\n' | "\r\n";
        // What a comment may hold: anything but a control character, a tab aside.
        let plain    = [^'\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}'];
        let escape   = '\\' ( ['b' 't' 'n' 'f' 'r' 'e' '"' '\\'] | 'x' hex{2} | 'u' hex{4} | 'U' hex{8} );
        let basic    = '"' ( [^'"' '\\' '\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}'] | escape )* '"';
        let literal  = '\'' [^'\'' '\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}']* '\'';
        // A string over lines closes at three quotes and may hold one or two,
        // also as its last characters: a piece is whatever is no quote, and a
        // run of quotes before a piece or the close is at most two.
        let piece    = [^'"' '\\' '\u{0}'..='\u{8}' '\u{b}'..='\u{1f}' '\u{7f}'] | "\r\n" | escape | '\\' [' ' '\t']* newline;
        let lines    = "\"\"\"" ( piece | '"' piece | '"' '"' piece )* '"'? '"'? "\"\"\"";
        let rawpiece = [^'\'' '\u{0}'..='\u{8}' '\u{b}'..='\u{1f}' '\u{7f}'] | "\r\n";
        let rawlines = "'''" ( rawpiece | '\'' rawpiece | '\'' '\'' rawpiece )* '\''? '\''? "'''";
        let digits   = digit ( '_'? digit )*;
        let whole    = '0' | ['1'..='9'] ( '_'? digit )*;
        let integer  = ['+' '-']? whole | "0x" hex ( '_'? hex )* | "0o" ['0'..='7'] ( '_'? ['0'..='7'] )* | "0b" ['0' '1'] ( '_'? ['0' '1'] )*;
        let exp      = ['e' 'E'] ['+' '-']? digits;
        let float    = ['+' '-']? ( whole ( '.' digits exp? | exp ) | "inf" | "nan" );
        let date     = digit{4} '-' digit{2} '-' digit{2};
        let time     = digit{2} ':' digit{2} ( ':' digit{2} ( '.' digit+ )? )?;
        let offset   = ['Z' 'z'] | ['+' '-'] digit{2} ':' digit{2};

        // Where a key may stand: a line's start, a table's header, an inline table.
        ws = [' ' '\t'];
        Newline "a newline" = newline;
        Hash "a comment"    = '#' => push comment;
        Bare "a key"        = ['A'..='Z' 'a'..='z' '0'..='9' '_' '-']+;
        Quoted "a key"      = basic;
        Literal "a key"     = literal;
        Dot "'.'"           = '.';
        Eq "'='"            = '=' => push value;
        Header "'['"        = '[';
        Tables "'[['"       = "[[";
        Close "']'"         = ']';
        Closes "']]'"       = "]]";
        Comma "','"         = ',';
        EndInline "'}'"     = '}' => pop;

        // After `=`: one value, and back. Nothing is skipped here, so that a
        // date, a space and a time are one token.
        mode value {
            Pad "a space"      = [' ' '\t']+;
            Str "a value"      = basic => pop;
            MlStr "a value"    = lines => pop;
            LitStr "a value"   = literal => pop;
            MlLitStr "a value" = rawlines => pop;
            Int "a value"      = integer => pop;
            Float "a value"    = float => pop;
            Bool "a value"     = ( "true" | "false" ) => pop;
            DateTime "a value" = date ['T' 't' ' '] time offset? => pop;
            Date "a value"     = date => pop;
            Time "a value"     = time => pop;
            Array "a value"    = '[' => goto array;
            Inline "a value"   = '{' => goto main;
        }

        // In an array: values, lines and comments, until it closes. Spaces are
        // skipped, so a time a space after a date is a token of its own, which
        // the document puts back (`AZoned` is nothing else). Shared value tokens
        // keep their names and flat kinds with `Stay` / `push` transitions.
        mode array {
            ws = [' ' '\t'];
            Line "a newline"    = newline;
            Note "a comment"    = '#' plain* newline;
            Str "a value"       = basic;
            MlStr "a value"     = lines;
            LitStr "a value"    = literal;
            MlLitStr "a value"  = rawlines;
            Int "a value"       = integer;
            Float "a value"     = float;
            Bool "a value"      = "true" | "false";
            ADateTime "a value" = date ['T' 't'] time offset?;
            Date "a value"      = date;
            Time "a value"      = time;
            AZoned "a value"    = time offset;
            Array "a value"     = '[' => push array;
            Inline "a value"    = '{' => push main;
            Comma "','"         = ',';
            End "']'"           = ']' => pop;
        }

        // A comment, which the input may end in.
        mode comment {
            Text "a comment"    = plain+;
            EndNote "a newline" = newline => pop;
        }

        start document;
        no_ast;
        nesting unlimited;
        semantics;

        rule document {
            line lines = "document",
        }
        silent rule lines {
                           = "nil",
            end line lines = "cons",
        }
        // What ends a line. A comment's own end may be the input's.
        silent rule end {
            Newline                  = "newline",
            Hash opt_text opt_endnote = "comment",
        }
        silent rule opt_text {
                 = "none",
            Text = "some",
        }
        silent rule opt_endnote {
                    = "none",
            EndNote = "some",
        }
        silent rule opt_pad {
                = "none",
            Pad = "some",
        }
        silent rule line {
                                       = "blank",
            pair                       = "pair",
            Header key Close @header   = "table",
            Tables key Closes @tables  = "tables",
        }
        // The first part apart from the rest: most keys have one, and a list
        // of none costs nothing.
        silent rule key {
            part key_rest = "key",
        }
        silent rule key_rest {
                              = "nil",
            Dot part key_rest = "cons",
        }
        rule part {
            Bare    = "bare",
            Quoted  = "quoted",
            Literal = "literal",
        }
        rule value {
            Str                                = "string",
            MlStr                              = "lines",
            LitStr                             = "literal",
            MlLitStr                           = "raw_lines",
            Int                                = "integer",
            Float                              = "float",
            Bool                               = "boolean",
            DateTime                           = "date_time",
            Date                               = "date",
            Time                               = "time",
            Array @begin_array items End       = "array",
            Inline @begin_inline fields EndInline = "inline",
        }
        rule item {
            Str                                        = "string",
            MlStr                                      = "lines",
            LitStr                                     = "literal",
            MlLitStr                                   = "raw_lines",
            Int                                        = "integer",
            Float                                      = "float",
            Bool                                       = "boolean",
            ADateTime                                  = "date_time",
            Date                                       = "date",
            Time                                       = "time",
            AZoned                                     = "zoned",
            Array @begin_nested_array items End        = "array",
            Inline @begin_nested_inline fields EndInline = "inline",
        }
        // Whether a comma is there is said of each item, and that only the last
        // may be without one is the document's to hold (`document.rs`): `items`
        // refuses a leading or doubled comma, while `items_after` accepts an
        // adjacent item (for space-separated date+time or missing-comma error).
        silent rule items {
                             = "nil",
            gap items        = "gap",
            item items_after = "item",
        }
        silent rule items_after {
                              = "nil",
            gap items_after   = "gap",
            Comma @sep items  = "sep",
            item items_after  = "item",
        }
        silent rule gap {
            Line = "line",
            Note = "comment",
        }
        silent rule fields {
                              = "nil",
            brk fields        = "brk",
            pair fields_after = "pair",
        }
        silent rule fields_after {
                                = "nil",
            brk fields_after    = "brk",
            Comma @comma fields = "comma",
            pair fields_after   = "pair",
        }
        rule pair {
            key Eq @pair_key opt_pad value = "pair",
        }
        silent rule brk {
            Newline               = "newline",
            Hash opt_text EndNote = "comment",
        }
    }
}

/// What the derive writes a struct with: a table's opening, an array's,
/// and a key or a variant's name. They go into a
/// [`Writer`](crate::Writer), a document being written when it is whole.
pub mod put {
    use crate::{Error, Writer};

    /// Begins a table of `len` keys.
    pub fn map(out: &mut Writer, len: usize) -> Result<(), Error> {
        out.table(len)
    }

    /// Begins an array of `len` items.
    pub fn array(out: &mut Writer, len: usize) -> Result<(), Error> {
        out.array(len)
    }

    /// A string, which where a table's key is due is the key.
    pub fn str(out: &mut Writer, text: &str) -> Result<(), Error> {
        out.string(text)
    }
}
