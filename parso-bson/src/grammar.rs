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
            Sub element* Stop End = "sub",
            Arr element* Stop End = "array",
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

/// For a walk that does not lex what it passes over ([`crate::project`]):
/// the element at `at` of `doc`, a document's bytes from its length to
/// its closing zero — its name, the bytes of its value (a document's or
/// an array's whole, length and all), the byte of its type, and where the
/// next element starts. `None` at the document's closing zero, and an
/// error where the bytes are not an element within the document: the
/// lengths and names the lexer above reads, held to its bounds, and no
/// more (a string's zero, a value's bytes are not looked at).
#[allow(clippy::type_complexity)]
pub fn element_at(doc: &[u8], at: usize) -> Result<Option<(u8, &[u8], &[u8], usize)>, usize> {
    let end = doc.len() - 1;
    let kind = *doc.get(at).ok_or(at)?;
    if kind == 0x00 {
        return if at == end { Ok(None) } else { Err(at) };
    }
    let name_end = at + 1 + doc[at + 1..end].iter().position(|&b| b == 0).ok_or(at)?;
    let v = name_end + 1;
    let len32 = |from: usize| -> Result<usize, usize> {
        let bytes = doc.get(from..from + 4).ok_or(at)?;
        usize::try_from(i32::from_le_bytes(bytes.try_into().expect("four"))).map_err(|_| at)
    };
    let len = match kind {
        0x06 | 0x0A | 0x7F | 0xFF => 0,
        0x08 => 1,
        0x10 => 4,
        0x01 | 0x09 | 0x11 | 0x12 => 8,
        0x07 => 12,
        0x13 => 16,
        0x02 | 0x0D | 0x0E => 4 + len32(v)?.max(1),
        0x03 | 0x04 | 0x0F => len32(v)?.max(5),
        0x05 => 5 + len32(v)?,
        0x0C => 4 + len32(v)? + 12,
        0x0B => {
            let first = doc[v..end].iter().position(|&b| b == 0).ok_or(at)?;
            let second = doc[v + first + 1..end].iter().position(|&b| b == 0).ok_or(at)?;
            first + second + 2
        }
        _ => return Err(at),
    };
    let next = v.checked_add(len).filter(|&n| n <= end).ok_or(at)?;
    Ok(Some((kind, &doc[at + 1..name_end], &doc[v..next], next)))
}

/// The byte of a document's type, and of an array's, as [`element_at`]
/// gives them.
pub const DOCUMENT: u8 = 0x03;
pub const ARRAY: u8 = 0x04;

/// A document's bytes, `elements` between its length and its zero.
pub fn wrap(out: &mut Vec<u8>, elements: impl FnOnce(&mut Vec<u8>) -> Result<(), crate::Error>) -> Result<(), crate::Error> {
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    elements(out)?;
    out.push(0);
    let len = i32::try_from(out.len() - at).map_err(|_| crate::Error::custom("a document is longer than its length can say"))?;
    out[at..at + 4].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

/// An element's type and name, before its value.
pub fn head(out: &mut Vec<u8>, kind: u8, name: &[u8]) {
    out.push(kind);
    out.extend_from_slice(name);
    out.push(0);
}

/// The document `bytes` start with, as its length says: its bytes, or
/// `None` where they are not that long or do not end in a zero.
pub fn outer(bytes: &[u8]) -> Option<&[u8]> {
    let len = usize::try_from(i32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    let doc = bytes.get(..len.max(5))?;
    (doc.last() == Some(&0)).then_some(doc)
}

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
    use crate::{Error, Writer};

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
        out.open(0x03, false, len)
    }

    /// An array's opening, for `len` values after it.
    pub fn array(out: &mut Writer, len: usize) -> Result<(), Error> {
        out.open(0x04, true, len)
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
        let len = i32::try_from(4 + 4 + code.len() + 1 + scope.len())
            .map_err(|_| Error::custom("code with its scope is longer than its length can say"))?;
        out.element(0x0F, "code with a scope")?;
        out.push(&len.to_le_bytes());
        counted(out, code.as_bytes())?;
        out.push(scope);
        out.done()
    }
}
