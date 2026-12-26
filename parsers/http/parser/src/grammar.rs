//! HTTP/1 heads' definitions, one a profile, and the chunked coding's:
//! the tokens and the rule of each, in one macro call each.
//!
//! A head is lines, and a line is a token: the first one, a request's
//! or a response's, each header, and the empty line that ends it. A
//! line ends where its newline does and no line holds one but a folded
//! header's, so a head that is cut is cut inside a token or between
//! two. What a line is made of, a method, a status, a header's name,
//! stands at places the token's shape fixes, and lib.rs slices them
//! out.
//!
//! A profile is a grammar, not a flag: each is lexed by its own
//! automaton, and what one profile refuses is no byte the other's
//! reading looks at.
//!
//! * [`strict`] is RFC 9112: a line ends in `\r\n` (§2.2), empty lines
//!   of `\r\n` may come before the first (§2.2), one space between the
//!   parts of the first line (§3, §4), a target of visible ASCII
//!   (§3.2), the space after a status always there (§4), a header's
//!   name right before its colon (§5.1), no line folded (§5.2), a value
//!   of tabs, spaces, visible ASCII and bytes past it (§5.5).
//! * [`compatible`] is the language `httparse` reads by default: a
//!   newline is `\r\n` or `\n` alone, a target any bytes past a space
//!   that are UTF-8, a status's reason left out with its space or not.
//! * [`lenient`] is that and whatever `httparse`'s `ParserConfig` can
//!   be asked to read: spaces between the first line's parts, spaces
//!   and tabs between a header's name and its colon, a header folded
//!   onto the lines after it, spaces before the first header's name and
//!   a line of them for an empty one. A line that begins with a space is
//!   one token, `Fold`, which the reader takes by where it stands; a
//!   request's header spaced before its colon or folded is refused by
//!   the reader, as `httparse` does: the grammar's tokens are one set
//!   for both kinds of head.
//! * [`chunked`] is the chunked transfer coding's lines, RFC 9112 §7.1
//!   (whatever the head's profile): a chunk's size in hex and its
//!   extensions, a trailer field, the empty line.

parso_macros::parser! {
    pub bytes strict {
        let nl = 0x0D 0x0A;
        // What a method and a header's name are of: `tchar`.
        let tchar = [b'A'..=b'Z' b'a'..=b'z' b'0'..=b'9'
                     b'!' b'#' b'$' b'%' b'&' b'\'' b'*' b'+' b'-' b'.' b'^' b'_' b'`' b'|' b'~'];
        let digit = [b'0'..=b'9'];
        // A header's value and a reason: a tab, and all but controls.
        let text = [0x09 0x20..=0x7E 0x80..=0xFF];
        let target = [0x21..=0x7E]+;
        let version = b"HTTP/1." [b'0' b'1'];

        RequestLine = tchar+ b' ' target b' ' version nl;
        // A status is 100 to 599 (RFC 9110 §15).
        StatusLine  = version b' ' [b'1'..=b'5'] digit{2} b' ' text* nl;
        Header      = tchar+ b':' text* nl;
        Blank       = nl;

        start head;
        choose line;

        label RequestLine = "a request line";
        label StatusLine = "a status line";
        label Header = "a header";
        label Blank = "an empty line";
        label line = "a request line or a status line";

        rule head {
            Blank* line Header* Blank = "head",
        }
        rule line {
            RequestLine = "request",
            StatusLine = "response",
        }
    }
}

parso_macros::parser! {
    pub bytes compatible {
        let nl = 0x0D 0x0A | 0x0A;
        let tchar = [b'A'..=b'Z' b'a'..=b'z' b'0'..=b'9'
                     b'!' b'#' b'$' b'%' b'&' b'\'' b'*' b'+' b'-' b'.' b'^' b'_' b'`' b'|' b'~'];
        let digit = [b'0'..=b'9'];
        let text = [0x09 0x20..=0x7E 0x80..=0xFF];
        // UTF-8 past ASCII, as the standard has it: no overlong form,
        // no surrogate, nothing past U+10FFFF.
        let cont = [0x80..=0xBF];
        let wide = [0xC2..=0xDF] cont
                 | 0xE0 [0xA0..=0xBF] cont
                 | [0xE1..=0xEC 0xEE..=0xEF] cont{2}
                 | 0xED [0x80..=0x9F] cont
                 | 0xF0 [0x90..=0xBF] cont{2}
                 | [0xF1..=0xF3] cont{3}
                 | 0xF4 [0x80..=0x8F] cont{2};
        let target = ([0x21..=0x7E] | wide)+;
        let version = b"HTTP/1." [b'0' b'1'];

        RequestLine = tchar+ b' ' target b' ' version nl;
        StatusLine  = version b' ' digit{3} (b' ' text*)? nl;
        Header      = tchar+ b':' text* nl;
        Blank       = nl;

        start head;
        choose line;

        label RequestLine = "a request line";
        label StatusLine = "a status line";
        label Header = "a header";
        label Blank = "an empty line";
        label line = "a request line or a status line";

        rule head {
            Blank* line Header* Blank = "head",
        }
        rule line {
            RequestLine = "request",
            StatusLine = "response",
        }
    }
}

parso_macros::parser! {
    pub bytes lenient {
        let nl = 0x0D 0x0A | 0x0A;
        let tchar = [b'A'..=b'Z' b'a'..=b'z' b'0'..=b'9'
                     b'!' b'#' b'$' b'%' b'&' b'\'' b'*' b'+' b'-' b'.' b'^' b'_' b'`' b'|' b'~'];
        let digit = [b'0'..=b'9'];
        let text = [0x09 0x20..=0x7E 0x80..=0xFF];
        let ws = [0x09 0x20];
        let cont = [0x80..=0xBF];
        let wide = [0xC2..=0xDF] cont
                 | 0xE0 [0xA0..=0xBF] cont
                 | [0xE1..=0xEC 0xEE..=0xEF] cont{2}
                 | 0xED [0x80..=0x9F] cont
                 | 0xF0 [0x90..=0xBF] cont{2}
                 | [0xF1..=0xF3] cont{3}
                 | 0xF4 [0x80..=0x8F] cont{2};
        // A target does not begin with a colon here, so that no line is
        // both a request line and a header spaced before its colon
        // (`a :b HTTP/1.1`): none of RFC 9112 §3.2's forms of a target
        // begins with one.
        let target = ([0x21..=0x39 0x3B..=0x7E] | wide) ([0x21..=0x7E] | wide)*;
        let version = b"HTTP/1." [b'0' b'1'];

        RequestLine = tchar+ b' '+ target b' '+ version nl;
        StatusLine  = version b' '+ digit{3} (b' ' text*)? nl;
        // Spaces and tabs between the name and the colon.
        Header      = tchar+ ws* b':' text* nl;
        // A line that begins with a space or a tab: after a header, a
        // line folded onto it; right after the first line, the first
        // header with spaces before its name, or, of spaces alone, the
        // end of a head with no header. A token that a header could go
        // on into would make where a header ends depend on what follows
        // it, so a fold is a line of its own.
        Fold        = ws text* nl;
        Blank       = nl;

        start head;
        choose line;

        label RequestLine = "a request line";
        label StatusLine = "a status line";
        label Header = "a header";
        label Fold = "a line beginning with a space";
        label Blank = "an empty line";
        label line = "a request line or a status line";

        rule head {
            Blank* line fields = "head",
        }
        rule line {
            RequestLine = "request",
            StatusLine = "response",
        }
        rule fields {
            Fold = "bare",
            field* Blank = "fields",
        }
        rule field {
            Header = "header",
            Fold = "fold",
        }
    }
}

parso_macros::parser! {
    pub bytes chunked {
        let nl = 0x0D 0x0A;
        let tchar = [b'A'..=b'Z' b'a'..=b'z' b'0'..=b'9'
                     b'!' b'#' b'$' b'%' b'&' b'\'' b'*' b'+' b'-' b'.' b'^' b'_' b'`' b'|' b'~'];
        let hex = [b'0'..=b'9' b'A'..=b'F' b'a'..=b'f'];
        let text = [0x09 0x20..=0x7E 0x80..=0xFF];
        let ows = [0x09 0x20]*;
        // RFC 9110 §5.6.4: a quoted string, its escapes.
        let qdtext = [0x09 0x20 0x21 0x23..=0x5B 0x5D..=0x7E 0x80..=0xFF];
        let quoted = b'"' (qdtext | b'\\' [0x09 0x20..=0x7E 0x80..=0xFF])* b'"';
        // RFC 9112 §7.1.1: `*( BWS ";" BWS name [ BWS "=" BWS value ] )`.
        let ext = ows b';' ows tchar+ (ows b'=' ows (tchar+ | quoted))?;

        ChunkLine = hex+ ext* nl;
        Header    = tchar+ b':' text* nl;
        Blank     = nl;

        start body;
        choose line;

        label ChunkLine = "a chunk's size";
        label Header = "a trailer field";
        label Blank = "an empty line";
        label line = "a chunk's size";

        rule body {
            line* = "body",
        }
        rule line {
            ChunkLine = "chunk",
            Header = "field",
            Blank = "end",
        }
    }
}
