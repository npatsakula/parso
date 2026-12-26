//! Extensions: [`Ext`], any one, its type and its data; [`Timestamp`],
//! the one the spec defines, type -1, and `SystemTime` through it.

use crate::grammar::msgpack::grammar::Prod;
use crate::grammar::put;
use crate::{Error, Msgpack, Read, Reader, Write};
use std::time::SystemTime;

/// An extension: the type the application gives it, and its data,
/// borrowed from the input. Types 0 to 127 are the application's,
/// -128 to -1 the spec's (-1 is [`Timestamp`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ext<'i> {
    pub kind: i8,
    pub data: &'i [u8],
}

/// The extension that stands at the cursor, taken: its type and data,
/// and where its token starts.
pub(crate) fn next_ext<'i>(cur: &mut Reader<'i>, what: &str) -> Result<(usize, i8, &'i [u8]), Error> {
    match cur.next_value(what)? {
        (Prod::ext, token) => {
            let body = cur.lexer().body(token);
            Ok((token.start(), body[0] as i8, &body[1..]))
        }
        (Prod::fix_ext, token) => {
            let body = cur.lexer().after_tag(token);
            Ok((token.start(), body[0] as i8, &body[1..]))
        }
        (_, token) => Err(cur.mismatch(token, what)),
    }
}

impl<'i> Read<'i, Msgpack> for Ext<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (_, kind, data) = next_ext(cur, "an extension")?;
        Ok(Ext { kind, data })
    }
}

impl Write<Msgpack> for Ext<'_> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::ext(out, self.kind, self.data)
    }
}

/// A moment, as the timestamp extension (type -1) holds one: seconds
/// since 1970 (before it negative) and nanoseconds into the second,
/// under a second's, as the only way one is made holds them. Written
/// in the narrowest of the spec's three widths that holds it:
/// four bytes of seconds (0 to 2^32 - 1, no nanoseconds), eight of
/// thirty bits of nanoseconds and thirty-four of seconds (0 to 2^34 - 1),
/// or twelve, four of nanoseconds and eight of seconds with a sign; any
/// of the three read, nanoseconds past 999,999,999 refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp {
    secs: i64,
    nanos: u32,
}

impl Timestamp {
    /// The extension's type.
    pub const KIND: i8 = -1;

    /// The moment `secs` seconds after 1970 with `nanos` into it, or
    /// `None` where the nanoseconds are past a second's: no moment is
    /// made that writes bytes the format has no place for.
    pub fn new(secs: i64, nanos: u32) -> Option<Timestamp> {
        (nanos <= 999_999_999).then_some(Timestamp { secs, nanos })
    }

    /// `at`, or `None` where it is past what 64 bits of seconds hold.
    pub fn from_system_time(at: SystemTime) -> Option<Timestamp> {
        parso_format::time::to_unix(at).and_then(|(secs, nanos)| Timestamp::new(secs, nanos))
    }

    /// The moment, or `None` where `SystemTime` does not reach it.
    pub fn to_system_time(&self) -> Option<SystemTime> {
        parso_format::time::from_unix(self.secs, self.nanos)
    }

    /// Its data, in the narrowest width that holds it.
    pub fn to_data(&self) -> Vec<u8> {
        match (self.secs, self.nanos) {
            (0..=0xFFFF_FFFF, 0) => (self.secs as u32).to_be_bytes().to_vec(),
            (0..=0x3_FFFF_FFFF, n) => (u64::from(n) << 34 | self.secs as u64).to_be_bytes().to_vec(),
            (s, n) => [n.to_be_bytes().as_slice(), &s.to_be_bytes()].concat(),
        }
    }

    /// The moment the data of a timestamp says, or `None` where it is of
    /// another length or its nanoseconds are past a second's.
    pub fn from_data(data: &[u8]) -> Option<Timestamp> {
        match data.len() {
            4 => Timestamp::new(i64::from(u32::from_be_bytes(data.try_into().ok()?)), 0),
            8 => {
                let both = u64::from_be_bytes(data.try_into().ok()?);
                Timestamp::new((both & 0x3_FFFF_FFFF) as i64, (both >> 34) as u32)
            }
            12 => Timestamp::new(
                i64::from_be_bytes(data[4..].try_into().ok()?),
                u32::from_be_bytes(data[..4].try_into().ok()?),
            ),
            _ => None,
        }
    }
}

impl<'i> Read<'i, Msgpack> for Timestamp {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (at, kind, data) = next_ext(cur, "a timestamp")?;
        if kind != Timestamp::KIND {
            return Err(Error::mismatch(at, "a timestamp, an extension of type -1", format!("an extension of type {kind}")));
        }
        Timestamp::from_data(data).ok_or_else(|| {
            Error::syntax(at, "a timestamp of 4, 8 or 12 bytes, its nanoseconds under a second's", "one that is not")
        })
    }
}

impl Write<Msgpack> for Timestamp {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::ext(out, Timestamp::KIND, &self.to_data())
    }
}

/// A `SystemTime` is the timestamp extension.
impl<'i> Read<'i, Msgpack> for SystemTime {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        Timestamp::read(cur)?
            .to_system_time()
            .ok_or_else(|| Error::mismatch(at, "a timestamp `SystemTime` reaches", "one past it"))
    }
}

impl Write<Msgpack> for SystemTime {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        Timestamp::from_system_time(*self)
            .ok_or_else(|| Error::custom("a time past what 64 bits of seconds hold"))?
            .write(out)
    }
}
