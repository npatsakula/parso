//! [`Value`], any BSON value, and the types of the values that are
//! BSON's own: an id, a date, bytes of a kind, a timestamp, a decimal,
//! a regular expression.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{self, fixed, put};
use crate::read::text;
use crate::{Bson, Error, Read, Reader, Write, Writer};
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};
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
        validate_scope(&scope, parso_format::Limits::COUNTED.depth)?;
        Ok(JavaScriptWithScope { code, scope })
    }

    pub(crate) fn new_with_depth(code: Cow<'i, str>, scope: Cow<'i, [u8]>, max_depth: usize) -> Result<Self, Error> {
        validate_scope(&scope, max_depth)?;
        Ok(JavaScriptWithScope { code, scope })
    }

    pub(crate) fn from_written_scope(code: Cow<'i, str>, scope: Cow<'i, [u8]>) -> Self {
        JavaScriptWithScope { code, scope }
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

/// Validates a BSON scope document iteratively under `max_depth`, ensuring
/// nested `JavaScriptWithScope` payloads and string elements are well-formed.
fn validate_scope(scope: &[u8], max_depth: usize) -> Result<(), Error> {
    let mut pending: Vec<(&[u8], usize)> = vec![(scope, max_depth)];
    while let Some((bytes, limit)) = pending.pop() {
        if limit == 0 {
            return Err(Error::limit(0, "nesting", 0));
        }
        let mut cur = Reader::new(bytes);
        cur.lexer_mut().set_max_depth(limit);
        let mut containers = vec![(cur.begin_document()?, true)];
        while let Some((items, is_doc)) = containers.last_mut() {
            let is_doc = *is_doc;
            if !cur.more(items)? {
                containers.pop();
                continue;
            }
            if is_doc {
                let _name = cur.key_str()?;
            } else {
                let _name = cur.key()?;
            }
            match cur.peek_element() {
                Some(Prod::sub) => containers.push((cur.begin_document()?, true)),
                Some(Prod::array) => containers.push((cur.begin_array()?, false)),
                Some(Prod::scoped) => {
                    let (_, token) = cur.next_element("code with a scope")?;
                    let (code, nested_scope) = grammar::scoped(cur.lexer().body(token))
                        .ok_or_else(|| bad_scoped(token.start(), "the code with a scope as its lengths say"))?;
                    let _ = utf8(code, token)?;
                    let left = cur.lexer().max_depth().saturating_sub(cur.lexer().depth());
                    if left == 0 {
                        return Err(Error::limit(token.start(), "nesting", cur.lexer().max_depth()));
                    }
                    pending.push((nested_scope, left));
                }
                Some(Prod::regex) => {
                    let (_, token) = cur.next_element("a regular expression")?;
                    let (_, rest) = bson_name_and_body(cur.lexer().bytes(token));
                    let at = token.start();
                    let plen = rest.iter().position(|&c| c == 0).expect("pattern ends in NUL by lexer");
                    let pattern = &rest[..plen];
                    let after_p = &rest[plen + 1..];
                    let olen = after_p.iter().position(|&c| c == 0).expect("options end in NUL by lexer");
                    let _ = bson_utf8(pattern, at)?;
                    let _ = bson_utf8(&after_p[..olen], at)?;
                }
                Some(Prod::pointer) => {
                    let (_, token) = cur.next_element("a database pointer")?;
                    let (_, rest) = bson_name_and_body(cur.lexer().bytes(token));
                    let at = token.start();
                    let (ns, _) = grammar::pointer(&rest[4..]).ok_or_else(|| bad_pointer(at))?;
                    let _ = bson_utf8(ns, at)?;
                }
                Some(Prod::string | Prod::code | Prod::symbol) => {
                    let (_, token) = cur.next_element("a string")?;
                    let _ = text(&cur, token)?;
                }
                _ => cur.skip_element()?,
            }
        }
        if !cur.is_done()? {
            return Err(Error::custom("the scope of code with a scope is no document"));
        }
    }
    Ok(())
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        fn take<'i>(v: &mut Value<'i>, stack: &mut Vec<Value<'i>>) {
            match v {
                Value::Document(elems) => {
                    for (_, val) in std::mem::take(elems) {
                        stack.push(val);
                    }
                }
                Value::Array(vals) => stack.extend(std::mem::take(vals)),
                _ => {}
            }
        }
        let mut stack = Vec::new();
        take(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take(&mut v, &mut stack);
        }
    }
}

/// A document: its elements in the order they stand in, a name twice
/// if it is there twice.
pub type Document<'i> = Vec<(Cow<'i, str>, Value<'i>)>;

/// Any value. Text and bytes are borrowed from the input.
#[derive(Clone, Debug, PartialEq)]
#[repr(u64)]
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
        if cur.at_top_document_unfiltered() {
            use crate::grammar::bson::semantics;
            use parso_core::read::Lookahead as _;
            let mut builder = DocBuilder {
                in_array: false,
                depth: cur.lexer().depth() + 1,
                max_depth: cur.lexer().max_depth(),
                validate_scopes: true,
            };
            return match semantics::parse_one(cur.lexer_mut(), &mut builder) {
                Ok(doc) => Ok(Value::Document(doc)),
                Err(semantics::Error::Semantic(e)) => Err(e),
                Err(semantics::Error::Syntax(e)) => {
                    if cur.lexer().kind() == parso_core::source::TK_END && cur.lexer().starved() {
                        return Err(cur.refused("a document"));
                    }
                    Err(e)
                }
            };
        }
        if cur.at_document() {
            return document(cur).map(Value::Document);
        }
        if cur.peek_element() == Some(Prod::array) {
            return Vec::read(cur).map(Value::Array);
        }
        scalar(cur)
    }
}

/// Reads a scope document whose nested `JavaScriptWithScope` payloads were
/// already recursively validated by `JavaScriptWithScope::new`. Still enforces
/// `max_depth` and trailing-byte refusal.
#[cfg(feature = "extjson")]
pub(crate) fn read_validated_scope<'i>(bytes: &'i [u8], max_depth: usize) -> Result<Value<'i>, Error> {
    use crate::grammar::bson::semantics;
    use parso_core::read::Lookahead as _;
    let mut cur = Reader::new(bytes).with_limits(parso_format::Limits::depth(max_depth));
    let mut builder = DocBuilder {
        in_array: false,
        depth: cur.lexer().depth() + 1,
        max_depth: cur.lexer().max_depth(),
        validate_scopes: false,
    };
    let doc = match semantics::parse_one(cur.lexer_mut(), &mut builder) {
        Ok(doc) => doc,
        Err(semantics::Error::Semantic(e)) => return Err(e),
        Err(semantics::Error::Syntax(e)) => {
            if cur.lexer().kind() == parso_core::source::TK_END && cur.lexer().starved() {
                return Err(cur.refused("a document"));
            }
            return Err(e);
        }
    };
    if !cur.is_done()? {
        return Err(Error::custom("the scope of code with a scope is no document"));
    }
    Ok(Value::Document(doc))
}

struct DocBuilder {
    in_array: bool,
    depth: usize,
    max_depth: usize,
    validate_scopes: bool,
}

impl DocBuilder {
    #[inline(always)]
    fn key<'i>(&self, name: &'i [u8], at: usize) -> Result<Cow<'i, str>, Error> {
        if self.in_array {
            Ok(Cow::Borrowed(""))
        } else {
            bson_utf8(name, at).map(Cow::Borrowed)
        }
    }
}

#[cold]
#[inline(never)]
fn bad_utf8(at: usize) -> Error {
    Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8")
}

#[cold]
#[inline(never)]
fn bad_counted_str(at: usize) -> Error {
    Error::syntax(at, "a zero byte after a string, which its length counts", "another byte")
}

#[cold]
#[inline(never)]
fn bad_pointer(at: usize) -> Error {
    Error::syntax(at, "the pointer as its lengths say", "one that is not")
}

#[cold]
#[inline(never)]
fn bad_scoped(at: usize, what: &'static str) -> Error {
    Error::syntax(at, what, "one that is not")
}

#[inline(always)]
fn bson_name_and_body(bytes: &[u8]) -> (&[u8], &[u8]) {
    let after = &bytes[1..];
    let nlen = after.iter().position(|&b| b == 0).expect("name ends in NUL by lexer");
    (&after[..nlen], &after[nlen + 1..])
}

#[inline(always)]
fn bson_utf8(bytes: &[u8], at: usize) -> Result<&str, Error> {
    std::str::from_utf8(bytes).map_err(|e| bad_utf8(at + e.valid_up_to()))
}

#[inline(always)]
fn bson_counted_str(bytes: &[u8], start: usize) -> Result<(&[u8], &str), Error> {
    let (name, rest) = bson_name_and_body(bytes);
    let body = &rest[4..];
    let text = grammar::string(body).ok_or_else(|| bad_counted_str(start))?;
    let s = bson_utf8(text, start + 1 + name.len() + 1 + 4)?;
    Ok((name, s))
}

impl<'i> crate::grammar::bson::semantics::Semantics<'i> for DocBuilder {
    type Error = Error;
    type Document = Document<'i>;
    type Element = (Cow<'i, str>, Value<'i>);
    type EnterSub = (Cow<'i, str>, bool);
    type EnterArray = (Cow<'i, str>, bool);

    #[inline(always)]
    fn document_document(&mut self, _: parso_core::span::Span, _doc: &'i [u8], elems: Vec<(Cow<'i, str>, Value<'i>)>) -> Result<Document<'i>, Error> {
        Ok(elems)
    }

    #[inline(always)]
    fn enter_sub(&mut self, span: parso_core::span::Span, hdr: &'i [u8]) -> Result<(Cow<'i, str>, bool), Error> {
        let key = self.key(grammar::name(hdr), span.start as usize + 1)?;
        let prev = self.in_array;
        self.in_array = false;
        self.depth += 1;
        Ok((key, prev))
    }

    #[inline(always)]
    fn enter_array(&mut self, span: parso_core::span::Span, hdr: &'i [u8]) -> Result<(Cow<'i, str>, bool), Error> {
        let key = self.key(grammar::name(hdr), span.start as usize + 1)?;
        let prev = self.in_array;
        self.in_array = true;
        self.depth += 1;
        Ok((key, prev))
    }

    #[inline(always)]
    fn element_double(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Double(f64::from_le_bytes(fixed(b)))))
    }

    #[inline(always)]
    fn element_string(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, s) = bson_counted_str(b, span.start as usize)?;
        Ok((self.key(name, span.start as usize + 1)?, Value::String(Cow::Borrowed(s))))
    }

    #[inline(always)]
    fn element_sub(&mut self, _: parso_core::span::Span, (key, prev): (Cow<'i, str>, bool), elems: Vec<(Cow<'i, str>, Value<'i>)>) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        self.in_array = prev;
        self.depth -= 1;
        Ok((key, Value::Document(elems)))
    }

    #[inline(always)]
    fn element_array(&mut self, _: parso_core::span::Span, (key, prev): (Cow<'i, str>, bool), elems: Vec<(Cow<'i, str>, Value<'i>)>) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        self.in_array = prev;
        self.depth -= 1;
        let vals = elems.into_iter().map(|(_, v)| v).collect();
        Ok((key, Value::Array(vals)))
    }

    #[inline(always)]
    fn element_binary(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, rest) = bson_name_and_body(b);
        let (subtype, bytes) = grammar::binary(&rest[4..]);
        Ok((self.key(name, span.start as usize + 1)?, Value::Binary(Binary { subtype, bytes: Cow::Borrowed(bytes) })))
    }

    #[inline(always)]
    fn element_undefined(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Undefined))
    }

    #[inline(always)]
    fn element_oid(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::ObjectId(ObjectId(fixed(b)))))
    }

    #[inline(always)]
    fn element_bool(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Boolean(fixed::<1>(b) == [1])))
    }

    #[inline(always)]
    fn element_date(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::DateTime(DateTime(i64::from_le_bytes(fixed(b))))))
    }

    #[inline(always)]
    fn element_null(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Null))
    }

    #[inline(always)]
    fn element_regex(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, rest) = bson_name_and_body(b);
        let at = span.start as usize;
        let plen = rest.iter().position(|&c| c == 0).expect("pattern ends in NUL by lexer");
        let pattern = &rest[..plen];
        let after_p = &rest[plen + 1..];
        let olen = after_p.iter().position(|&c| c == 0).expect("options end in NUL by lexer");
        let options = &after_p[..olen];
        let pattern = Cow::Borrowed(bson_utf8(pattern, at)?);
        let options = Cow::Borrowed(bson_utf8(options, at)?);
        Ok((self.key(name, at + 1)?, Value::Regex(Regex { pattern, options })))
    }

    #[inline(always)]
    fn element_pointer(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, rest) = bson_name_and_body(b);
        let at = span.start as usize;
        let (ns, id) = grammar::pointer(&rest[4..]).ok_or_else(|| bad_pointer(at))?;
        let ns = Cow::Borrowed(bson_utf8(ns, at)?);
        Ok((self.key(name, at + 1)?, Value::DbPointer(ns, ObjectId(id))))
    }

    #[inline(always)]
    fn element_code(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, s) = bson_counted_str(b, span.start as usize)?;
        Ok((self.key(name, span.start as usize + 1)?, Value::JavaScript(Cow::Borrowed(s))))
    }

    #[inline(always)]
    fn element_symbol(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, s) = bson_counted_str(b, span.start as usize)?;
        Ok((self.key(name, span.start as usize + 1)?, Value::Symbol(Cow::Borrowed(s))))
    }

    #[inline(always)]
    fn element_scoped(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let (name, rest) = bson_name_and_body(b);
        let at = span.start as usize;
        let (code, scope) = grammar::scoped(&rest[4..]).ok_or_else(|| bad_scoped(at, "the code with a scope as its lengths say"))?;
        let left = self.max_depth.saturating_sub(self.depth);
        if left == 0 {
            return Err(Error::limit(at, "nesting", self.max_depth));
        }
        let js = if self.validate_scopes {
            JavaScriptWithScope::new_with_depth(Cow::Borrowed(bson_utf8(code, at)?), Cow::Borrowed(scope), left)
                .map_err(|e| if matches!(e.kind(), crate::ErrorKind::Limit { .. }) { e.with_span(at..at) } else { bad_scoped(at, "the scope of the code as its lengths say") })?
        } else {
            JavaScriptWithScope { code: Cow::Borrowed(bson_utf8(code, at)?), scope: Cow::Borrowed(scope) }
        };
        Ok((self.key(name, at + 1)?, Value::JavaScriptWithScope(js)))
    }

    #[inline(always)]
    fn element_int32(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Int32(i32::from_le_bytes(fixed(b)))))
    }

    #[inline(always)]
    fn element_stamp(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        let both = u64::from_le_bytes(fixed(b));
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Timestamp(Timestamp { time: (both >> 32) as u32, increment: both as u32 })))
    }

    #[inline(always)]
    fn element_int64(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Int64(i64::from_le_bytes(fixed(b)))))
    }

    #[inline(always)]
    fn element_decimal(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::Decimal128(Decimal128(fixed(b)))))
    }

    #[inline(always)]
    fn element_max_key(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::MaxKey))
    }

    #[inline(always)]
    fn element_min_key(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<(Cow<'i, str>, Value<'i>), Error> {
        Ok((self.key(grammar::name(b), span.start as usize + 1)?, Value::MinKey))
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
                let left = cur.lexer().max_depth().saturating_sub(cur.lexer().depth());
                if left == 0 {
                    return Err(Error::limit(token.start(), "nesting", cur.lexer().max_depth()));
                }
                Value::JavaScriptWithScope(
                    JavaScriptWithScope::new_with_depth(Cow::Borrowed(utf8(code, token)?), Cow::Borrowed(scope), left)
                        .map_err(|e| if matches!(e.kind(), crate::ErrorKind::Limit { .. }) { e.with_span(token.start()..token.start()) } else { malformed(token, "the scope of the code") })?,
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

/// BSON for serde: the DOM is [`Content`] and back, the kinds BSON
/// alone has refused — they have no serde form — and bytes the generic
/// binary (subtype 0), the subtype they came with not kept.
#[cfg(feature = "serde")]
impl Dynamic for Bson {
    type Value<'i> = Value<'i>;

    fn at(cur: &Reader<'_>) -> usize {
        cur.pos()
    }

    fn content<'i>(mut v: Self::Value<'i>) -> Result<Content<'i>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match &mut v {
            Value::Double(f) => Content::Float(*f),
            Value::String(s) => Content::Text(std::mem::take(s)),
            Value::Document(elements) => {
                let elements = std::mem::take(elements);
                let mut out = Vec::with_capacity(elements.len());
                for (k, v) in elements {
                    out.push((Content::Text(k), of(v)?));
                }
                Content::Map(out)
            }
            Value::Array(items) => Content::Seq(std::mem::take(items).into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Binary(b) => Content::Bytes(std::mem::take(&mut b.bytes)),
            Value::Undefined | Value::Null => Content::Null,
            Value::Boolean(b) => Content::Bool(*b),
            Value::Int32(n) => Content::Int(i128::from(*n)),
            Value::Int64(n) => Content::Int(i128::from(*n)),
            Value::ObjectId(_) => return Err(Error::custom("a BSON object id has no serde form")),
            Value::DateTime(_) => return Err(Error::custom("a BSON date has no serde form")),
            Value::Regex(_) => return Err(Error::custom("a BSON regular expression has no serde form")),
            Value::DbPointer(_, _) => return Err(Error::custom("a BSON pointer has no serde form")),
            Value::JavaScript(_) => return Err(Error::custom("BSON code has no serde form")),
            Value::Symbol(_) => return Err(Error::custom("a BSON symbol has no serde form")),
            Value::JavaScriptWithScope(_) => {
                return Err(Error::custom("BSON code with a scope has no serde form"))
            }
            Value::Timestamp(_) => return Err(Error::custom("a BSON timestamp has no serde form")),
            Value::Decimal128(_) => return Err(Error::custom("a BSON decimal has no serde form")),
            Value::MaxKey => return Err(Error::custom("BSON's max key has no serde form")),
            Value::MinKey => return Err(Error::custom("BSON's min key has no serde form")),
        })
    }

    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error> {
        let of = <Self as Dynamic>::value;
        Ok(match c {
            Content::Null => Value::Null,
            Content::Bool(b) => Value::Boolean(*b),
            // the narrowest integer that holds it, as the format writes one
            Content::Int(n) => match i32::try_from(*n) {
                Ok(n) => Value::Int32(n),
                Err(_) => match i64::try_from(*n) {
                    Ok(n) => Value::Int64(n),
                    Err(_) => return Err(Error::custom(format!("{n} is past what a BSON integer holds"))),
                },
            },
            // widened: BSON has a double alone, as its own `f32` write
            // has
            Content::F32(f) => Value::Double(f64::from(*f)),
            Content::Float(f) => Value::Double(*f),
            Content::Text(s) => Value::String(s.clone()),
            Content::Bytes(b) => Value::Binary(Binary { subtype: 0, bytes: b.clone() }),
            Content::Seq(items) => Value::Array(items.iter().map(of).collect::<Result<_, _>>()?),
            Content::Map(elements) => {
                let mut out = Vec::with_capacity(elements.len());
                for (k, v) in elements {
                    out.push((key(k)?, of(v)?));
                }
                Value::Document(out)
            }
        })
    }
}

/// A document's key: text, or an integer's digits.
#[cfg(feature = "serde")]
fn key(k: &Content<'_>) -> Result<Cow<'static, str>, Error> {
    match k {
        Content::Text(t) => Ok(Cow::Owned(t.to_string())),
        Content::Int(n) => Ok(Cow::Owned(n.to_string())),
        _ => Err(Error::custom("a document key is text, or an integer's digits")),
    }
}
