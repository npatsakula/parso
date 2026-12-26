//! CBOR's definition: the tokens and the rules, one macro call.
//!
//! A token's first byte is a major type in its high three bits and in
//! the low five an argument, or the width of one that follows: a
//! number, a length and that many bytes, or a count and that many
//! values. The lexer follows lengths and counts and closes each array
//! and map with [`cbor::token::Token::End`], so the rules are ordinary
//! ones. A string or a container may also say no length and run to the
//! break, `0xFF`, which is that same end token with a byte of its own.
//! A tag is a container of the one value it is of. The bytes the format
//! reserves start no token.
//!
//! Every byte of the format is in this file and nowhere else: the
//! readers go by the kinds and productions the macro makes of these
//! lines, and [`put`] is the bytes written, held to the lexer by its
//! tests.

parso_macros::parser! {
    pub bytes cbor {
        Uint      = [0x00..=0x17] | 0x18 any | 0x19 any{2} | 0x1A any{4} | 0x1B any{8};
        Nint      = [0x20..=0x37] | 0x38 any | 0x39 any{2} | 0x3A any{4} | 0x3B any{8};
        Bytes     = [0x40..=0x57] bytes(tag & 0x1F) | 0x58 bytes(u8) | 0x59 bytes(u16) | 0x5A bytes(u32) | 0x5B bytes(u64);
        Text      = [0x60..=0x77] bytes(tag & 0x1F) | 0x78 bytes(u8) | 0x79 bytes(u16) | 0x7A bytes(u32) | 0x7B bytes(u64);
        Array     = [0x80..=0x97] items(tag & 0x1F) | 0x98 items(u8) | 0x99 items(u16) | 0x9A items(u32) | 0x9B items(u64);
        Map       = [0xA0..=0xB7] items(2 * (tag & 0x1F)) | 0xB8 items(2 * u8) | 0xB9 items(2 * u16)
                  | 0xBA items(2 * u32) | 0xBB items(2 * u64);
        // The tag's number is in the header, as a `Uint`'s is; what it
        // counts is the one value after it.
        Tag       = [0xC0..=0xD7] items(1) | 0xD8 any items(1) | 0xD9 any{2} items(1) | 0xDA any{4} items(1)
                  | 0xDB any{8} items(1);
        Simple    = [0xE0..=0xF3] | 0xF8 [0x20..=0xFF];
        False     = 0xF4;
        True      = 0xF5;
        Null      = 0xF6;
        Undefined = 0xF7;
        F16       = 0xF9 any{2};
        F32       = 0xFA any{4};
        F64       = 0xFB any{8};
        // No length: chunks or items up to the break.
        BytesOpen = 0x5F items(..);
        TextOpen  = 0x7F items(..);
        ArrayOpen = 0x9F items(..);
        MapOpen   = 0xBF items(..);
        end End = 0xFF;

        start value;
        skip value;
        choose value;
        semantics;

        // What an error calls each token by.
        label Uint = "an integer";
        label Nint = "an integer";
        label Bytes = "bytes";
        label Text = "a string";
        label Array = "an array";
        label Map = "a map";
        label Tag = "a tag";
        label Simple = "a simple value";
        label False = "a boolean";
        label True = "a boolean";
        label Null = "null";
        label Undefined = "undefined";
        label F16 = "a float";
        label F32 = "a float";
        label F64 = "a float";
        label BytesOpen = "bytes";
        label TextOpen = "a string";
        label ArrayOpen = "an array";
        label MapOpen = "a map";
        label End = "the end of a container";
        label value = "a value";

        rule value {
            Uint                 = "uint",
            Nint                 = "nint",
            Bytes                = "bytes",
            Text                 = "text",
            Array value* End     = "array",
            Map pair* End        = "map",
            Tag value End        = "tag",
            Simple               = "simple",
            False                = "false",
            True                 = "true",
            Null                 = "null",
            Undefined            = "undefined",
            F16                  = "f16",
            F32                  = "f32",
            F64                  = "f64",
            // A string in chunks, each a string that says its length.
            BytesOpen @enter_bytes_chunks Bytes* End = "bytes_chunks",
            TextOpen @enter_text_chunks Text* End   = "text_chunks",
            ArrayOpen value* End = "array_open",
            MapOpen pair* End    = "map_open",
        }
        rule pair {
            value value = "pair",
        }
    }
}

/// A header's argument: the number in the first byte's low five bits,
/// or in the one, two, four or eight bytes after it. An integer's
/// value, a tag's number, a simple value's.
#[inline]
pub fn argument(header: &[u8]) -> u64 {
    match *header {
        [first] => u64::from(first & 0x1F),
        [_, a] => u64::from(a),
        [_, a, b] => u64::from(u16::from_be_bytes([a, b])),
        [_, a, b, c, d] => u64::from(u32::from_be_bytes([a, b, c, d])),
        [_, ref wide @ ..] => u64::from_be_bytes(wide.try_into().expect("eight bytes by the lexer")),
        [] => unreachable!("a token is not empty"),
    }
}

/// A half-precision float's value, from its bits.
pub fn half(bits: u16) -> f64 {
    let (sign, exponent, fraction) = (u64::from(bits >> 15), u64::from(bits >> 10 & 0x1F), u64::from(bits & 0x3FF));
    let magnitude = match exponent {
        0 => fraction as f64 * 2f64.powi(-24),
        // Infinity and every NaN, its payload kept.
        31 => f64::from_bits(0x7FF << 52 | fraction << 42),
        _ => (fraction + 1024) as f64 * 2f64.powi(exponent as i32 - 25),
    };
    f64::from_bits(magnitude.to_bits() | sign << 63)
}

/// The half-precision bits of `value`, if it is one exactly.
fn as_half(value: f64) -> Option<u16> {
    let bits = value.to_bits();
    let (sign, exponent, fraction) = ((bits >> 63) as u16, (bits >> 52 & 0x7FF) as i32 - 1023, bits & ((1 << 52) - 1));
    let magnitude = match exponent {
        // Zero; a double's own subnormals are below every half.
        -1023 if fraction == 0 => 0,
        1024 => 0x7C00 | (fraction >> 42) as u16,
        -14..=15 => ((exponent + 15) as u16) << 10 | (fraction >> 42) as u16,
        // A half's subnormals: the leading one is a bit of the fraction.
        -24..=-15 => ((1 << 52 | fraction) >> (28 - exponent)) as u16,
        _ => return None,
    };
    let found = magnitude | sign << 15;
    (half(found).to_bits() == bits).then_some(found)
}

/// The format, written: each function puts out what the lexer above
/// reads back as the token it is named for, in the shortest form.
pub mod put {
    use super::cbor::grammar::spelling;
    use crate::Error;

    /// A major type and its argument, in the narrowest of the five forms.
    fn head(out: &mut Vec<u8>, major: u8, n: u64) {
        match n {
            0..=0x17 => out.push(major | n as u8),
            0x18..=0xFF => out.extend_from_slice(&[major | 0x18, n as u8]),
            0x100..=0xFFFF => tagged(out, major | 0x19, &(n as u16).to_be_bytes()),
            0x1_0000..=0xFFFF_FFFF => tagged(out, major | 0x1A, &(n as u32).to_be_bytes()),
            _ => tagged(out, major | 0x1B, &n.to_be_bytes()),
        }
    }

    fn tagged(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
        out.push(tag);
        out.extend_from_slice(bytes);
    }

    pub fn null(out: &mut Vec<u8>) {
        out.extend_from_slice(spelling::Null);
    }

    pub fn undefined(out: &mut Vec<u8>) {
        out.extend_from_slice(spelling::Undefined);
    }

    pub fn bool(out: &mut Vec<u8>, value: bool) {
        out.extend_from_slice(if value { spelling::True } else { spelling::False });
    }

    pub fn uint(out: &mut Vec<u8>, n: u64) {
        head(out, 0x00, n);
    }

    /// The negative number `-1 - n`: every one down to `-2^64`.
    pub fn nint(out: &mut Vec<u8>, n: u64) {
        head(out, 0x20, n);
    }

    pub fn int(out: &mut Vec<u8>, n: i64) {
        match n {
            0.. => uint(out, n as u64),
            _ => nint(out, !n as u64),
        }
    }

    /// Any integer the format holds, `-2^64` to `2^64 - 1`.
    pub fn integer(out: &mut Vec<u8>, n: i128) -> Result<(), Error> {
        match (u64::try_from(n), u64::try_from(-1 - n)) {
            (Ok(n), _) => uint(out, n),
            (_, Ok(n)) => nint(out, n),
            _ => return Err(Error::custom(format!("{n} is outside what a CBOR integer holds, -2^64 to 2^64 - 1"))),
        }
        Ok(())
    }

    /// A float in the shortest of the three widths that holds it
    /// exactly, a NaN's payload included.
    pub fn f64(out: &mut Vec<u8>, value: f64) {
        if let Some(bits) = super::as_half(value) {
            tagged(out, 0xF9, &bits.to_be_bytes());
        } else if f64::from(value as f32).to_bits() == value.to_bits() {
            tagged(out, 0xFA, &(value as f32).to_be_bytes());
        } else {
            tagged(out, 0xFB, &value.to_be_bytes());
        }
    }

    /// How many bytes [`f64`](fn@f64) writes `value` in: the narrowest width
    /// that holds it, and its byte before.
    pub fn f64_len(value: f64) -> usize {
        if super::as_half(value).is_some() {
            3
        } else if f64::from(value as f32).to_bits() == value.to_bits() {
            5
        } else {
            9
        }
    }

    /// An `f32`, as the `f64` it is.
    pub fn f32(out: &mut Vec<u8>, value: f32) {
        f64(out, f64::from(value))
    }

    /// A simple value, one of `0..=19` or `32..=255`; the rest are
    /// `false`, `true`, `null` and `undefined`, or the format's own.
    pub fn simple(out: &mut Vec<u8>, n: u8) -> Result<(), Error> {
        match n {
            0..=19 => out.push(0xE0 | n),
            32.. => out.extend_from_slice(&[0xF8, n]),
            _ => return Err(Error::custom(format!("{n} is no simple value: 20 to 31 are the format's"))),
        }
        Ok(())
    }

    pub fn str(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
        head(out, 0x60, text.len() as u64);
        out.extend_from_slice(text.as_bytes());
        Ok(())
    }

    pub fn bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
        head(out, 0x40, bytes.len() as u64);
        out.extend_from_slice(bytes);
        Ok(())
    }

    /// An array's opening, for `len` values after it. Nothing closes it.
    pub fn array(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
        head(out, 0x80, len as u64);
        Ok(())
    }

    /// A map's opening, for `len` pairs after it. Nothing closes it.
    pub fn map(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
        head(out, 0xA0, len as u64);
        Ok(())
    }

    /// A tag, for the one value after it.
    pub fn tag(out: &mut Vec<u8>, number: u64) {
        head(out, 0xC0, number);
    }
}
