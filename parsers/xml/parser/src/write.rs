//! Writing XML: [`Writer`], which escapes what it is given, and
//! [`WriteXml`], what `#[derive(WriteXml)]` implements, the twin of
//! [`ReadXml`](crate::ReadXml): what one writes the other reads back.
//!
//! ```
//! use parso_xml::{ReadXml, WriteXml};
//!
//! #[derive(ReadXml, WriteXml, Debug, PartialEq)]
//! struct Book {
//!     #[xml(attr)]
//!     id: u64,
//!     title: String,
//!     tags: Vec<String>,
//!     note: Option<String>,
//! }
//!
//! let book = Book { id: 7, title: "Dune & sons <1>".into(), tags: vec!["sf".into(), "a\"b".into()], note: None };
//! let text = parso_xml::write(&book, "book")?;
//! assert_eq!(text, "<book id=\"7\"><title>Dune &amp; sons &lt;1&gt;</title><tags>sf</tags><tags>a\"b</tags></book>");
//! assert_eq!(parso_xml::read::<Book>(&text, "book")?, book);
//! # Ok::<(), parso_xml::Error>(())
//! ```
//!
//! A struct is an element of its place's name: its `#[xml(attr)]` fields
//! the attributes, in their order, an `Option` one left out where it is
//! `None`; its `#[xml(text)]` field its text; each other field a child
//! element of the field's name, a `Vec` one a child each, an `Option`
//! one none where it is `None`. An enum is the element of its variant's
//! name. An element with nothing in it is written `<a/>`.
//!
//! What is escaped: in text `&`, `<` and `>`, and a carriage return as
//! `&#13;`, which a reader would otherwise make a line feed; in an
//! attribute also `"`, and a tab, a line feed and a carriage return as
//! references, which a reader would otherwise make spaces. Text that is
//! only whitespace is written as references, which a typed reader keeps. [`Cdata`](crate::Cdata) is written as a
//! CDATA section, a `]]>` in it split across two. A character XML 1.0 has
//! no place for (a control character other than a tab, a line feed and a
//! carriage return, U+FFFE, U+FFFF) is an error, as a name that is no
//! name is.

use crate::{Any, Cdata, Error};
use parso_format::TextAdapter;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::Arc;

/// What an XML document is written into: the text so far, and whether a
/// start tag is still open for attributes. The name of each element
/// open it holds as a range of that text, and [`Writer::end`] closes by
/// it: a close that names another element, or none, is unrepresentable.
#[derive(Default, Debug)]
pub struct Writer {
    out: String,
    /// A start tag written up to its attributes, its `>` or `/>` still to come.
    open: bool,
    /// The name of each element open, innermost last, as its range in
    /// `out`: what [`Writer::end`] closes the element with.
    names: Vec<(u32, u32)>,
    /// The names the start tag being written has taken as attributes,
    /// as their ranges in `out`: a name twice on one element is no XML.
    attrs: Vec<(u32, u32)>,
    /// The default namespace of each element open, innermost last, and
    /// of the one whose start tag is being written: one text for an
    /// element and those in it, made where it is declared.
    defaults: Vec<Option<Arc<str>>>,
    pending_default: Option<Option<Arc<str>>>,
    /// The namespace the next element started is in, said before it.
    next_ns: Option<&'static str>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    /// The text written so far.
    pub fn as_str(&self) -> &str {
        &self.out
    }

    pub fn into_string(self) -> String {
        self.out
    }

    /// `<tag`, its attributes to come: the element is written `<tag/>` if
    /// [`Writer::end`] comes before any content.
    pub fn start(&mut self, tag: &str) -> Result<(), Error> {
        // Each element open but this one, as deep as the reader reads,
        // said before anything of it is written: a caller that catches
        // the refusal finds the writer as it was.
        if self.defaults.len() + usize::from(self.open) >= crate::Limits::DEFAULT.depth {
            return Err(parso_format::nest::too_deep(crate::Limits::DEFAULT.depth));
        }
        name(tag)?;
        self.content();
        let saved_out = self.out.len();
        let saved_names = self.names.len();
        self.out.push('<');
        let from = self.out.len() as u32;
        self.out.push_str(tag);
        self.names.push((from, self.out.len() as u32));
        self.open = true;
        self.pending_default = None;
        if let Some(uri) = self.next_ns.take()
            && let Err(e) = self.namespace(uri)
        {
            self.out.truncate(saved_out);
            self.names.truncate(saved_names);
            self.open = false;
            return Err(e);
        }
        Ok(())
    }

    /// The next element [`Writer::start`] starts is in the namespace `uri`,
    /// as [`Writer::namespace`] says it: what a type of `#[xml(ns = "…")]`
    /// writes before its start tag, and an enum of one before its
    /// variant's, whose own type may say another.
    pub fn next_in(&mut self, uri: &'static str) {
        self.next_ns = Some(uri);
    }

    /// Clears a pending namespace if the element wrote nothing (e.g. an empty `Option` or `Vec`).
    #[doc(hidden)]
    pub fn clear_next_in(&mut self) {
        self.next_ns = None;
    }

    /// The element just started is in the namespace `uri`: unprefixed, as
    /// its default namespace, declared where the element it is in has
    /// another.
    pub fn namespace(&mut self, uri: &str) -> Result<(), Error> {
        let inherited = self.defaults.last().cloned().flatten();
        let uri = match inherited {
            Some(same) if *same == *uri => same,
            _ => {
                self.attr("xmlns", uri)?;
                Arc::from(uri)
            }
        };
        self.pending_default = Some(Some(uri));
        Ok(())
    }

    /// An attribute of the element just started, its value escaped: a
    /// name the element has taken already is refused, a name twice on
    /// one element being no XML.
    pub fn attr(&mut self, name_: &str, value: &str) -> Result<(), Error> {
        if !self.open {
            return Err(Error::custom(format!("the attribute `{name_}` is written where no start tag is open")));
        }
        name(name_)?;
        // Said before anything of it is written: a caller that catches
        // the refusal finds the writer as it was.
        if self.attrs.iter().any(|&(from, to)| &self.out[from as usize..to as usize] == name_) {
            return Err(Error::custom(format!("the attribute `{name_}` is written twice on the element")));
        }
        let saved_out = self.out.len();
        let saved_attrs = self.attrs.len();
        self.out.push(' ');
        let from = self.out.len() as u32;
        self.out.push_str(name_);
        self.attrs.push((from, self.out.len() as u32));
        self.out.push_str("=\"");
        if let Err(e) = escape(&mut self.out, value, true) {
            self.out.truncate(saved_out);
            self.attrs.truncate(saved_attrs);
            return Err(e);
        }
        self.out.push('"');
        Ok(())
    }

    /// Text in the open element, escaped.
    pub fn text(&mut self, text: &str) -> Result<(), Error> {
        if text.is_empty() {
            return Ok(());
        }
        self.content();
        match crate::typed::is_blank(text) {
            // A run of whitespace alone a typed reader passes over; a
            // reference it keeps.
            true => {
                for c in text.chars() {
                    write!(self.out, "&#{};", c as u32).expect("a String takes it");
                }
                Ok(())
            }
            false => {
                let saved_out = self.out.len();
                if let Err(e) = escape(&mut self.out, text, false) {
                    self.out.truncate(saved_out);
                    return Err(e);
                }
                Ok(())
            }
        }
    }

    /// A CDATA section in the open element: `text` as it is, a `]]>` in
    /// it split between two sections.
    pub fn cdata(&mut self, text: &str) -> Result<(), Error> {
        allowed(text)?;
        self.content();
        self.out.push_str("<![CDATA[");
        self.out.push_str(&text.replace("]]>", "]]]]><![CDATA[>"));
        self.out.push_str("]]>");
        Ok(())
    }

    /// A comment; `--` has no place in one, nor a `-` at its end.
    pub fn comment(&mut self, text: &str) -> Result<(), Error> {
        allowed(text)?;
        if text.contains("--") || text.ends_with('-') {
            return Err(Error::custom("a comment can't hold `--` or end in `-`"));
        }
        self.content();
        self.out.push_str("<!--");
        self.out.push_str(text);
        self.out.push_str("-->");
        Ok(())
    }

    /// The end of the innermost element [`Writer::start`] started: `/>`
    /// where nothing was written in it since its start, `</name>` else,
    /// the name the writer's own stack holds for the element — there is
    /// no tag to name, so a mismatched or forgotten close is
    /// unrepresentable.
    pub fn end(&mut self) -> Result<(), Error> {
        let (from, to) = self
            .names
            .pop()
            .ok_or_else(|| Error::custom("an element is ended where none is open"))?;
        match std::mem::take(&mut self.open) {
            true => self.out.push_str("/>"),
            false => {
                self.defaults.pop();
                self.out.push_str("</");
                // The name again, from where `start` wrote it: the
                // ranges are into `out` itself, so it is copied a char
                // at a time, `out` borrowed for but the one.
                let mut at = from as usize;
                while at < to as usize {
                    let c = self.out[at..].chars().next().expect("the range is of a name written");
                    self.out.push(c);
                    at += c.len_utf8();
                }
                self.out.push('>');
            }
        }
        Ok(())
    }

    /// An element of `tag` with `text` in it and nothing else.
    pub fn text_element(&mut self, tag: &str, text: &str) -> Result<(), Error> {
        self.start(tag)?;
        self.text(text)?;
        self.end()
    }

    /// Content is to be written: the open start tag is closed first.
    fn content(&mut self) {
        self.attrs.clear();
        if std::mem::take(&mut self.open) {
            self.out.push('>');
            let inherited = self.defaults.last().cloned().flatten();
            let default = self.pending_default.take().unwrap_or(inherited);
            self.defaults.push(default);
        }
    }
}

/// `name` as an element or an attribute is named: not empty, and nothing
/// in it that ends a name or begins markup.
fn name(name: &str) -> Result<(), Error> {
    let bad = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '&' | '"' | '\'' | '=' | '/' | '?' | '!') || c.is_control();
    match name.is_empty() || name.contains(bad) || name.starts_with(['-', '.', ':']) || name.starts_with(|c: char| c.is_ascii_digit()) {
        true => Err(Error::custom(format!("`{name}` is no XML name"))),
        false => Ok(()),
    }
}

/// A character XML 1.0 has no place for, in any escaping.
fn forbidden(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

fn allowed(text: &str) -> Result<(), Error> {
    match text.chars().find(|&c| forbidden(c)) {
        Some(c) => Err(Error::custom(format!("XML 1.0 has no place for the character U+{:04X}", c as u32))),
        None => Ok(()),
    }
}

/// `text` into `out` with what can't stand as it is escaped: in an
/// attribute's value or in text.
fn escape(out: &mut String, text: &str, attribute: bool) -> Result<(), Error> {
    let mut from = 0;
    for (at, c) in text.char_indices() {
        let with = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '\r' => "&#13;",
            '"' if attribute => "&quot;",
            '\t' if attribute => "&#9;",
            '\n' if attribute => "&#10;",
            c if forbidden(c) => return allowed(&text[at..]),
            _ => continue,
        };
        out.push_str(&text[from..at]);
        out.push_str(with);
        from = at + c.len_utf8();
    }
    out.push_str(&text[from..]);
    Ok(())
}

// ---------------------------------------------------------------------
// The traits.

/// A value written as an attribute's value or as text, the twin of
/// [`HeadValue`](crate::HeadValue): what it writes, that reads.
pub trait WriteValue {
    fn value_text(&self) -> Cow<'_, str>;
}

/// The text the adapter `A` shows a `T` as: what an `as = A` field
/// writes — an attribute's value, the element's text, a child's — the
/// same `A` the field is read through. For the derive; not an API.
pub fn shown<A: TextAdapter<T>, T>(v: &T) -> String {
    A::show(v).to_string()
}

macro_rules! write_value_display {
    ($($t:ty),*) => {$(
        impl WriteValue for $t {
            fn value_text(&self) -> Cow<'_, str> {
                Cow::Owned(self.to_string())
            }
        }
    )*};
}
write_value_display!(u8, u16, u32, u64, usize, i8, i16, i32, i64, bool);

/// A float as XML Schema spells a double: `INF`, `-INF`, `NaN`, and the
/// shortest digits that read back as the same number.
macro_rules! write_value_float {
    ($($t:ty),*) => {$(
        impl WriteValue for $t {
            fn value_text(&self) -> Cow<'_, str> {
                Cow::Owned(match *self {
                    v if v.is_nan() => "NaN".to_string(),
                    v if v == <$t>::INFINITY => "INF".to_string(),
                    v if v == <$t>::NEG_INFINITY => "-INF".to_string(),
                    v => format!("{v:?}"),
                })
            }
        }
    )*};
}
write_value_float!(f32, f64);

impl WriteValue for String {
    fn value_text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

impl WriteValue for str {
    fn value_text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

impl WriteValue for Cow<'_, str> {
    fn value_text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

impl<T: WriteValue + ?Sized> WriteValue for &T {
    fn value_text(&self) -> Cow<'_, str> {
        (**self).value_text()
    }
}

/// A type that writes itself as one element, the twin of
/// [`ReadXml`](crate::ReadXml). `tag` is its place's name, which an enum
/// passes over for its variant's.
pub trait WriteXml {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error>;
}

macro_rules! write_xml_text {
    ($($t:ty),*) => {$(
        impl WriteXml for $t {
            fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
                out.text_element(tag, &self.value_text())
            }
        }
    )*};
}
write_xml_text!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32, f64, bool, String, str);

impl<T: WriteXml + ?Sized> WriteXml for &T {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
        (**self).write(tag, out)
    }
}

impl<T: WriteXml + ?Sized> WriteXml for Box<T> {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
        (**self).write(tag, out)
    }
}

/// `None` is no element.
impl<T: WriteXml> WriteXml for Option<T> {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
        match self {
            Some(v) => v.write(tag, out),
            None => Ok(()),
        }
    }
}

/// An element each, of the one name.
impl<T: WriteXml> WriteXml for Vec<T> {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
        self.iter().try_for_each(|v| v.write(tag, out))
    }
}

impl WriteXml for Cdata {
    fn write(&self, tag: &str, out: &mut Writer) -> Result<(), Error> {
        out.start(tag)?;
        out.cdata(&self.0)?;
        out.end()
    }
}

/// What [`Any`] captured, written back: its elements under their own
/// names (`tag` is the one an `Any` read as an element has), its text,
/// CDATA and comments. The places are not written.
impl WriteXml for Any {
    fn write(&self, _tag: &str, out: &mut Writer) -> Result<(), Error> {
        match self {
            Any::Text { text, .. } => out.text(text),
            Any::Cdata { text, .. } => out.cdata(text),
            Any::Comment { text, .. } => out.comment(text),
            Any::Element { name, children, .. } => {
                out.start(name)?;
                for child in children {
                    child.write("", out)?;
                }
                out.end()
            }
        }
    }
}

/// `value` as the document element `root`.
pub fn write<T: WriteXml + ?Sized>(value: &T, root: &str) -> Result<String, Error> {
    let mut out = Writer::new();
    value.write(root, &mut out)?;
    Ok(out.into_string())
}

/// [`write`](fn@write) appended to `text`; where it fails, `text` is as it was.
pub fn write_into<T: WriteXml + ?Sized>(value: &T, root: &str, text: &mut String) -> Result<(), Error> {
    text.push_str(&write(value, root)?);
    Ok(())
}
