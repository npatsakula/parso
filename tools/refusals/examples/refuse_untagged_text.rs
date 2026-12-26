//! The second stage of the untagged order check of the record formats,
//! by the language of text the variants read: a pair whose only shared
//! kind is the text kind — a leaf read and written by a text adapter,
//! `as = Text<P>` — is told apart by `P`'s language against the
//! other's, `refusal`'s const walk of the two, and refused at EACH
//! variant where they are not (E0080, an inline `const`'s `panic!` in
//! the read, evaluated under `cargo build` alone as the read is
//! generic, `cargo check` never monomorphizing — M1b's and A2's
//! precedent). What a type reads by its own `Read` is every text,
//! `Lang::ANY` a superset, so a `String` beside an adapter says `may
//! both read`; two languages of more pairs of states than the walk's
//! cap says they are too large to compare. A unit-variant enum's text
//! is its names, its `Read::TEXT` the trie of them, exact: beside an
//! adapter whose language holds one of them the pair says `both read`
//! the name.
//!
//! The languages are `lang;`'s — real ones, emitted of the parsers the
//! adapters parse by — but for the too-large pair, two counting
//! automata of 202 states, built by hand as the tables a `Lang` holds:
//! no grammar of few tokens is too large to compare.

use parso::format::Text;
use parso::format::lang::Lang;
use parso::format::TextAdapter;
use parso::msgpack::ReadMsgpack;

// A stamp, and a date with a time after it or none: the second holds
// the first, so `At` and `Loose` both read a stamp.
parso::parser! {
    stamp {
        ws    = [' '];
        Num   = ['0'..='9'];
        Minus = "-";
        T     = "T";
        Colon = ":";
        Z     = "Z";
        lang;
        start stamp;
        rule stamp {
            Num Num Num Num Minus Num Num Minus Num Num
            T Num Num Colon Num Num Colon Num Num Z = "stamp",
        }
    }
}

parso::parser! {
    loose {
        ws    = [' '];
        Num   = ['0'..='9'];
        Minus = "-";
        T     = "T";
        Colon = ":";
        Z     = "Z";
        lang;
        start loose;
        rule loose {
            Num Num Num Num Minus Num Num Minus Num Num
            (T Num Num Colon Num Num Colon Num Num)? Z? = "loose",
        }
    }
}

/// A stamp, as its text is read: the value an adapter makes of it.
#[derive(Clone, Debug, PartialEq)]
struct Stamp(String);

/// The adapter `At`'s field is read through: the parser's language,
/// its parse of the text, the text itself shown back.
struct AtP;

impl TextAdapter<Stamp> for AtP {
    const LANG: Lang = stamp::LANG;
    fn parse(text: &str) -> Result<Stamp, parso::error::Error> {
        stamp::parse(text)?;
        Ok(Stamp(text.to_owned()))
    }
    fn show(v: &Stamp) -> impl std::fmt::Display {
        v.0.as_str()
    }
}

/// `Loose`'s, of the date with a time after it or none.
struct LooseP;

impl TextAdapter<Stamp> for LooseP {
    const LANG: Lang = loose::LANG;
    fn parse(text: &str) -> Result<Stamp, parso::error::Error> {
        loose::parse(text)?;
        Ok(Stamp(text.to_owned()))
    }
    fn show(v: &Stamp) -> impl std::fmt::Display {
        v.0.as_str()
    }
}

// `At` and `Loose` both read "0000-00-00T00:00:00Z": their exact
// languages share the stamp, so the second stage refuses the pair at
// each variant.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum Both {
    At(#[parso(as = Text<AtP>)] Stamp),
    Loose(#[parso(as = Text<LooseP>)] Stamp),
}

// `At` and `Any` may both read "0000-00-00T00:00:00Z": a `String`
// reads every text, its `Read::TEXT` a superset, so the languages
// cannot be told apart.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum MayBoth {
    At(#[parso(as = Text<AtP>)] Stamp),
    Any(String),
}

// Two counting automata of 202 states: more pairs of states than the
// walk's cap (16,384), so `A` and `B` are too large to compare.
const STATES: usize = 202;

/// A language counting `letter` mod 200, `other` leaving it be, ending
/// in `end`: the tables a `Lang` holds, for one too large to compare.
const fn counter(letter: u8, other: u8, end: u8) -> ([u8; 256], [u16; STATES * 4], [bool; STATES]) {
    let mut classes = [0u8; 256];
    classes[letter as usize] = 1;
    classes[other as usize] = 2;
    classes[end as usize] = 3;
    let mut trans = [0u16; STATES * 4];
    let mut i = 0;
    while i < STATES - 2 {
        trans[(1 + i) * 4 + 1] = (1 + (i + 1) % (STATES - 2)) as u16;
        trans[(1 + i) * 4 + 2] = (1 + i) as u16;
        i += 1;
    }
    trans[4 + 3] = (STATES - 1) as u16;
    let mut accept = [false; STATES];
    accept[STATES - 1] = true;
    (classes, trans, accept)
}

const CA: Lang = {
    const TABLES: ([u8; 256], [u16; STATES * 4], [bool; STATES]) = counter(b'a', b'b', b'x');
    Lang { classes: &TABLES.0, trans: &TABLES.1, width: 4, accept: &TABLES.2, exact: true }
};
const CB: Lang = {
    const TABLES: ([u8; 256], [u16; STATES * 4], [bool; STATES]) = counter(b'b', b'a', b'y');
    Lang { classes: &TABLES.0, trans: &TABLES.1, width: 4, accept: &TABLES.2, exact: true }
};

/// The adapter `A`'s field is read through: a number's text, of a
/// language too large to compare against `B`'s.
struct BigA;

impl TextAdapter<u64> for BigA {
    const LANG: Lang = CA;
    fn parse(text: &str) -> Result<u64, parso::error::Error> {
        text.parse().map_err(parso::error::Error::custom)
    }
    fn show(v: &u64) -> impl std::fmt::Display {
        v
    }
}

/// `B`'s, likewise.
struct BigB;

impl TextAdapter<u64> for BigB {
    const LANG: Lang = CB;
    fn parse(text: &str) -> Result<u64, parso::error::Error> {
        text.parse().map_err(parso::error::Error::custom)
    }
    fn show(v: &u64) -> impl std::fmt::Display {
        v
    }
}

// `A` and `B` are too large to compare: say `#[parso(allow_undecided)]`
// on the enum.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum TooLarge {
    A(#[parso(as = Text<BigA>)] u64),
    B(#[parso(as = Text<BigB>)] u64),
}

// A keyword, read as its name: a unit-variant enum's text is its names,
// its `Read::TEXT` the trie of `auto` and `break`, exact.
#[derive(ReadMsgpack)]
#[parso(rename_all = "lowercase")]
enum Keyword {
    Auto,
    Break,
}

// A width's text: `auto`, or a number and `px` — `auto` a name of
// `Keyword`'s, inside this language.
parso::parser! {
    fit {
        ws   = [' '];
        Num  = ['0'..='9']+;
        Auto = "auto";
        Px   = "px";
        lang;
        start fit;
        rule fit {
            Auto = "auto",
            Num Px = "px",
        }
    }
}

/// The adapter `Size`'s field is read through: the parser's language,
/// its parse of the text, the text itself shown back.
struct FitP;

impl TextAdapter<String> for FitP {
    const LANG: Lang = fit::LANG;
    fn parse(text: &str) -> Result<String, parso::error::Error> {
        fit::parse(text)?;
        Ok(text.to_owned())
    }
    fn show(v: &String) -> impl std::fmt::Display {
        v
    }
}

// `Auto` and `Size` both read "auto": the keyword's name is inside the
// adapter's language, two exact languages sharing a text, so the second
// stage refuses the pair at each variant.
#[derive(ReadMsgpack)]
#[parso(untagged)]
enum NameInside {
    Auto(Keyword),
    Size(#[parso(as = Text<FitP>)] String),
}

fn main() {}
