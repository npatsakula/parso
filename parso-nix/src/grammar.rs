//! Nix as parso sees it, one `parser!`: the tokens in modes, a string
//! and an indented string being modes of their own that `${` leaves for
//! the expression's and `}` comes back to, and the rules, an expression
//! one rule in tiers.

use parso_macros::parser;

parser! {
    pub nix {
        let digit = ['0'..='9'];
        let alpha = ['a'..='z' 'A'..='Z'];
        // What a path is made of between its slashes.
        let seg   = ['a'..='z' 'A'..='Z' '0'..='9' '.' '_' '-' '+']+;

        ws = [' ' '\t' '\n' '\r'];
        // A name may hold `-` and `'` after its first character, so `a-b`
        // is one name and `a - b` three tokens.
        Id     = ( alpha | '_' ) ( alpha | digit | ['_' '\'' '-'] )*;
        Int    = digit+;
        Float  = ( ['1'..='9'] digit* '.' digit* | '0'? '.' digit+ ) ( ['e' 'E'] ['+' '-']? digit+ )?;
        // A path has a slash in it with something after: `a/b`, `./a`, `/a`.
        Path   = ['a'..='z' 'A'..='Z' '0'..='9' '.' '_' '-' '+']* ( '/' seg )+;
        Home   = '~' ( '/' seg )+;
        // A path that ends in a slash is none, and no division either: a
        // token no rule has.
        Slashed = ( ['a'..='z' 'A'..='Z' '0'..='9' '.' '_' '-' '+']* | '~' ) ( '/' seg )+ '/';
        Search = '<' seg ( '/' seg )* '>';
        Uri    = alpha ( alpha | digit | ['+' '-' '.'] )* ':' ( alpha | digit | ['%' '/' '?' ':' '@' '&' '=' '+' '$' ',' '-' '_' '.' '!' '~' '*' '\''] )+;

        // A path that runs into `${`: its first part and the opening, as one
        // token. What follows the closing brace is lexed as what it would
        // be alone, there being no token of no characters to end a path on.
        PathOpen = ( ['a'..='z' 'A'..='Z' '0'..='9' '.' '_' '-' '+']* | '~' ) ( '/' ['a'..='z' 'A'..='Z' '0'..='9' '.' '_' '-' '+']* )+ "${" => push main;

        Open   = '{' => push main;
        Close  = '}' => pop;
        Splice = "${" => push main;
        Quote  = '"' => push text;
        Quotes = "''" => push lines;
        Hash   = '#' => push comment;
        Block  = "/*" ( [^'*'] | '*'+ [^'*' '/'] )* '*'+ '/';

        // A string: text, an escape, a dollar that opens nothing, and `${`.
        // A dollar takes what follows it with it, so `$${` opens nothing.
        mode text {
            Chars     = [^'"' '$' '\\']+;
            Escape    = '\\' ( [^'\u{0}'] | '\u{0}' );
            Dollar    = '$';
            Dollars   = '$' [^'{' '"' '\\'];
            Interp    = "${" => push main;
            EndQuote  = '"' => pop;
        }

        // An indented string, where two quotes close and three are two of
        // them, `''$` a dollar and `''\` an escape.
        mode lines {
            LChars     = [^'\'' '$']+;
            LQuote     = '\'';
            LQuoted    = '\'' [^'\'' '$'];
            LDollar    = '$';
            LDollars   = '$' [^'{' '\''];
            LTwo       = "'''";
            LEscDollar = "''$";
            LEscape    = "''\\" ( [^'\u{0}'] | '\u{0}' );
            LInterp    = "${" => push main;
            EndQuotes  = "''" => pop;
        }

        // A comment to its line's end, which the input's may be.
        mode comment {
            Words   = [^'\n']+;
            EndLine = '\n' => pop;
        }
        ignore Hash, Words, EndLine, Block;
        // A tree is dropped and printed as deep as it nests, so one deeper
        // than any written by hand is refused.
        nesting 2048;

        start expr;
        label Id = "a name";
        label Int = "a number";
        label Float = "a number";
        label Path = "a path";
        label Home = "a path";
        label Search = "a path";
        label Uri = "a URI";
        label PathOpen = "a path";
        label Slashed = "a path that ends in a slash";
        label Chars = "text";
        label Escape = "text";
        label Dollars = "text";
        label LChars = "text";
        label LQuoted = "text";
        label LDollars = "text";
        label LEscape = "text";

        // Loosest first. What is in no tier is an operand at its tightest.
        rule expr {
            right {
                Id ":" expr                             = "lambda",
                pattern ":" expr                        = "lambda_set",
                pattern "@" Id ":" expr                 = "lambda_set_as",
                Id "@" pattern ":" expr                 = "lambda_as_set",
                "assert" expr ";" expr                  = "assert",
                "with" expr ";" expr                    = "with",
                "let" bind* "in" expr                   = "let",
                "if" expr "then" expr "else" expr       = "if",
            }
            left  { expr "|>" expr = "pipe" }
            right { expr "<|" expr = "pipe_back" }
            right { expr "->" expr = "implies" }
            left  { expr "||" expr = "or" }
            left  { expr "&&" expr = "and" }
            none  { expr "==" expr = "eq", expr "!=" expr = "ne" }
            none  { expr "<" expr = "lt", expr "<=" expr = "le", expr ">" expr = "gt", expr ">=" expr = "ge" }
            right { expr "//" expr = "update" }
            right { "!" expr = "not" }
            left  { expr "+" expr = "add", expr "-" expr = "sub" }
            left  { expr "*" expr = "mul", expr "/" expr = "div" }
            right { expr "++" expr = "concat" }
            none  { expr "?" attrpath = "has" }
            right { "-" expr = "neg" }
            left  { expr select = "apply" }
            right select {
                expr "." attrpath                       = "select",
                expr "." attrpath "or" expr             = "select_or",
                // `f or`, as old code has it: `or` a name.
                expr "or"                               = "or_name",
            }
            Id                                          = "name",
            Int                                         = "int",
            Float                                       = "float",
            Path                                        = "path",
            Home                                        = "home",
            Search                                      = "search",
            Uri                                         = "uri",
            PathOpen expr Close                         = "path_interp",
            string                                      = "string",
            Quotes line* EndQuotes                      = "lines",
            "(" expr ")"                                = "paren",
            Open Close                                  = "empty_set",
            Open bind+ Close                            = "set",
            "rec" Open bind* Close                      = "rec",
            "let" Open bind* Close                      = "let_set",
            "[" select* "]"                             = "list",
        }
        // What a function of a set takes: its braces, before `:` or `@`.
        rule pattern {
            Open Close                                  = "none",
            Open formals Close                          = "some",
        }
        rule formals {
            "..."                                       = "rest",
            formal                                      = "last",
            formal ","                                  = "last_comma",
            formal "," formals                          = "more",
        }
        rule formal {
            Id                                          = "name",
            Id "?" expr                                 = "default",
        }
        rule bind {
            attrpath "=" expr ";"                       = "set",
            "inherit" attr* ";"                         = "inherit",
            "inherit" "(" expr ")" attr* ";"            = "inherit_from",
        }
        rule attrpath {
            sep1(attr, ".")                             = "path",
        }
        rule attr {
            Id                                          = "name",
            "or"                                        = "or",
            string                                      = "string",
            Splice expr Close                           = "dynamic",
        }
        rule string {
            Quote part* EndQuote                        = "string",
        }
        rule part {
            Chars                                       = "chars",
            Escape                                      = "escape",
            Dollar                                      = "dollar",
            Dollars                                     = "dollars",
            Interp expr Close                           = "interp",
        }
        rule line {
            LChars                                      = "chars",
            LQuote                                      = "quote",
            LQuoted                                     = "quoted",
            LDollar                                     = "dollar",
            LDollars                                    = "dollars",
            LTwo                                        = "two_quotes",
            LEscDollar                                  = "escaped_dollar",
            LEscape                                     = "escape",
            LInterp expr Close                          = "interp",
        }
    }
}
