//! [`Value`], any BSON value, and the types of the values that are
//! BSON's own: an id, a date, bytes of a kind, a timestamp, a decimal,
//! a regular expression.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{self, fixed, put};
use crate::read::text;
use crate::{Bson, Error, Read, Reader, Write, Writer};
use std::borrow::Cow;

/// Twelve bytes that name a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub [u8; 12]);

/// A time: milliseconds since the start of 1970, UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DateTime(pub i64);

/// A database's own timestamp: seconds since 1970, and a count within
/// the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp {
    pub time: u32,
    pub increment: u32,
}

/// A decimal float of 128 bits, as its bytes stand in the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Decimal128(pub [u8; 16]);

/// Bytes, and the byte that says of what kind they are: `0` for any.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Binary<'i> {
    pub subtype: u8,
    pub bytes: Cow<'i, [u8]>,
}

/// A regular expression: its pattern and its options.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Regex<'i> {
    pub pattern: Cow<'i, str>,
    pub options: Cow<'i, str>,
}

/// Code and the scope it runs in, the bytes of one document: the bytes
/// are held to being one by [`JavaScriptWithScope::new`], and read by
/// [`crate::read`] when their values are wanted.
#[derive(Clone, Debug, PartialEq)]
pub struct JavaScriptWithScope<'i> {
    code: Cow<'i, str>,
    scope: Cow<'i, [u8]>,
}

impl<'i> JavaScriptWithScope<'i> {
    /// Code and the bytes of its scope, or `Err` where the bytes are no
    /// document, whole and alone: any other would write bytes no reader
    /// takes back.
    pub fn new(code: Cow<'i, str>, scope: Cow<'i, [u8]>) -> Result<Self, Error> {
        let mut within = Reader::new(&scope);
        if within.skip_value().and_then(|()| within.is_done()) != Ok(true) {
            return Err(Error::custom("the scope of code with a scope is no document"));
        }
        Ok(JavaScriptWithScope { code, scope })
    }

    /// The code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The bytes of the scope, one document's.
    pub fn scope(&self) -> &[u8] {
        &self.scope
    }

    /// The code and the scope's bytes, the value taken apart: the parts
    /// go back together only by [`JavaScriptWithScope::new`].
    pub fn into_parts(self) -> (Cow<'i, str>, Cow<'i, [u8]>) {
        (self.code, self.scope)
    }

    /// The code and the scope with nothing borrowed, to outlive its
    /// input.
    pub fn into_owned(self) -> JavaScriptWithScope<'static> {
        JavaScriptWithScope {
            code: Cow::Owned(self.code.into_owned()),
            scope: Cow::Owned(self.scope.into_owned()),
        }
    }
}

/// A document: its elements in the order they stand in, a name twice
/// if it is there twice.
pub type Document<'i> = Vec<(Cow<'i, str>, Value<'i>)>;

/// Any value. Text and bytes are borrowed from the input.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'i> {
    Double(f64),
    String(Cow<'i, str>),
    Document(Document<'i>),
    Array(Vec<Value<'i>>),
    Binary(Binary<'i>),
    Undefined,
    ObjectId(ObjectId),
    Boolean(bool),
    DateTime(DateTime),
    Null,
    Regex(Regex<'i>),
    /// A collection's name and an id in it.
    DbPointer(Cow<'i, str>, ObjectId),
    JavaScript(Cow<'i, str>),
    Symbol(Cow<'i, str>),
    /// Code and its scope, the bytes of a document, held to being one
    /// by [`JavaScriptWithScope::new`] and read by [`crate::read`]
    /// when its values are wanted.
    JavaScriptWithScope(JavaScriptWithScope<'i>),
    Int32(i32),
    Timestamp(Timestamp),
    Int64(i64),
    Decimal128(Decimal128),
    MaxKey,
    MinKey,
}

/// Text that is a part of a token, an error at the token where it is not UTF-8.
fn utf8(bytes: &[u8], token: crate::Token) -> Result<&str, Error> {
    std::str::from_utf8(bytes).map_err(|_| Error::syntax(token.start(), "UTF-8 text", "bytes that are not UTF-8"))
}

macro_rules! one_element {
    ($(($t:ty, $w:ty, $prod:ident, $what:literal, |$cur:ident, $token:ident| $made:expr, |$this:ident, $out:ident| $put:expr))*) => {$(
        impl<'i> Read<'i, Bson> for $t {
            fn read($cur: &mut Reader<'i>) -> Result<Self, Error> {
                match $cur.next_element($what)? {
                    (Prod::$prod, $token) => $made,
                    (_, token) => Err($cur.mismatch(token, $what)),
                }
            }
        }

        impl Write<Bson> for $w {
            fn write(&self, $out: &mut Writer) -> Result<(), Error> {
                let $this = self;
                $put
            }
        }
    )*};
}
one_element! {
    (ObjectId, ObjectId, oid, "an object id",
        |cur, token| Ok(ObjectId(fixed(cur.lexer().bytes(token)))),
        |this, out| put::object_id(out, &this.0))
    (DateTime, DateTime, date, "a date",
        |cur, token| Ok(DateTime(i64::from_le_bytes(fixed(cur.lexer().bytes(token))))),
        |this, out| put::date(out, this.0))
    (Timestamp, Timestamp, stamp, "a timestamp",
        |cur, token| {
            let both = u64::from_le_bytes(fixed(cur.lexer().bytes(token)));
            Ok(Timestamp { time: (both >> 32) as u32, increment: both as u32 })
        },
        |this, out| put::stamp(out, u64::from(this.time) << 32 | u64::from(this.increment)))
    (Decimal128, Decimal128, decimal, "a decimal",
        |cur, token| Ok(Decimal128(fixed(cur.lexer().bytes(token)))),
        |this, out| put::decimal(out, &this.0))
    (Binary<'i>, Binary<'_>, binary, "bytes",
        |cur, token| {
            let (subtype, bytes) = grammar::binary(cur.lexer().body(token));
            Ok(Binary { subtype, bytes: Cow::Borrowed(bytes) })
        },
        |this, out| put::binary(out, this.subtype, &this.bytes))
    (Regex<'i>, Regex<'_>, regex, "a regular expression",
        |cur, token| {
            let (pattern, options) = grammar::regex(cur.lexer().bytes(token));
            Ok(Regex { pattern: Cow::Borrowed(utf8(pattern, token)?), options: Cow::Borrowed(utf8(options, token)?) })
        },
        |this, out| put::regex(out, &this.pattern, &this.options))
}

/// A moment as a date, to the millisecond: a finer one is written with
/// what is past the millisecond dropped, toward 1970.
impl<'i> Read<'i, Bson> for std::time::SystemTime {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let parso_format::Spanned { value, span } = parso_format::Spanned::<DateTime>::read(cur)?;
        value.to_system_time().ok_or_else(|| Error::custom(format!("{value} is past what a `SystemTime` holds")).with_span(span))
    }
}

impl Write<Bson> for std::time::SystemTime {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        DateTime::from_system_time(*self).write(out)
    }
}

impl<'i> Read<'i, Bson> for Value<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.at_document() {
            return document(cur).map(Value::Document);
        }
        if cur.peek_element() == Some(Prod::array) {
            return Vec::read(cur).map(Value::Array);
        }
        scalar(cur)
    }
}

/// A value that is neither a document nor an array: apart from the read
/// that recurses, whose frame is then a few words in a debug build and
/// not every arm's here; in an optimized build where it was.
#[cfg_attr(not(debug_assertions), inline(always))]
fn scalar<'i>(cur: &mut Reader<'i>) -> Result<Value<'i>, Error> {
    {
        let malformed = |token: crate::Token, what: &str| Error::syntax(token.start(), format!("{what} as its lengths say"), "one that is not");
        let (prod, token) = cur.next_element("a value")?;
        let bytes = cur.lexer().bytes(token);
        Ok(match prod {
            Prod::double => Value::Double(f64::from_le_bytes(fixed(bytes))),
            Prod::string => Value::String(Cow::Borrowed(text(cur, token)?)),
            Prod::code => Value::JavaScript(Cow::Borrowed(text(cur, token)?)),
            Prod::symbol => Value::Symbol(Cow::Borrowed(text(cur, token)?)),
            Prod::binary => {
                let (subtype, bytes) = grammar::binary(cur.lexer().body(token));
                Value::Binary(Binary { subtype, bytes: Cow::Borrowed(bytes) })
            }
            Prod::undefined => Value::Undefined,
            Prod::oid => Value::ObjectId(ObjectId(fixed(bytes))),
            Prod::bool => Value::Boolean(fixed::<1>(bytes) == [1]),
            Prod::date => Value::DateTime(DateTime(i64::from_le_bytes(fixed(bytes)))),
            Prod::null => Value::Null,
            Prod::regex => {
                let (pattern, options) = grammar::regex(bytes);
                Value::Regex(Regex { pattern: Cow::Borrowed(utf8(pattern, token)?), options: Cow::Borrowed(utf8(options, token)?) })
            }
            Prod::pointer => {
                let (namespace, id) =
                    grammar::pointer(cur.lexer().body(token)).ok_or_else(|| malformed(token, "the pointer"))?;
                Value::DbPointer(Cow::Borrowed(utf8(namespace, token)?), ObjectId(id))
            }
            Prod::scoped => {
                let (code, scope) =
                    grammar::scoped(cur.lexer().body(token)).ok_or_else(|| malformed(token, "the code with a scope"))?;
                // One document by the grammar, its values not read.
                Value::JavaScriptWithScope(
                    JavaScriptWithScope::new(Cow::Borrowed(utf8(code, token)?), Cow::Borrowed(scope))
                        .map_err(|_| malformed(token, "the scope of the code"))?,
                )
            }
            Prod::stamp => {
                let both = u64::from_le_bytes(fixed(bytes));
                Value::Timestamp(Timestamp { time: (both >> 32) as u32, increment: both as u32 })
            }
            Prod::decimal => Value::Decimal128(Decimal128(fixed(bytes))),
            Prod::max_key => Value::MaxKey,
            Prod::min_key => Value::MinKey,
            Prod::int32 => Value::Int32(i32::from_le_bytes(fixed(bytes))),
            Prod::int64 => Value::Int64(i64::from_le_bytes(fixed(bytes))),
            // A document and an array are read above, and the rest are
            // no element's.
            _ => unreachable!("no element that is one value"),
        })
    }
}

/// A document's elements, each a name and a value.
fn document<'i>(cur: &mut Reader<'i>) -> Result<Document<'i>, Error> {
    let mut items = cur.begin_document()?;
    let mut out = Vec::new();
    while cur.more(&mut items)? {
        let name = cur.key_str()?;
        out.push((Cow::Borrowed(name), Value::read(cur)?));
    }
    Ok(out)
}

impl Write<Bson> for Value<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Value::Double(value) => put::double(out, *value),
            Value::String(text) => put::str(out, text),
            Value::Document(elements) => {
                put::map(out, elements.len())?;
                elements.iter().try_for_each(|(name, value)| {
                    put::str(out, name)?;
                    value.write(out)
                })
            }
            Value::Array(values) => values.write(out),
            Value::Binary(binary) => binary.write(out),
            Value::Undefined => put::undefined(out),
            Value::ObjectId(id) => id.write(out),
            Value::Boolean(value) => put::bool(out, *value),
            Value::DateTime(time) => time.write(out),
            Value::Null => put::null(out),
            Value::Regex(regex) => regex.write(out),
            Value::DbPointer(namespace, id) => put::pointer(out, namespace, &id.0),
            Value::JavaScript(code) => put::code(out, code),
            Value::Symbol(text) => put::symbol(out, text),
            Value::JavaScriptWithScope(scoped) => put::scoped(out, scoped.code(), scoped.scope()),
            Value::Int32(n) => put::int32(out, *n),
            Value::Timestamp(stamp) => stamp.write(out),
            Value::Int64(n) => put::int64(out, *n),
            Value::Decimal128(decimal) => decimal.write(out),
            Value::MaxKey => put::max_key(out),
            Value::MinKey => put::min_key(out),
        }
    }
}
