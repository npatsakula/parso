//! BSON's definition: the tokens and the rules, one macro call.
//!
//! A document is a length in four bytes, little-endian, that counts
//! itself; then its elements; then a zero byte. An element is a byte
//! that says its type, its name up to a zero byte, and its value, and
//! is one token here: the type, the name and a value of a fixed width,
//! or the type, the name and the length of what follows. A document or
//! an array in an element is that and then elements of its own, for as
//! many bytes as its length says, which the lexer follows, closing it
//! with [`bson::token::Token::End`]; so the rules are ordinary ones.
//!
//! The outermost document's length is under no type and no name, four
//! bytes of anything: it is the lexer's top token, which stands outside
//! every container where the elements stand inside one.
//!
//! Every byte of the format is in this file and nowhere else: the
//! readers go by the kinds and productions the macro makes of these
//! lines, and [`put`] is the bytes written, held to the lexer by its
//! tests.

parso_macros::parser! {
    pub bytes bson {
        // An element's name: any bytes but zero, then zero.
        let name = [^0x00]* 0x00;

        top Doc   = extent(u32le - 4);
        // A value of a fixed width is a count of bytes and not bytes of
        // the header, which the lexer would walk one at a time.
        Double    = 0x01 name bytes(8);
        // The length counts the string's closing zero.
        Str       = 0x02 name bytes(u32le);
        Sub       = 0x03 name extent(u32le - 4);
        Arr       = 0x04 name extent(u32le - 4);
        // The length is of the bytes; a byte of their kind stands before them.
        Bin       = 0x05 name bytes(u32le + 1);
        Undefined = 0x06 name;
        Oid       = 0x07 name bytes(12);
        Bool      = 0x08 name [0x00 0x01];
        Date      = 0x09 name bytes(8);
        Null      = 0x0A name;
        // A pattern and its options, each to a zero byte.
        Regex     = 0x0B name name name;
        // A string and twelve bytes of an id.
        Pointer   = 0x0C name bytes(u32le + 12);
        Code      = 0x0D name bytes(u32le);
        Symbol    = 0x0E name bytes(u32le);
        // Code and a document of its scope, under one length that counts itself.
        Scoped    = 0x0F name bytes(u32le - 4);
        Int32     = 0x10 name bytes(4);
        Stamp     = 0x11 name bytes(8);
        Int64     = 0x12 name bytes(8);
        Decimal   = 0x13 name bytes(16);
        MaxKey    = 0x7F name;
        MinKey    = 0xFF name;
        Stop      = 0x00;
        end End;

        start document;
        skip element;
        choose element;
        semantics;

        // What an error calls each token by.
        label Doc = "a document";
        label Double = "a float";
        label Str = "a string";
        label Sub = "a document";
        label Arr = "an array";
        label Bin = "bytes";
        label Undefined = "undefined";
        label Oid = "an object id";
        label Bool = "a boolean";
        label Date = "a date";
        label Null = "null";
        label Regex = "a regular expression";
        label Pointer = "a pointer";
        label Code = "code";
        label Symbol = "a symbol";
        label Scoped = "code with a scope";
        label Int32 = "an integer";
        label Stamp = "a timestamp";
        label Int64 = "an integer";
        label Decimal = "a decimal";
        label MaxKey = "the greatest key";
        label MinKey = "the least key";
        label Stop = "the end of a document";
        label End = "the end of a document's bytes";
        label element = "an element";

        rule document {
            Doc element* Stop End = "document",
        }
        rule element {
            Double                = "double",
            Str                   = "string",
            Sub @enter_sub element* Stop End = "sub",
            Arr @enter_array element* Stop End = "array",
            Bin                   = "binary",
            Undefined             = "undefined",
            Oid                   = "oid",
            Bool                  = "bool",
            Date                  = "date",
            Null                  = "null",
            Regex                 = "regex",
            Pointer               = "pointer",
            Code                  = "code",
            Symbol                = "symbol",
            Scoped                = "scoped",
            Int32                 = "int32",
            Stamp                 = "stamp",
            Int64                 = "int64",
            Decimal               = "decimal",
            MaxKey                = "max_key",
            MinKey                = "min_key",
        }
    }
}

/// How many bytes a document or an array ends with after its last
/// element, its zero: where a reader that passes over the rest of one
/// stops short of its end, the `Stop` there lexed.
pub const CLOSING: usize = 1;

/// An element's name: its bytes after the one of its type, up to the zero.
#[inline]
pub fn name(element: &[u8]) -> &[u8] {
    let after = &element[1..];
    let len = after.iter().position(|&b| b == 0).expect("a name ends in a zero byte by the lexer");
    &after[..len]
}

/// The `N` bytes an element of a fixed width ends with: its value.
#[inline]
pub fn fixed<const N: usize>(element: &[u8]) -> [u8; N] {
    element[element.len() - N..].try_into().expect("an element of this width by the lexer")
}

/// A string's bytes, from the bytes its length counts: all but the
/// zero that closes them. `None` where the length is nothing or the
/// last byte is not zero.
#[inline]
pub fn string(counted: &[u8]) -> Option<&[u8]> {
    match counted {
        [text @ .., 0] => Some(text),
        _ => None,
    }
}

/// What a `Bin` element counted: the byte of its kind, and the bytes.
#[inline]
pub fn binary(counted: &[u8]) -> (u8, &[u8]) {
    (counted[0], &counted[1..])
}

/// A `Regex` element's pattern and options, each without its zero.
pub fn regex(element: &[u8]) -> (&[u8], &[u8]) {
    let mut parts = element[1..].split(|&b| b == 0).skip(1);
    let mut part = || parts.next().expect("three zero bytes by the lexer");
    (part(), part())
}

/// What a `Pointer` element counted: a string with its zero, and the
/// twelve bytes of an id.
pub fn pointer(counted: &[u8]) -> Option<(&[u8], [u8; 12])> {
    let (text, id) = counted.split_at(counted.len() - 12);
    Some((string(text)?, id.try_into().expect("twelve bytes")))
}

/// What a `Scoped` element counted: a string under a length of its
/// own, the code, and the bytes of a document, its scope.
pub fn scoped(counted: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, after) = counted.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
    let (code, scope) = after.split_at_checked(len)?;
    Some((string(code)?, scope))
}

/// The format, written: each function puts out what the lexer above
/// reads back as the token it is named for. A value in a document is
/// written after its name, [`str`] where a name is owed, and in an
/// array under its place's number; the [`Writer`](crate::Writer) knows
/// which, and writes the lengths when it knows them.
pub mod put {
    use crate::{Container, Error, Writer};

    /// A value of a fixed width, or of none.
    fn fixed(out: &mut Writer, kind: u8, what: &'static str, value: &[u8]) -> Result<(), Error> {
        out.element(kind, what)?;
        out.push(value);
        out.done()
    }

    /// A string under its length, which counts the zero that closes it.
    fn counted(out: &mut Writer, text: &[u8]) -> Result<(), Error> {
        let len = i32::try_from(text.len() + 1).map_err(|_| Error::custom("a string is longer than its length can say"))?;
        out.push(&len.to_le_bytes());
        out.push(text);
        out.push(&[0]);
        Ok(())
    }

    /// A document's opening, for `len` names and their values after it.
    pub fn map(out: &mut Writer, len: usize) -> Result<(), Error> {
        out.open(Container::Document, len)
    }

    /// An array's opening, for `len` values after it.
    pub fn array(out: &mut Writer, len: usize) -> Result<(), Error> {
        out.open(Container::Array, len)
    }

    /// A name where a document is owed one, a string anywhere else.
    pub fn str(out: &mut Writer, text: &str) -> Result<(), Error> {
        if out.name(text)? {
            return Ok(());
        }
        out.element(0x02, "a string")?;
        counted(out, text.as_bytes())?;
        out.done()
    }

    pub fn double(out: &mut Writer, value: f64) -> Result<(), Error> {
        fixed(out, 0x01, "a float", &value.to_le_bytes())
    }

    pub fn int32(out: &mut Writer, value: i32) -> Result<(), Error> {
        fixed(out, 0x10, "an integer", &value.to_le_bytes())
    }

    pub fn int64(out: &mut Writer, value: i64) -> Result<(), Error> {
        fixed(out, 0x12, "an integer", &value.to_le_bytes())
    }

    pub fn bool(out: &mut Writer, value: bool) -> Result<(), Error> {
        fixed(out, 0x08, "a boolean", &[u8::from(value)])
    }

    pub fn null(out: &mut Writer) -> Result<(), Error> {
        fixed(out, 0x0A, "null", &[])
    }

    pub fn undefined(out: &mut Writer) -> Result<(), Error> {
        fixed(out, 0x06, "undefined", &[])
    }

    pub fn max_key(out: &mut Writer) -> Result<(), Error> {
        fixed(out, 0x7F, "the greatest key", &[])
    }

    pub fn min_key(out: &mut Writer) -> Result<(), Error> {
        fixed(out, 0xFF, "the least key", &[])
    }

    pub fn object_id(out: &mut Writer, id: &[u8; 12]) -> Result<(), Error> {
        fixed(out, 0x07, "an object id", id)
    }

    /// A time in milliseconds since 1970.
    pub fn date(out: &mut Writer, millis: i64) -> Result<(), Error> {
        fixed(out, 0x09, "a date", &millis.to_le_bytes())
    }

    /// A timestamp: seconds in its high half, a count in its low.
    pub fn stamp(out: &mut Writer, value: u64) -> Result<(), Error> {
        fixed(out, 0x11, "a timestamp", &value.to_le_bytes())
    }

    pub fn decimal(out: &mut Writer, bits: &[u8; 16]) -> Result<(), Error> {
        fixed(out, 0x13, "a decimal", bits)
    }

    /// Bytes, and the byte that says of what kind they are.
    pub fn binary(out: &mut Writer, subtype: u8, bytes: &[u8]) -> Result<(), Error> {
        let len = i32::try_from(bytes.len()).map_err(|_| Error::custom("bytes are longer than their length can say"))?;
        out.element(0x05, "bytes")?;
        out.push(&len.to_le_bytes());
        out.push(&[subtype]);
        out.push(bytes);
        out.done()
    }

    /// A pattern and its options, neither with a zero byte in it.
    pub fn regex(out: &mut Writer, pattern: &str, options: &str) -> Result<(), Error> {
        if pattern.contains('\0') || options.contains('\0') {
            return Err(Error::custom("a regular expression can't hold a zero byte: it ends at one"));
        }
        out.element(0x0B, "a regular expression")?;
        out.push(pattern.as_bytes());
        out.push(&[0]);
        out.push(options.as_bytes());
        out.push(&[0]);
        out.done()
    }

    pub fn code(out: &mut Writer, text: &str) -> Result<(), Error> {
        out.element(0x0D, "code")?;
        counted(out, text.as_bytes())?;
        out.done()
    }

    pub fn symbol(out: &mut Writer, text: &str) -> Result<(), Error> {
        out.element(0x0E, "a symbol")?;
        counted(out, text.as_bytes())?;
        out.done()
    }

    pub fn pointer(out: &mut Writer, namespace: &str, id: &[u8; 12]) -> Result<(), Error> {
        out.element(0x0C, "a pointer")?;
        counted(out, namespace.as_bytes())?;
        out.push(id);
        out.done()
    }

    /// Code and its scope, the bytes of a document, under one length
    /// that counts itself.
    pub fn scoped(out: &mut Writer, code: &str, scope: &[u8]) -> Result<(), Error> {
        let total = 4usize
            .checked_add(4)
            .and_then(|n| n.checked_add(code.len()))
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_add(scope.len()))
            .ok_or_else(|| Error::custom("code with its scope is longer than its length can say"))?;
        let len = i32::try_from(total)
            .map_err(|_| Error::custom("code with its scope is longer than its length can say"))?;
        out.element(0x0F, "code with a scope")?;
        out.push(&len.to_le_bytes());
        counted(out, code.as_bytes())?;
        out.push(scope);
        out.done()
    }
}
