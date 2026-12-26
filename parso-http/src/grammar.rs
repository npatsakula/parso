//! An HTTP/1 head's definition: the tokens and the rule, in one macro
//! call.
//!
//! A head is lines, and a line is a token: the first one, a request's
//! or a response's, each header, and the empty line that ends it. A
//! line ends where its newline does and no line holds one, so no token
//! is the start of a longer one, and a head that is cut is cut inside a
//! token or between two. What a line is made of, a method, a status, a
//! header's name, stands at places the token's shape fixes, and
//! lib.rs slices them out.
//!
//! The language is the one `httparse` reads: a newline is `\r\n` or
//! `\n` alone, empty lines may come before the first, the version is
//! 1.0 or 1.1, a target is any bytes past a space that are UTF-8, a
//! header's value any bytes but controls, a status's reason may be left
//! out with its space.

parso_macros::parser! {
    pub bytes http {
        let nl = 0x0D 0x0A | 0x0A;
        // What a method and a header's name are of: `tchar`.
        let tchar = [b'A'..=b'Z' b'a'..=b'z' b'0'..=b'9'
                     b'!' b'#' b'$' b'%' b'&' b'\'' b'*' b'+' b'-' b'.' b'^' b'_' b'`' b'|' b'~'];
        let digit = [b'0'..=b'9'];
        // A header's value and a reason: a tab, and all but controls.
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
