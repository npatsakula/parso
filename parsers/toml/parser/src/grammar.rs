//! TOML as parso sees it: the tokens in `lexer!`, in modes, and the
//! rules in `grammar!`, whose tables say whether the tokens are a
//! document; `document.rs` builds it from the tokens.

use parso_macros::{grammar, lexer};

lexer! {
    pub TomlLex {
        let digit   = ['0'..='9'];
        let hex     = ['0'..='9' 'a'..='f' 'A'..='F'];
        let newline = '\n' | "\r\n";
        // What a comment may hold: anything but a control character, a tab aside.
        let plain   = [^'\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}'];
        let escape  = '\\' ( ['b' 't' 'n' 'f' 'r' 'e' '"' '\\'] | 'x' hex hex | 'u' hex hex hex hex | 'U' hex hex hex hex hex hex hex hex );
        let basic   = '"' ( [^'"' '\\' '\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}'] | escape )* '"';
        let literal = '\'' [^'\'' '\u{0}'..='\u{8}' '\u{a}'..='\u{1f}' '\u{7f}']* '\'';
        // A string over lines closes at three quotes and may hold one or two,
        // also as its last characters: a piece is whatever is no quote, and a
        // run of quotes before a piece or the close is at most two.
        let piece   = [^'"' '\\' '\u{0}'..='\u{8}' '\u{b}'..='\u{1f}' '\u{7f}'] | "\r\n" | escape | '\\' [' ' '\t']* newline;
        let lines   = "\"\"\"" ( piece | '"' piece | '"' '"' piece )* '"'? '"'? "\"\"\"";
        let rawpiece = [^'\'' '\u{0}'..='\u{8}' '\u{b}'..='\u{1f}' '\u{7f}'] | "\r\n";
        let rawlines = "'''" ( rawpiece | '\'' rawpiece | '\'' '\'' rawpiece )* '\''? '\''? "'''";
        let digits  = digit ( '_'? digit )*;
        let whole   = '0' | ['1'..='9'] ( '_'? digit )*;
        let integer = ['+' '-']? whole | "0x" hex ( '_'? hex )* | "0o" ['0'..='7'] ( '_'? ['0'..='7'] )* | "0b" ['0' '1'] ( '_'? ['0' '1'] )*;
        let exp     = ['e' 'E'] ['+' '-']? digits;
        let float   = ['+' '-']? ( whole ( '.' digits exp? | exp ) | "inf" | "nan" );
        let date    = digit digit digit digit '-' digit digit '-' digit digit;
        let time    = digit digit ':' digit digit ( ':' digit digit ( '.' digit+ )? )?;
        let offset  = ['Z' 'z'] | ['+' '-'] digit digit ':' digit digit;

        // Where a key may stand: a line's start, a table's header, an inline table.
        ws        = [' ' '\t'];
        Newline   = newline;
        Hash      = '#' => push comment;
        Bare      = ['A'..='Z' 'a'..='z' '0'..='9' '_' '-']+;
        Quoted    = basic;
        Literal   = literal;
        Dot       = '.';
        Eq        = '=' => push value;
        Header    = '[';
        Tables    = "[[";
        Close     = ']';
        Closes    = "]]";
        Comma     = ',';
        EndInline = '}' => pop;

        // After `=`: one value, and back. Nothing is skipped here, so that a
        // date, a space and a time are one token.
        mode value {
            Pad      = [' ' '\t']+;
            Str      = basic => pop;
            MlStr    = lines => pop;
            LitStr   = literal => pop;
            MlLitStr = rawlines => pop;
            Int      = integer => pop;
            Float    = float => pop;
            Bool     = ( "true" | "false" ) => pop;
            DateTime = date ['T' 't' ' '] time offset? => pop;
            Date     = date => pop;
            Time     = time => pop;
            Array    = '[' => goto array;
            Inline   = '{' => goto main;
        }

        // In an array: values, lines and comments, until it closes. Spaces are
        // skipped, so a time a space after a date is a token of its own, which
        // the document puts back (`AZoned` is nothing else).
        mode array {
            ws        = [' ' '\t'];
            Line      = newline;
            Note      = '#' plain* newline;
            AStr      = basic;
            AMlStr    = lines;
            ALitStr   = literal;
            AMlLitStr = rawlines;
            AInt      = integer;
            AFloat    = float;
            ABool     = "true" | "false";
            ADateTime = date ['T' 't'] time offset?;
            ADate     = date;
            ATime     = time;
            AZoned    = time offset;
            Nested    = '[' => push array;
            Table     = '{' => push main;
            Sep       = ',';
            End       = ']' => pop;
        }

        // A comment, which the input may end in.
        mode comment {
            Text    = plain+;
            EndNote = newline => pop;
        }
    }
}

// A document is lines. What stands after `=` and what stands in an array
// are the same values in tokens of two modes, so they are two rules; an
// inline table is read where keys are, as a line is.
grammar! {
    toml_grammar {
        tokens tomllex;
        start document;
        terminal '#' = Hash;
        terminal '.' = Dot;
        terminal '=' = Eq;
        terminal ']' = Close;
        terminal '>' = Closes;
        terminal ',' = Comma;
        terminal '}' = EndInline;
        terminal ';' = Sep;
        terminal ')' = End;
        label Newline = "a newline";
        label '#' = "a comment";
        label EndNote = "a newline";
        label '.' = "'.'";
        label '=' = "'='";
        label ']' = "']'";
        label '>' = "']]'";
        label ',' = "','";
        label '}' = "'}'";
        label Pad = "a space";
        label Line = "a newline";
        label Note = "a comment";
        label ';' = "','";
        label ')' = "']'";
        label Text = "a comment";
        label Bare = "a key";
        label Quoted = "a key";
        label Literal = "a key";
        label Header = "'['";
        label Tables = "'[['";
        label Str = "a value";
        label MlStr = "a value";
        label LitStr = "a value";
        label MlLitStr = "a value";
        label Int = "a value";
        label Float = "a value";
        label Bool = "a value";
        label DateTime = "a value";
        label Date = "a value";
        label Time = "a value";
        label Array = "a value";
        label Inline = "a value";
        label AStr = "a value";
        label AMlStr = "a value";
        label ALitStr = "a value";
        label AMlLitStr = "a value";
        label AInt = "a value";
        label AFloat = "a value";
        label ABool = "a value";
        label ADateTime = "a value";
        label ADate = "a value";
        label ATime = "a value";
        label AZoned = "a value";
        label Nested = "a value";
        label Table = "a value";

        rule document {
            line ( end line )* = "document",
        }
        // What ends a line. A comment's own end may be the input's.
        rule end {
            Newline               = "newline",
            '#' Text? EndNote?    = "comment",
        }
        rule line {
                              = "blank",
            pair              = "pair",
            Header key ']'    = "table",
            Tables key '>'    = "tables",
        }
        // The first part apart from the rest: most keys have one, and a list
        // of none costs nothing.
        rule key {
            part ( '.' part )* = "key",
        }
        rule part {
            Bare              = "bare",
            Quoted            = "quoted",
            Literal           = "literal",
        }
        rule value {
            Str               = "string",
            MlStr             = "lines",
            LitStr            = "literal",
            MlLitStr          = "raw_lines",
            Int               = "integer",
            Float             = "float",
            Bool              = "boolean",
            DateTime          = "date_time",
            Date              = "date",
            Time              = "time",
            Array items ')'   = "array",
            Inline fields '}' = "inline",
        }
        rule item {
            AStr              = "string",
            AMlStr            = "lines",
            ALitStr           = "literal",
            AMlLitStr         = "raw_lines",
            AInt              = "integer",
            AFloat            = "float",
            ABool             = "boolean",
            ADateTime         = "date_time",
            ADate             = "date",
            ATime             = "time",
            AZoned            = "zoned",
            Nested items ')'  = "array",
            Table fields '}'  = "inline",
        }
        // Whether a comma is there is said of each item, and that only the last
        // may be without one is the document's to hold (`document.rs`): a list
        // that may end in its separator is not decided by one token where lines
        // and comments stand between, and written as a rule that holds itself
        // its tree would be as deep as the list is long.
        rule items {
            gap* ( item gap* [ ';' gap* ] )* = "items",
        }
        rule gap {
            Line               = "line",
            Note               = "comment",
        }
        rule fields {
            breaks ( pair breaks [ ',' breaks ] )* = "fields",
        }
        rule pair {
            key '=' Pad? value = "pair",
        }
        rule breaks {
            brk*              = "breaks",
        }
        rule brk {
            Newline               = "newline",
            '#' Text? EndNote     = "comment",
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
