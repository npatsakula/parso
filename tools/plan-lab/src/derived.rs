//! Rung J2 of the IR plan, a gate before the emitter is rewritten: JSON's
//! scanner as it would be printed from the rows of its merged automaton,
//! written by hand, to be held beside the scanner the macro emits today
//! from the planner's shapes. A coded state is a block, and a way past a
//! state is what `accel.rs` found worth having:
//!
//! - the start state's row is the `match` on the first byte;
//! - a final state on the first byte, the punctuation, is its kind, by one
//!   table for all of them;
//! - the string's body, a needle state, is `find_any_of`, and where an
//!   escape leads back to it the byte it is entered at is looked at
//!   before the kernel is called, for another escape;
//! - the escape's state is a `match` on its row, and the four hex digits
//!   after `u` a path;
//! - a number's states are blocks one after another, the automaton having
//!   no way back but a state to itself: the digits are loops of a range,
//!   a fraction's and an exponent's by `range_run_end` with four bytes
//!   before the words, which is the planner's `RunWalk`, and a state that does not accept, after `.`, `e` or a sign, is left
//!   only with a digit seen, so the last state that accepted is where the
//!   token ends;
//! - `true`, `false` and `null` are paths of single bytes, one compare.
//!
//! An error is where the token starts: its words are `stuck`'s, cold, and
//! not this probe's.

use parso_core::scan::{find_any_of, range_run_end};

const WS: [bool; 256] = {
    let mut ws = [false; 256];
    ws[b' ' as usize] = true;
    ws[b'\t' as usize] = true;
    ws[b'\n' as usize] = true;
    ws[b'\r' as usize] = true;
    ws
};

/// The kind and one of a token that is its first byte and ends there:
/// the start state's row where it leads to a final state.
const FIRST: [u8; 256] = {
    let mut first = [0; 256];
    first[b'{' as usize] = 3;
    first[b'}' as usize] = 4;
    first[b'[' as usize] = 5;
    first[b']' as usize] = 6;
    first[b',' as usize] = 7;
    first[b':' as usize] = 8;
    first
};

const HEX: [bool; 256] = {
    let mut hex = [false; 256];
    let mut b = 0;
    while b < 256 {
        hex[b] = (b as u8).is_ascii_hexdigit();
        b += 1;
    }
    hex
};

pub const STR: u8 = 0;
pub const NUM: u8 = 1;

/// The spans and the kinds, as the emitted `structural` has them, or the
/// byte a token no rule of the lexer takes starts at.
pub fn structural(input: &str) -> Result<(Vec<(u32, u32)>, Vec<u8>), usize> {
    let mut spans = Vec::with_capacity(input.len() / 3 + 1);
    let mut kinds = Vec::with_capacity(input.len());
    from(input.as_bytes(), &mut spans, &mut kinds)?;
    Ok((spans, kinds))
}

fn from(bytes: &[u8], out: &mut Vec<(u32, u32)>, kinds: &mut Vec<u8>) -> Result<(), usize> {
    assert!(kinds.is_empty() && kinds.capacity() >= bytes.len());
    assert!(out.is_empty() && out.capacity() > bytes.len() / 3);
    let len = bytes.len();
    let mut i = 0usize;
    // A token is written where its state ends it, a branch of its own
    // back to the top, as the emitted scanner has it: one place for all
    // of them was 3 to 10 percent more cycles on documents of strings.
    macro_rules! token {
        ($top:lifetime, $kind:expr, $start:expr) => {{
            kinds.push($kind);
            out.push(($start as u32, i as u32));
            continue $top;
        }};
    }
    'outer: while i < len {
        while i < len && WS[bytes[i] as usize] {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        match bytes[i] {
            b'"' => {
                i = find_any_of::<2>(bytes, i + 1, b"\"\\");
                loop {
                    match bytes.get(i) {
                        Some(b'"') => {
                            i += 1;
                            token!('outer, STR, start);
                        }
                        // The escape's state, and again while an
                        // escape follows an escape.
                        Some(_) => loop {
                            match bytes.get(i + 1) {
                                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => i += 2,
                                Some(b'u') => match bytes.get(i + 2..i + 6) {
                                    Some(hex) if HEX[hex[0] as usize] & HEX[hex[1] as usize] & HEX[hex[2] as usize] & HEX[hex[3] as usize] => i += 6,
                                    _ => return Err(start),
                                },
                                _ => return Err(start),
                            }
                            if !(i < len && bytes[i] == b'\\') {
                                break;
                            }
                        },
                        None => return Err(start),
                    }
                    i = find_any_of::<2>(bytes, i, b"\"\\");
                }
            }
            b'-' | b'0'..=b'9' => {
                if bytes[i] == b'-' {
                    i += 1;
                    if !(i < len && bytes[i].is_ascii_digit()) {
                        return Err(start);
                    }
                }
                if bytes[i] == b'0' {
                    i += 1;
                } else {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    i = range_run_end::<4>(bytes, i + 2, b'0', b'9');
                }
                if i < len && bytes[i] | 0x20 == b'e' {
                    let mut j = i + 1;
                    if j < len && (bytes[j] == b'+' || bytes[j] == b'-') {
                        j += 1;
                    }
                    if j < len && bytes[j].is_ascii_digit() {
                        i = range_run_end::<4>(bytes, j + 1, b'0', b'9');
                    }
                }
                token!('outer, NUM, start);
            }
            b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                i += 1;
                token!('outer, FIRST[bytes[start] as usize] - 1, start);
            }
            b't' if bytes.get(i..i + 4) == Some(b"true") => {
                i += 4;
                token!('outer, 8, start);
            }
            b'f' if bytes.get(i..i + 5) == Some(b"false") => {
                i += 5;
                token!('outer, 9, start);
            }
            b'n' if bytes.get(i..i + 4) == Some(b"null") => {
                i += 4;
                token!('outer, 10, start);
            }
            _ => return Err(start),
        }
    }
    Ok(())
}
