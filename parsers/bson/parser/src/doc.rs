//! [`doc!`](crate::doc) and [`bson!`](crate::bson): a [`Value`] written
//! as JSON is, its values Rust expressions, and the conversions they go
//! through.

use crate::{Binary, DateTime, Decimal128, ObjectId, Regex, Timestamp, Uuid, Value};
use std::borrow::Cow;

/// A document, `Value::Document`, written as a JSON object is: names,
/// each a string literal or an expression in brackets, `[name]`; values
/// nested `{ … }` documents, `[ … ]` arrays, `null`, or any expression
/// whose type converts into a [`Value`](crate::Value).
///
/// ```
/// use parso_bson::{doc, DateTime, ObjectId, Value};
///
/// let id = ObjectId::parse_str("5f2b8c1e9d1e8a3b4c5d6e7f")?;
/// let field = "score";
/// let d = doc! {
///     "_id": id,
///     "name": "ada",
///     "tags": ["admin", 3, null],
///     "seen": { "at": DateTime::from_millis(0), "n": 2i64 },
///     [field]: 9.5,
/// };
/// let bytes = parso_bson::write(&d)?;
/// assert_eq!(parso_bson::read::<Value>(&bytes)?, d);
/// assert_eq!(d.get("seen").and_then(|s| s.get("n")), Some(&Value::Int64(2)));
/// # Ok::<(), parso_bson::Error>(())
/// ```
///
/// A document whose every value is one token (a literal, a name, a
/// `{ … }`, a `[ … ]`, `null`) is made in one step however long it is;
/// one with a value of more (`-1`, `a + b`) is read a token at a time,
/// and a long one of those asks for `#![recursion_limit = "…"]`, as
/// `serde_json::json!` does.
#[macro_export]
macro_rules! doc {
    ($($name:tt : $value:tt),* $(,)?) => {
        $crate::Value::Document(::std::vec![$(($crate::__doc_name!($name), $crate::bson!($value))),*])
    };
    ($($body:tt)*) => {
        $crate::Value::Document($crate::__doc_entries!([] $($body)*))
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __doc_name {
    ([$name:expr]) => { ::std::borrow::Cow::from(::std::string::String::from($name)) };
    ($name:literal) => { ::std::borrow::Cow::Borrowed($name) };
}

/// One value as [`doc!`](crate::doc) has them: `bson!([1, "a"])`,
/// `bson!({ "a": 1 })`, `bson!(null)`, `bson!(expr)`.
#[macro_export]
macro_rules! bson {
    (null) => { $crate::Value::Null };
    ([ $($item:tt),* $(,)? ]) => { $crate::Value::Array(::std::vec![$($crate::bson!($item)),*]) };
    ([ $($items:tt)* ]) => { $crate::Value::Array($crate::__bson_items!([] $($items)*)) };
    ({ $($body:tt)* }) => { $crate::doc!($($body)*) };
    ($value:expr) => { <$crate::Value<'_> as ::std::convert::From<_>>::from($value) };
}

/// A document's entries, munched one name and value at a time.
#[doc(hidden)]
#[macro_export]
macro_rules! __doc_entries {
    ([$($out:expr,)*]) => { ::std::vec![$($out,)*] };
    // A name in brackets, an expression.
    ([$($out:expr,)*] [$name:expr] : $($rest:tt)*) => {
        $crate::__doc_value!([$($out,)*] (::std::borrow::Cow::from(::std::string::String::from($name))) () $($rest)*)
    };
    ([$($out:expr,)*] $name:literal : $($rest:tt)*) => {
        $crate::__doc_value!([$($out,)*] (::std::borrow::Cow::Borrowed($name)) () $($rest)*)
    };
}

/// A value's tokens up to the comma after it, then the entries after.
#[doc(hidden)]
#[macro_export]
macro_rules! __doc_value {
    ([$($out:expr,)*] ($name:expr) ($($value:tt)+) , $($rest:tt)*) => {
        $crate::__doc_entries!([$($out,)* ($name, $crate::bson!($($value)+)),] $($rest)*)
    };
    ([$($out:expr,)*] ($name:expr) ($($value:tt)+)) => {
        $crate::__doc_entries!([$($out,)* ($name, $crate::bson!($($value)+)),])
    };
    ([$($out:expr,)*] ($name:expr) ($($value:tt)*) $next:tt $($rest:tt)*) => {
        $crate::__doc_value!([$($out,)*] ($name) ($($value)* $next) $($rest)*)
    };
}

/// An array's values, each up to the comma after it.
#[doc(hidden)]
#[macro_export]
macro_rules! __bson_items {
    ([$($out:expr,)*]) => { ::std::vec![$($out,)*] };
    ([$($out:expr,)*] $($rest:tt)+) => { $crate::__bson_item!([$($out,)*] () $($rest)+) };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __bson_item {
    ([$($out:expr,)*] ($($value:tt)+) , $($rest:tt)*) => {
        $crate::__bson_items!([$($out,)* $crate::bson!($($value)+),] $($rest)*)
    };
    ([$($out:expr,)*] ($($value:tt)+)) => {
        $crate::__bson_items!([$($out,)* $crate::bson!($($value)+),])
    };
    ([$($out:expr,)*] ($($value:tt)*) $next:tt $($rest:tt)*) => {
        $crate::__bson_item!([$($out,)*] ($($value)* $next) $($rest)*)
    };
}

macro_rules! from {
    ($($t:ty => |$v:ident| $made:expr;)*) => {$(
        impl<'i> From<$t> for Value<'i> {
            fn from($v: $t) -> Self {
                $made
            }
        }
    )*};
}
from! {
    f64 => |v| Value::Double(v);
    f32 => |v| Value::Double(f64::from(v));
    i32 => |v| Value::Int32(v);
    i16 => |v| Value::Int32(i32::from(v));
    i8 => |v| Value::Int32(i32::from(v));
    u8 => |v| Value::Int32(i32::from(v));
    u16 => |v| Value::Int32(i32::from(v));
    i64 => |v| Value::Int64(v);
    u32 => |v| Value::Int64(i64::from(v));
    bool => |v| Value::Boolean(v);
    () => |_v| Value::Null;
    &'i str => |v| Value::String(Cow::Borrowed(v));
    String => |v| Value::String(Cow::Owned(v));
    Cow<'i, str> => |v| Value::String(v);
    ObjectId => |v| Value::ObjectId(v);
    DateTime => |v| Value::DateTime(v);
    Timestamp => |v| Value::Timestamp(v);
    Decimal128 => |v| Value::Decimal128(v);
    Binary<'i> => |v| Value::Binary(v);
    Regex<'i> => |v| Value::Regex(v);
    Uuid => |v| Value::Binary(v.into());
    std::time::SystemTime => |v| Value::DateTime(DateTime::from_system_time(v));
}

impl<'i, T: Into<Value<'i>>> From<Option<T>> for Value<'i> {
    /// `None` is null.
    fn from(v: Option<T>) -> Self {
        v.map_or(Value::Null, Into::into)
    }
}

impl<'i, T: Into<Value<'i>>> From<Vec<T>> for Value<'i> {
    fn from(v: Vec<T>) -> Self {
        Value::Array(v.into_iter().map(Into::into).collect())
    }
}

impl<'i> Value<'i> {
    /// The value under `name` in a document, the first where it is there
    /// twice; `None` in a document without it and in what is no document.
    pub fn get(&self, name: &str) -> Option<&Value<'i>> {
        match self {
            Value::Document(elements) => elements.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value at `index` of an array.
    pub fn get_index(&self, index: usize) -> Option<&Value<'i>> {
        match self {
            Value::Array(values) => values.get(index),
            _ => None,
        }
    }

    /// The value at a dotted path, `"a.b.0"`: a name in a document, a
    /// place in an array.
    pub fn get_path(&self, path: &str) -> Option<&Value<'i>> {
        path.split('.').try_fold(self, |v, part| match v {
            Value::Array(_) => v.get_index(part.parse().ok()?),
            _ => v.get(part),
        })
    }
}

impl Value<'_> {
    /// The value with nothing borrowed, to outlive its input.
    pub fn into_owned(self) -> Value<'static> {
        let own = |c: Cow<'_, str>| Cow::Owned(c.into_owned());
        enum Frame<'a> {
            Doc {
                iter: std::vec::IntoIter<(Cow<'a, str>, Value<'a>)>,
                cur_key: Option<Cow<'static, str>>,
                out: Vec<(Cow<'static, str>, Value<'static>)>,
            },
            Arr {
                iter: std::vec::IntoIter<Value<'a>>,
                out: Vec<Value<'static>>,
            },
        }
        let mut stack: Vec<Frame<'_>> = Vec::new();
        let mut cur = self;
        loop {
            let owned = match &mut cur {
                Value::Document(e) => {
                    let e = std::mem::take(e);
                    stack.push(Frame::Doc {
                        iter: e.into_iter(),
                        cur_key: None,
                        out: Vec::new(),
                    });
                    match stack.last_mut().unwrap() {
                        Frame::Doc { iter, cur_key, .. } => match iter.next() {
                            Some((k, v)) => {
                                *cur_key = Some(own(k));
                                cur = v;
                                continue;
                            }
                            None => match stack.pop().unwrap() {
                                Frame::Doc { out, .. } => Value::Document(out),
                                _ => unreachable!(),
                            },
                        },
                        _ => unreachable!(),
                    }
                }
                Value::Array(a) => {
                    let a = std::mem::take(a);
                    stack.push(Frame::Arr {
                        iter: a.into_iter(),
                        out: Vec::new(),
                    });
                    match stack.last_mut().unwrap() {
                        Frame::Arr { iter, .. } => match iter.next() {
                            Some(v) => {
                                cur = v;
                                continue;
                            }
                            None => match stack.pop().unwrap() {
                                Frame::Arr { out, .. } => Value::Array(out),
                                _ => unreachable!(),
                            },
                        },
                        _ => unreachable!(),
                    }
                }
                Value::Double(v) => Value::Double(*v),
                Value::String(t) => Value::String(own(std::mem::take(t))),
                Value::Binary(b) => Value::Binary(Binary {
                    subtype: b.subtype,
                    bytes: Cow::Owned(std::mem::take(&mut b.bytes).into_owned()),
                }),
                Value::Undefined => Value::Undefined,
                Value::ObjectId(id) => Value::ObjectId(*id),
                Value::Boolean(b) => Value::Boolean(*b),
                Value::DateTime(t) => Value::DateTime(*t),
                Value::Null => Value::Null,
                Value::Regex(r) => Value::Regex(Regex {
                    pattern: own(std::mem::take(&mut r.pattern)),
                    options: own(std::mem::take(&mut r.options)),
                }),
                Value::DbPointer(ns, id) => Value::DbPointer(own(std::mem::take(ns)), *id),
                Value::JavaScript(c) => Value::JavaScript(own(std::mem::take(c))),
                Value::Symbol(s) => Value::Symbol(own(std::mem::take(s))),
                Value::JavaScriptWithScope(scoped) => {
                    let moved = std::mem::replace(
                        scoped,
                        crate::JavaScriptWithScope::from_written_scope(Cow::Borrowed(""), Cow::Borrowed(&[])),
                    );
                    Value::JavaScriptWithScope(moved.into_owned())
                }
                Value::Int32(n) => Value::Int32(*n),
                Value::Timestamp(t) => Value::Timestamp(*t),
                Value::Int64(n) => Value::Int64(*n),
                Value::Decimal128(d) => Value::Decimal128(*d),
                Value::MaxKey => Value::MaxKey,
                Value::MinKey => Value::MinKey,
            };
            let mut produced = owned;
            loop {
                match stack.last_mut() {
                    None => return produced,
                    Some(Frame::Doc { iter, cur_key, out }) => {
                        let k = cur_key.take().expect("key set before descending");
                        out.push((k, produced));
                        if let Some((next_k, next_v)) = iter.next() {
                            *cur_key = Some(own(next_k));
                            cur = next_v;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Doc { out, .. } => produced = Value::Document(out),
                            _ => unreachable!(),
                        }
                    }
                    Some(Frame::Arr { iter, out }) => {
                        out.push(produced);
                        if let Some(next_v) = iter.next() {
                            cur = next_v;
                            break;
                        }
                        match stack.pop().unwrap() {
                            Frame::Arr { out, .. } => produced = Value::Array(out),
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
    }
}
