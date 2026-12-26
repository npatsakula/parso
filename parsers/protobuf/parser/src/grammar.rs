//! The protobuf wire format's definition: the tokens and the rule, in
//! one macro call.
//!
//! A message is its fields one after another, and a field is a tag and
//! a value. The tag is a varint, the field's number above three bits
//! that say which of six kinds the field is, and the kind is all that
//! says where the value stops: a varint, four bytes, eight, a length
//! and that many bytes, or, a group, the fields up to a tag that ends
//! it. So a field is one token and its kind is the tag's three bits,
//! here six classes of first bytes.
//!
//! What a field of bytes holds, text or a message or numbers packed,
//! the bytes don't say; the schema does. So to the lexer it is bytes,
//! and a reader that knows them for a message enters the token,
//! [`crate::Reader::begin_message`]: the bytes are then the input, a
//! message as the outermost one is, until the reader leaves them.
//!
//! A varint is at most ten bytes, the tenth no more than one, and may
//! be written in more bytes than say it; a tag is one of 32 bits, and
//! its number is not zero. Either is a token only so.
//!
//! Every byte of the format's framing is in this file and nowhere
//! else; [`put`] is the bytes written, held to the lexer by its tests.

parso_macros::parser! {
    pub bytes proto {
        let more = [0x80..=0xFF];
        let low = [0x00..=0x7F];
        // A tag is a varint of 32 bits. After its first byte: four
        // bytes at most with bits in them, and of the fourth four
        // bits; a varint may be written in more bytes than say it, so
        // after those, bytes of no bits, ten in all.
        let zero = 0x80;
        let some = [0x81..=0xFF];
        let fifth = [0x00..=0x0F] | [0x80..=0x8F] zero{..4} 0x00;
        let rest = more{..2} low | more{3} fifth;
        // The same where the first byte had no bit of the number: some
        // bit of it here, a field's number being no zero.
        let nonzero = [0x01..=0x7F]
                    | some (more{..1} low | more{2} fifth)
                    | zero [0x01..=0x7F]
                    | zero some (low | more fifth)
                    | zero zero [0x01..=0x7F]
                    | zero zero some fifth
                    | zero zero zero ([0x01..=0x0F] | [0x81..=0x8F] zero{..4} 0x00);
        // A tag of each kind, by the three low bits of its first byte:
        // a number under 16 in that byte, a greater one in more, and
        // one in more that the first byte has nothing of.
        let varint = [0x08 0x10 0x18 0x20 0x28 0x30 0x38 0x40 0x48 0x50 0x58 0x60 0x68 0x70 0x78]
                    | [0x88 0x90 0x98 0xA0 0xA8 0xB0 0xB8 0xC0 0xC8 0xD0 0xD8 0xE0 0xE8 0xF0 0xF8] rest
                    | 0x80 nonzero;
        let fixed64 = [0x09 0x11 0x19 0x21 0x29 0x31 0x39 0x41 0x49 0x51 0x59 0x61 0x69 0x71 0x79]
                     | [0x89 0x91 0x99 0xA1 0xA9 0xB1 0xB9 0xC1 0xC9 0xD1 0xD9 0xE1 0xE9 0xF1 0xF9] rest
                     | 0x81 nonzero;
        let len = [0x0A 0x12 0x1A 0x22 0x2A 0x32 0x3A 0x42 0x4A 0x52 0x5A 0x62 0x6A 0x72 0x7A]
                 | [0x8A 0x92 0x9A 0xA2 0xAA 0xB2 0xBA 0xC2 0xCA 0xD2 0xDA 0xE2 0xEA 0xF2 0xFA] rest
                 | 0x82 nonzero;
        let start = [0x0B 0x13 0x1B 0x23 0x2B 0x33 0x3B 0x43 0x4B 0x53 0x5B 0x63 0x6B 0x73 0x7B]
                   | [0x8B 0x93 0x9B 0xA3 0xAB 0xB3 0xBB 0xC3 0xCB 0xD3 0xDB 0xE3 0xEB 0xF3 0xFB] rest
                   | 0x83 nonzero;
        let stop = [0x0C 0x14 0x1C 0x24 0x2C 0x34 0x3C 0x44 0x4C 0x54 0x5C 0x64 0x6C 0x74 0x7C]
                  | [0x8C 0x94 0x9C 0xA4 0xAC 0xB4 0xBC 0xC4 0xCC 0xD4 0xDC 0xE4 0xEC 0xF4 0xFC] rest
                  | 0x84 nonzero;
        let fixed32 = [0x0D 0x15 0x1D 0x25 0x2D 0x35 0x3D 0x45 0x4D 0x55 0x5D 0x65 0x6D 0x75 0x7D]
                     | [0x8D 0x95 0x9D 0xA5 0xAD 0xB5 0xBD 0xC5 0xCD 0xD5 0xDD 0xE5 0xED 0xF5 0xFD] rest
                     | 0x85 nonzero;

        Varint = varint (more{..8} low | more{9} [0x00..=0x01]);
        Fixed64 = fixed64 bytes(8);
        Len = len bytes(varint);
        Start = start;
        Stop = stop;
        Fixed32 = fixed32 bytes(4);

        start message;
        skip field;
        choose field;
        semantics;

        label Varint = "a varint field";
        label Fixed64 = "a field of eight bytes";
        label Len = "a field of bytes under a length";
        label Start = "a group's start";
        label Stop = "a group's end";
        label Fixed32 = "a field of four bytes";
        label field = "a field";
        label message = "a field";

        rule message {
            field* = "message",
        }

        rule field {
            Varint = "varint",
            Fixed64 = "fixed64",
            Len = "len",
            Fixed32 = "fixed32",
            Start @enter_group field* Stop = "group",
        }
    }
}

/// A tag's three low bits, the kind of a field.
pub mod wire {
    pub const VARINT: u8 = 0;
    pub const FIXED64: u8 = 1;
    pub const LEN: u8 = 2;
    pub const START: u8 = 3;
    pub const STOP: u8 = 4;
    pub const FIXED32: u8 = 5;
}

/// The varint a token's bytes start with, and how many bytes it is:
/// seven bits a byte, the low ones first, every byte but the last with
/// its high bit set. For bytes the lexer took as one.
#[inline]
pub fn varint_of(bytes: &[u8]) -> (u64, usize) {
    match bytes {
        [one, ..] if *one < 0x80 => (u64::from(*one), 1),
        _ => {
            let mut n = 0;
            for (at, &byte) in bytes.iter().enumerate().take(10) {
                n |= u64::from(byte & 0x7F) << (7 * at);
                if byte < 0x80 {
                    return (n, at + 1);
                }
            }
            (n, bytes.len().min(10))
        }
    }
}

/// [`varint_of`] for bytes no lexer has seen, a packed field's: `None`
/// for one cut short, of more than ten bytes, or past 64 bits.
#[inline]
pub fn varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let (n, len) = varint_of(bytes);
    let last = *bytes.get(len.checked_sub(1)?)?;
    (last < 0x80 && (len < 10 || last < 2)).then_some((n, len))
}

/// The number of the field a token is, and how many bytes its tag is.
#[inline]
pub fn number(token: &[u8]) -> (u32, usize) {
    let (tag, len) = varint_of(token);
    ((tag >> 3) as u32, len)
}

/// A signed number as `sint32` and `sint64` write it, the sign in the
/// low bit, and back.
#[inline]
pub fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

#[inline]
pub fn unzigzag(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

/// The bytes written: a varint, a tag, and a length before what it is
/// the length of.
pub mod put {
    use super::wire;

    #[inline]
    pub fn varint(out: &mut Vec<u8>, mut n: u64) {
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }

    /// A field's tag: its number and its kind, one of [`wire`]'s.
    #[inline]
    pub fn tag(out: &mut Vec<u8>, number: u32, kind: u8) {
        varint(out, u64::from(number) << 3 | u64::from(kind));
    }

    /// The tag of a field of bytes, their length, and the bytes, which
    /// `write` appends.
    #[inline]
    pub fn delimited(out: &mut Vec<u8>, number: u32, write: impl FnOnce(&mut Vec<u8>)) {
        tag(out, number, wire::LEN);
        let at = out.len();
        out.push(0);
        write(out);
        length(out, at);
    }

    /// The length of what was written after the byte at `at`, into
    /// that byte, which was kept for it; the rest is moved where the
    /// length is 128 or more.
    #[inline]
    pub fn length(out: &mut Vec<u8>, at: usize) {
        let len = out.len() - at - 1;
        if len < 0x80 {
            out[at] = len as u8;
        } else {
            long(out, at, len);
        }
    }

    #[cold]
    fn long(out: &mut Vec<u8>, at: usize, len: usize) {
        // The varint on the stack, seven bits a byte, the low first.
        let (mut said, mut n, mut rest) = ([0u8; 10], 0, len as u64);
        while rest >= 0x80 {
            said[n] = rest as u8 | 0x80;
            (n, rest) = (n + 1, rest >> 7);
        }
        said[n] = rest as u8;
        let old_len = out.len();
        out.resize(old_len + n, 0);
        out.copy_within(at + 1..old_len, at + 1 + n);
        out[at..at + 1 + n].copy_from_slice(&said[..=n]);
    }
}
