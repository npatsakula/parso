//! DER's definition: the tokens and the rule, in one macro call.
//!
//! A value is its identifier, its length and that many bytes. An
//! identifier says whether the bytes are the value, a primitive one,
//! or values themselves, a constructed one, and that is all the lexer
//! goes by: two kinds, [`der::token::K_Prim`] a token with its bytes
//! and [`der::token::K_Cons`] a container of that many, closed by the
//! end token where they stop. Which value it is, an integer, a
//! sequence, is the identifier's number, read off the token by
//! [`tag`].
//!
//! A length is written one way, the shortest, and that is in the
//! tokens: a long form for a length a short one holds, or with a zero
//! byte before it, is no token.
//!
//! Every byte of the format's framing is in this file and nowhere
//! else; [`put`] is the bytes written, held to the lexer by its tests.

parso_macros::parser! {
    pub bytes der {
        // An identifier's number past 30: seven bits a byte, the high
        // ones first, every byte but the last with its high bit set,
        // the first no zero, and no more than 32 bits of them.
        let more = [0x80..=0xFF];
        let low = [0x00..=0x7F];
        let high = [0x1F..=0x7F]
                 | [0x81..=0xFF] low
                 | [0x81..=0xFF] more low
                 | [0x81..=0xFF] more{2} low
                 | [0x81..=0x8F] more{3} low;
        // An identifier with the bit for "constructed" clear, and set.
        let prim = [0x00..=0x1E 0x40..=0x5E 0x80..=0x9E 0xC0..=0xDE] | [0x1F 0x5F 0x9F 0xDF] high;
        let cons = [0x20..=0x3E 0x60..=0x7E 0xA0..=0xBE 0xE0..=0xFE] | [0x3F 0x7F 0xBF 0xFF] high;

        // A length under 128 is its byte; any other is a byte that
        // says how many bytes say it, the first of them no zero.
        Prim = prim [0x00..=0x7F] bytes(last)
             | prim 0x81 [0x80..=0xFF] bytes(last)
             | prim 0x82 [0x01..=0xFF] any bytes(last u16)
             | prim 0x83 [0x01..=0xFF] any{2} bytes(last u24)
             | prim 0x84 [0x01..=0xFF] any{3} bytes(last u32);
        Cons = cons [0x00..=0x7F] extent(last)
             | cons 0x81 [0x80..=0xFF] extent(last)
             | cons 0x82 [0x01..=0xFF] any extent(last u16)
             | cons 0x83 [0x01..=0xFF] any{2} extent(last u24)
             | cons 0x84 [0x01..=0xFF] any{3} extent(last u32);
        end End;

        start value;
        skip value;
        choose value;
        semantics;

        label Prim = "a primitive value";
        label Cons = "a constructed value";
        label End = "the end of a value's bytes";
        label value = "a value";

        rule value {
            Prim = "primitive",
            Cons value* End = "constructed",
        }
    }
}

use crate::Error;
use std::fmt;

/// Whose a tag's numbers are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    /// The standard's own: an integer, a sequence.
    Universal,
    Application,
    /// A number that means what the type around it says, `[0]`.
    Context,
    Private,
}

/// What an identifier says a value is: a class and a number in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag {
    pub class: Class,
    pub number: u32,
}

impl Tag {
    pub const BOOLEAN: Tag = Tag::universal(1);
    pub const INTEGER: Tag = Tag::universal(2);
    pub const BIT_STRING: Tag = Tag::universal(3);
    pub const OCTET_STRING: Tag = Tag::universal(4);
    pub const NULL: Tag = Tag::universal(5);
    pub const OBJECT_IDENTIFIER: Tag = Tag::universal(6);
    pub const ENUMERATED: Tag = Tag::universal(10);
    pub const UTF8_STRING: Tag = Tag::universal(12);
    pub const SEQUENCE: Tag = Tag::universal(16);
    pub const SET: Tag = Tag::universal(17);
    pub const NUMERIC_STRING: Tag = Tag::universal(18);
    pub const PRINTABLE_STRING: Tag = Tag::universal(19);
    pub const TELETEX_STRING: Tag = Tag::universal(20);
    pub const IA5_STRING: Tag = Tag::universal(22);
    pub const VISIBLE_STRING: Tag = Tag::universal(26);
    pub const UNIVERSAL_STRING: Tag = Tag::universal(28);
    pub const BMP_STRING: Tag = Tag::universal(30);
    pub const UTC_TIME: Tag = Tag::universal(23);
    pub const GENERALIZED_TIME: Tag = Tag::universal(24);

    pub const fn universal(number: u32) -> Tag {
        Tag { class: Class::Universal, number }
    }

    /// `[number]`.
    pub const fn context(number: u32) -> Tag {
        Tag { class: Class::Context, number }
    }
}

/// As the notation writes it: `INTEGER`, `[0]`, `[APPLICATION 3]`.
impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = self.number;
        match self.class {
            Class::Universal => f.write_str(match number {
                1 => "BOOLEAN",
                2 => "INTEGER",
                3 => "BIT STRING",
                4 => "OCTET STRING",
                5 => "NULL",
                6 => "OBJECT IDENTIFIER",
                10 => "ENUMERATED",
                12 => "UTF8String",
                16 => "SEQUENCE",
                17 => "SET",
                18 => "NumericString",
                19 => "PrintableString",
                20 => "TeletexString",
                22 => "IA5String",
                23 => "UTCTime",
                24 => "GeneralizedTime",
                26 => "VisibleString",
                28 => "UniversalString",
                30 => "BMPString",
                _ => return write!(f, "[UNIVERSAL {number}]"),
            }),
            Class::Application => write!(f, "[APPLICATION {number}]"),
            Class::Context => write!(f, "[{number}]"),
            Class::Private => write!(f, "[PRIVATE {number}]"),
        }
    }
}

/// The tag and content body of a primitive DER token in a single pass
/// over its identifier and length header.
#[inline]
pub fn split_prim(token: &[u8]) -> (Tag, &[u8]) {
    if let &[first, len_byte, ref rest @ ..] = token
        && (first & 0x1F) != 0x1F
        && len_byte < 0x80
    {
        let class = match first >> 6 {
            0 => Class::Universal,
            1 => Class::Application,
            2 => Class::Context,
            _ => Class::Private,
        };
        return (Tag { class, number: u32::from(first & 0x1F) }, rest);
    }
    let first = token[0];
    let class = match first >> 6 {
        0 => Class::Universal,
        1 => Class::Application,
        2 => Class::Context,
        _ => Class::Private,
    };
    let (number, mut at) = if first & 0x1F != 0x1F {
        (u32::from(first & 0x1F), 1)
    } else {
        let mut n = 0u32;
        let mut i = 1;
        while i < token.len() {
            let b = token[i];
            n = (n << 7) | u32::from(b & 0x7F);
            i += 1;
            if b & 0x80 == 0 {
                break;
            }
        }
        (n, i)
    };
    let len_byte = token[at];
    at += if len_byte < 0x80 { 1 } else { 1 + usize::from(len_byte & 0x7F) };
    (Tag { class, number }, &token[at..])
}

/// The tag a token's identifier says.
#[inline]
pub fn tag(token: &[u8]) -> Tag {
    let first = token[0];
    let class = match first >> 6 {
        0 => Class::Universal,
        1 => Class::Application,
        2 => Class::Context,
        _ => Class::Private,
    };
    if first & 0x1F != 0x1F {
        return Tag { class, number: u32::from(first & 0x1F) };
    }
    // At most 32 bits of it, by the lexer.
    let mut number = 0u32;
    for &byte in &token[1..] {
        number = number << 7 | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            break;
        }
    }
    Tag { class, number }
}

/// Why an INTEGER's bytes are not one, or not one that is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegerError {
    /// No bytes.
    Empty,
    /// More bytes than say the number: a first byte of only its sign.
    Padded,
    /// More bytes than 128 bits hold.
    Wide(usize),
    /// A negative number, read as one with no sign.
    Negative(i128),
}

impl IntegerError {
    /// The error of the INTEGER at `at`.
    #[cold]
    pub fn at(self, at: usize) -> Error {
        match self {
            IntegerError::Empty => Error::syntax(at, "an INTEGER of one byte at least", "one of no bytes"),
            IntegerError::Padded => Error::syntax(at, "an INTEGER in the fewest bytes that say it", "one in more"),
            IntegerError::Wide(_) => Error::limit(at, "bytes of an INTEGER", 16),
            IntegerError::Negative(n) => Error::range(at, n, "u128"),
        }
    }
}

impl std::fmt::Display for IntegerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.at(0).message())
    }
}

/// An integer's bytes, held to the fewest that say it: two's
/// complement, the high byte first.
#[inline]
pub fn integer(body: &[u8]) -> Result<&[u8], IntegerError> {
    match body {
        [] => Err(IntegerError::Empty),
        [0x00, next, ..] if next & 0x80 == 0 => Err(IntegerError::Padded),
        [0xFF, next, ..] if next & 0x80 != 0 => Err(IntegerError::Padded),
        _ => Ok(body),
    }
}

/// An integer's number, one that 128 bits with a sign hold.
#[inline]
pub fn signed(body: &[u8]) -> Result<i128, IntegerError> {
    let body = integer(body)?;
    if body.len() > 16 {
        return Err(IntegerError::Wide(body.len()));
    }
    let sign = if body[0] & 0x80 != 0 { -1i128 } else { 0 };
    Ok(body.iter().fold(sign, |n, &byte| n << 8 | i128::from(byte)))
}

/// An integer's number, one that 128 bits with no sign hold: what
/// [`signed`] reads, and a zero byte before sixteen more.
#[inline]
pub fn unsigned(body: &[u8]) -> Result<u128, IntegerError> {
    let body = integer(body)?;
    if let [0x00, rest @ ..] = body
        && rest.len() == 16
    {
        return Ok(rest.iter().fold(0u128, |n, &byte| n << 8 | u128::from(byte)));
    }
    if body.len() > 16 {
        return Err(IntegerError::Wide(body.len()));
    }
    if body[0] & 0x80 != 0 {
        let n = body.iter().fold(-1i128, |n, &byte| n << 8 | i128::from(byte));
        return Err(IntegerError::Negative(n));
    }
    Ok(body.iter().fold(0u128, |n, &byte| n << 8 | u128::from(byte)))
}

/// The bytes written: an identifier, a length, and the fewest bytes
/// of an integer.
pub mod put {
    use super::{Class, Error, Tag};

    /// An identifier: the class, whether the value is constructed, and
    /// the number, in the first byte where it is under 31.
    pub fn identifier(out: &mut Vec<u8>, tag: Tag, constructed: bool) {
        let class = match tag.class {
            Class::Universal => 0x00,
            Class::Application => 0x40,
            Class::Context => 0x80,
            Class::Private => 0xC0,
        };
        let first = class | if constructed { 0x20 } else { 0 };
        if tag.number < 31 {
            return out.push(first | tag.number as u8);
        }
        out.push(first | 0x1F);
        let groups = (32 - tag.number.leading_zeros()).div_ceil(7);
        for group in (0..groups).rev() {
            let seven = (tag.number >> (7 * group)) as u8 & 0x7F;
            out.push(if group == 0 { seven } else { seven | 0x80 });
        }
    }

    /// A length, the one way it is written: its byte under 128, and
    /// otherwise how many bytes say it and those.
    pub fn length(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
        let (said, n) = length_bytes(len)?;
        out.extend_from_slice(&said[..n]);
        Ok(())
    }

    /// The bytes of a length, the first `n` of the five: one under 128,
    /// else a count of them and the fewest that say it.
    pub fn length_bytes(len: usize) -> Result<([u8; 5], usize), Error> {
        let Ok(len) = u32::try_from(len) else {
            return Err(Error::custom("a value of more than 4 GiB"));
        };
        let mut said = [len as u8, 0, 0, 0, 0];
        if len < 0x80 {
            return Ok((said, 1));
        }
        let skip = len.leading_zeros() as usize / 8;
        said[0] = 0x80 | (4 - skip) as u8;
        said[1..5 - skip].copy_from_slice(&len.to_be_bytes()[skip..]);
        Ok((said, 5 - skip))
    }

    /// The fewest bytes that say `n`, in the buffer from the index on.
    pub fn signed(n: i128) -> ([u8; 17], usize) {
        let mut bytes = [0u8; 17];
        bytes[1..].copy_from_slice(&n.to_be_bytes());
        let mut from = 1;
        while from < 16
            && ((bytes[from] == 0x00 && bytes[from + 1] & 0x80 == 0)
                || (bytes[from] == 0xFF && bytes[from + 1] & 0x80 != 0))
        {
            from += 1;
        }
        (bytes, from)
    }

    /// The same for a number with no sign: a zero byte before one
    /// whose high bit is set.
    pub fn unsigned(n: u128) -> ([u8; 17], usize) {
        match i128::try_from(n) {
            Ok(n) => signed(n),
            Err(_) => {
                let mut bytes = [0u8; 17];
                bytes[1..].copy_from_slice(&n.to_be_bytes());
                (bytes, 0)
            }
        }
    }
}
