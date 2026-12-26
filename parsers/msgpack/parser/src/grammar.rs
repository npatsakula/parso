//! MessagePack's definition: the tokens and the rules, one macro call.
//!
//! A token is a tag and what the tag says follows: nothing, a fixed
//! number of bytes, a length and that many bytes, or a count and that
//! many values. The lexer follows lengths and counts and closes each
//! array and map with [`msgpack::token::Token::End`], so the rules are
//! ordinary ones. The byte the format reserves, `0xC1`, starts no token.
//!
//! Every tag is in this file and nowhere else: the readers go by the
//! kinds and productions the macro makes of these lines, and [`put`] is
//! the tags written, held to the lexer by its tests.

parso_macros::parser! {
    pub bytes msgpack {
        Nil    = 0xC0;
        False  = 0xC2;
        True   = 0xC3;
        PosFix = [0x00..=0x7F];
        NegFix = [0xE0..=0xFF];
        U8     = 0xCC any;
        U16    = 0xCD any{2};
        U32    = 0xCE any{4};
        U64    = 0xCF any{8};
        I8     = 0xD0 any;
        I16    = 0xD1 any{2};
        I32    = 0xD2 any{4};
        I64    = 0xD3 any{8};
        F32    = 0xCA any{4};
        F64    = 0xCB any{8};
        Str    = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16) | 0xDB bytes(u32);
        Bin    = 0xC4 bytes(u8) | 0xC5 bytes(u16) | 0xC6 bytes(u32);
        // A type byte and the data: one, two, four, eight or sixteen bytes of it.
        FixExt = 0xD4 any{2} | 0xD5 any{3} | 0xD6 any{5} | 0xD7 any{9} | 0xD8 any{17};
        // The length is the data's; the type byte comes before it.
        Ext    = 0xC7 bytes(u8 + 1) | 0xC8 bytes(u16 + 1) | 0xC9 bytes(u32 + 1);
        Array  = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16) | 0xDD items(u32);
        Map    = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16) | 0xDF items(2 * u32);
        end End;

        start value;
        skip value;
        choose value;
        semantics;

        // What an error calls each token by.
        label Nil = "nil";
        label False = "a boolean";
        label True = "a boolean";
        label PosFix = "an integer";
        label NegFix = "an integer";
        label U8 = "an integer";
        label U16 = "an integer";
        label U32 = "an integer";
        label U64 = "an integer";
        label I8 = "an integer";
        label I16 = "an integer";
        label I32 = "an integer";
        label I64 = "an integer";
        label F32 = "a float";
        label F64 = "a float";
        label Str = "a string";
        label Bin = "bytes";
        label FixExt = "an extension";
        label Ext = "an extension";
        label Array = "an array";
        label Map = "a map";
        label End = "the end of a container";
        label value = "a value";

        rule value {
            Nil              = "nil",
            False            = "false",
            True             = "true",
            PosFix           = "pos_fix",
            NegFix           = "neg_fix",
            U8               = "u8",
            U16              = "u16",
            U32              = "u32",
            U64              = "u64",
            I8               = "i8",
            I16              = "i16",
            I32              = "i32",
            I64              = "i64",
            F32              = "f32",
            F64              = "f64",
            Str              = "str",
            Bin              = "bin",
            FixExt           = "fix_ext",
            Ext              = "ext",
            Array value* End = "array",
            Map pair* End    = "map",
        }
        rule pair {
            value value = "pair",
        }
    }
}

/// The tags, written: each function puts out what the lexer above
/// reads back as the token it is named for, in the narrowest form.
pub mod put {
    use super::msgpack::grammar::spelling;
    use crate::Error;

    pub fn null(out: &mut Vec<u8>) {
        out.extend_from_slice(spelling::Nil);
    }

    pub fn bool(out: &mut Vec<u8>, value: bool) {
        out.extend_from_slice(if value { spelling::True } else { spelling::False });
    }

    pub fn uint(out: &mut Vec<u8>, n: u64) {
        match n {
            0..=0x7F => out.push(n as u8),
            0x80..=0xFF => out.extend_from_slice(&[0xCC, n as u8]),
            0x100..=0xFFFF => tagged(out, 0xCD, &(n as u16).to_be_bytes()),
            0x1_0000..=0xFFFF_FFFF => tagged(out, 0xCE, &(n as u32).to_be_bytes()),
            _ => tagged(out, 0xCF, &n.to_be_bytes()),
        }
    }

    /// A negative number in the narrowest signed form, a positive one as
    /// [`uint`] writes it.
    pub fn int(out: &mut Vec<u8>, n: i64) {
        match n {
            0.. => uint(out, n as u64),
            -32..=-1 => out.push(n as u8),
            -0x80..=-33 => out.extend_from_slice(&[0xD0, n as u8]),
            -0x8000..=-0x81 => tagged(out, 0xD1, &(n as i16).to_be_bytes()),
            -0x8000_0000..=-0x8001 => tagged(out, 0xD2, &(n as i32).to_be_bytes()),
            _ => tagged(out, 0xD3, &n.to_be_bytes()),
        }
    }

    pub fn f32(out: &mut Vec<u8>, value: f32) {
        tagged(out, 0xCA, &value.to_be_bytes());
    }

    pub fn f64(out: &mut Vec<u8>, value: f64) {
        tagged(out, 0xCB, &value.to_be_bytes());
    }

    pub fn str(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
        match text.len() {
            n @ 0..=31 => out.push(0xA0 | n as u8),
            n => counted(out, n, "a string", [Some(0xD9), Some(0xDA), Some(0xDB)])?,
        }
        out.extend_from_slice(text.as_bytes());
        Ok(())
    }

    pub fn bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
        counted(out, bytes.len(), "bytes", [Some(0xC4), Some(0xC5), Some(0xC6)])?;
        out.extend_from_slice(bytes);
        Ok(())
    }

    pub fn ext(out: &mut Vec<u8>, ty: i8, data: &[u8]) -> Result<(), Error> {
        match data.len() {
            1 => out.push(0xD4),
            2 => out.push(0xD5),
            4 => out.push(0xD6),
            8 => out.push(0xD7),
            16 => out.push(0xD8),
            n => counted(out, n, "an extension", [Some(0xC7), Some(0xC8), Some(0xC9)])?,
        }
        out.push(ty as u8);
        out.extend_from_slice(data);
        Ok(())
    }

    /// An array's opening, for `len` values after it. Nothing closes it.
    pub fn array(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
        match len {
            0..=15 => out.push(0x90 | len as u8),
            n => counted(out, n, "an array", [None, Some(0xDC), Some(0xDD)])?,
        }
        Ok(())
    }

    /// A map's opening, for `len` pairs after it. Nothing closes it.
    pub fn map(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
        match len {
            0..=15 => out.push(0x80 | len as u8),
            n => counted(out, n, "a map", [None, Some(0xDE), Some(0xDF)])?,
        }
        Ok(())
    }

    fn tagged(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
        out.push(tag);
        out.extend_from_slice(bytes);
    }

    /// A tag and a count in one, two or four bytes, the narrowest the
    /// format has for this token that holds it.
    fn counted(out: &mut Vec<u8>, n: usize, what: &str, tags: [Option<u8>; 3]) -> Result<(), Error> {
        match (n, tags) {
            (0..=0xFF, [Some(tag), ..]) => tagged(out, tag, &[n as u8]),
            (0..=0xFFFF, [_, Some(tag), _]) => tagged(out, tag, &(n as u16).to_be_bytes()),
            (0..=0xFFFF_FFFF, [.., Some(tag)]) => tagged(out, tag, &(n as u32).to_be_bytes()),
            _ => return Err(Error::custom(format!("{what} of {n} is longer than MessagePack can say"))),
        }
        Ok(())
    }
}
