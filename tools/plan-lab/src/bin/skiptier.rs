//! An experiment, kept with its result: would a table tier skip faster than the
//! code `skip <rule>;` emits? The emitted recognizer is a `match` on its state
//! with a `match` on the kind inside each arm. The candidate is one indexed load
//! per token, `T[state][kind]`, giving the next state and whether to push or
//! pop. The table below is JSON's, written by hand, which is the best such a
//! tier could emit for it: ten states and no entry that does more than one
//! thing.
//!
//! Both skip the kinds of each document, already scanned, and are held to one
//! verdict and one stopping place on the document and on damaged copies of its
//! kinds before anything is timed.
//!
//! Rows are `document stage ns/token` where the stage is `emitted` or `table`,
//! so lower is better; `ab.py` reads MB/s and is not what runs this.
//!
//! usage: `skiptier CORPORA_DIR [PASSES]`
use parso_core::source::KindSlice;
use parso_macros::{grammar, lexer};
use parso_plan_lab::{corpora, median, MANIFEST};
use std::hint::black_box;
use std::time::Instant;

lexer! {
    JTok {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\' '\u{0}'..='\u{1f}'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
        Num    = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        LBrace = "{";
        RBrace = "}";
        LBracket = "[";
        RBracket = "]";
        Comma  = ",";
        Colon  = ":";
        True   = "true";
        False  = "false";
        Null   = "null";
    }
}

grammar! {
    json {
        tokens jtok;
        start value;
        terminal '{' = LBrace;
        terminal '}' = RBrace;
        terminal '[' = LBracket;
        terminal ']' = RBracket;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal 't' = True;
        terminal 'f' = False;
        terminal 'n' = Null;
        skip value;
        rule value {
            '{' members '}' = "object",
            '[' elements ']' = "array",
            Str = "string",
            Num = "number",
            't' = "true",
            'f' = "false",
            'n' = "null",
        }
        rule members { = "nil", pair members_rest = "cons", }
        rule members_rest { = "nil", ',' pair members_rest = "more", }
        rule pair { Str ':' value = "pair", }
        rule elements { = "nil", value elements_rest = "cons", }
        rule elements_rest { = "nil", ',' value elements_rest = "more", }
    }
}

// The states of the table: where in a value the skip stands.
const TOP: u8 = 0; // before the value
const A_FIRST: u8 = 1; // after `[`
const A_AFTER: u8 = 2; // after an element
const A_VALUE: u8 = 3; // after `,` in an array
const O_FIRST: u8 = 4; // after `{`
const O_COLON: u8 = 5; // after a key
const O_VALUE: u8 = 6; // after `:`
const O_AFTER: u8 = 7; // after a member
const O_KEY: u8 = 8; // after `,` in an object
const DONE: u8 = 9;
const STATES: usize = 10;
const KINDS: usize = 16;

// An entry: what to do in the top byte, the state to come back to in the
// middle one, the next state in the low one.
const GO: u32 = 0;
const PUSH: u32 = 1 << 16;
const POP: u32 = 2 << 16;
const ERR: u32 = 3 << 16;

fn table() -> [[u32; KINDS]; STATES] {
    use jtok::*;
    let mut t = [[ERR; KINDS]; STATES];
    // A value where one is expected: a scalar goes to what follows a value
    // there, a bracket goes inside and comes back to it.
    for (state, after) in [(TOP, DONE), (A_FIRST, A_AFTER), (A_VALUE, A_AFTER), (O_VALUE, O_AFTER)] {
        for k in [K_Str, K_Num, K_True, K_False, K_Null] {
            t[state as usize][k as usize] = GO | after as u32;
        }
        t[state as usize][K_LBracket as usize] = PUSH | (after as u32) << 8 | A_FIRST as u32;
        t[state as usize][K_LBrace as usize] = PUSH | (after as u32) << 8 | O_FIRST as u32;
    }
    t[A_FIRST as usize][K_RBracket as usize] = POP;
    t[A_AFTER as usize][K_RBracket as usize] = POP;
    t[A_AFTER as usize][K_Comma as usize] = GO | A_VALUE as u32;
    t[O_FIRST as usize][K_RBrace as usize] = POP;
    t[O_FIRST as usize][K_Str as usize] = GO | O_COLON as u32;
    t[O_COLON as usize][K_Colon as usize] = GO | O_VALUE as u32;
    t[O_AFTER as usize][K_RBrace as usize] = POP;
    t[O_AFTER as usize][K_Comma as usize] = GO | O_KEY as u32;
    t[O_KEY as usize][K_Str as usize] = GO | O_COLON as u32;
    t
}

/// One value skipped by the table: `Ok` with the index after it, or the index of
/// the kind that didn't fit.
#[inline(never)]
fn skip_by_table(t: &[[u32; KINDS]; STATES], kinds: &[u8], stack: &mut Vec<u8>) -> Result<usize, usize> {
    let base = stack.len();
    let (mut state, mut i) = (TOP, 0usize);
    loop {
        let Some(&k) = kinds.get(i) else {
            stack.truncate(base);
            return Err(i);
        };
        let e = t[state as usize][(k as usize) & (KINDS - 1)];
        match e & 0xff_0000 {
            GO => state = e as u8,
            PUSH => {
                stack.push((e >> 8) as u8);
                state = e as u8;
            }
            POP => state = stack.pop().expect("a close is read inside its bracket"),
            _ => {
                stack.truncate(base);
                return Err(i);
            }
        }
        i += 1;
        if state == DONE {
            return Ok(i);
        }
    }
}

#[inline(never)]
fn skip_emitted(kinds: &[u8], stack: &mut Vec<u16>) -> Result<usize, usize> {
    let mut s = KindSlice { kinds, at: 0 };
    match json::skip_value(&mut s, stack) {
        Ok(()) => Ok(s.at),
        Err(_) => Err(s.at),
    }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("corpora directory"));
    let passes: usize = std::env::args().nth(2).map_or(25, |p| p.parse().expect("passes"));
    assert!(jtok::K_Null as usize <= KINDS - 1, "a kind past the table's width");
    let t = table();
    println!("{:<28}{:<10}{:>10}", "document", "stage", "ns/token");
    for d in corpora(&dir, MANIFEST) {
        if d.grammar != "json" {
            continue;
        }
        let scan = jtok::structural(&d.text).expect("lexes");
        let kinds = &scan.kinds;
        let (mut a, mut b) = (Vec::new(), Vec::new());
        // One verdict and one place, on the document and on its kinds damaged:
        // one changed, one dropped, the end cut off.
        assert_eq!(skip_emitted(kinds, &mut a), Ok(kinds.len()), "{}", d.name);
        assert_eq!(skip_by_table(&t, kinds, &mut b), Ok(kinds.len()), "{}", d.name);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for round in 0..300 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed as usize) % kinds.len();
            let mut damaged = kinds.clone();
            match round % 3 {
                0 => damaged[at] = 1 + (seed >> 40) as u8 % 12,
                1 => {
                    damaged.remove(at);
                }
                _ => damaged.truncate(at),
            }
            assert_eq!(skip_emitted(&damaged, &mut a), skip_by_table(&t, &damaged, &mut b), "{} round {round}", d.name);
            assert!(a.is_empty() && b.is_empty());
        }
        let time = |f: &mut dyn FnMut()| {
            let v: Vec<f64> = (0..passes)
                .map(|_| {
                    let t0 = Instant::now();
                    f();
                    t0.elapsed().as_secs_f64()
                })
                .collect();
            median(v) * 1e9 / kinds.len() as f64
        };
        // Alternated, three times each, the median of the medians.
        let (mut emitted, mut tabled) = (Vec::new(), Vec::new());
        for _ in 0..3 {
            emitted.push(time(&mut || {
                black_box(skip_emitted(black_box(kinds), &mut a)).unwrap();
            }));
            tabled.push(time(&mut || {
                black_box(skip_by_table(black_box(&t), black_box(kinds), &mut b)).unwrap();
            }));
        }
        println!("{:<28}{:<10}{:>10.3}", d.name, "emitted", median(emitted));
        println!("{:<28}{:<10}{:>10.3}", d.name, "table", median(tabled));
    }
}
