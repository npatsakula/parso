//! What a value is read from and written to, said once for every format.
//!
//! A format on parso is a type that says three things, [`Format`]: the
//! cursor a value is read from, what it is written into, and its error.
//! `parso_json::Json`, `parso_msgpack::Msgpack` and the rest are such
//! types. A type is then read in that format by [`Read`] and written by
//! [`Write`], with the format as the trait's parameter:
//!
//! ```text
//! impl<'i> Read<'i, Msgpack> for Point { fn read(cur: &mut msgpack::Reader<'i>) -> Result<Point, msgpack::Error> }
//! impl Write<Msgpack> for Point        { fn write(&self, out: &mut Vec<u8>) -> Result<(), msgpack::Error> }
//! ```
//!
//! What a value is in a format, its `Option`, its `Vec`, its numbers, is
//! the format's crate's to say, so those impls are there. What is the
//! same in every format is here: a `Box` reads and writes as what it
//! holds, and a reference and a `Cow` write as what they point to.
//!
//! A format's derive, `#[derive(ReadMsgpack, WriteMsgpack)]`, writes
//! these impls; its crate's `read` and `write` are the way in. What a
//! format asks beyond this, DER's look at a value before it is read or
//! protobuf's merge of a message read twice, is a trait of that format's
//! crate beside these.

use std::borrow::Cow;

/// A key of a map that a struct is read from, as a derived read
/// matches it against its fields' names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'i> {
    /// A text key, its bytes as they are, not held to UTF-8.
    Text(&'i [u8]),
    /// A key of another kind, an integer or bytes, already taken: no
    /// field is named by one, so it is skipped with its value or, where
    /// unknown keys are refused, refused.
    Other,
}

/// A format: what its values are read from and written into.
pub trait Format {
    /// The cursor a value is read from, over input that lives for `'i`.
    type Reader<'i>;
    /// What a value is written into.
    type Writer;
    /// What a read is refused with.
    type Error;
    /// What a write is refused with: the format's error, or
    /// [`std::convert::Infallible`] where every value can be written.
    type WriteError;
}

/// A type read in the format `F`: one value at the cursor, the cursor
/// left past it. `'i` is the input's lifetime, which a borrowing field,
/// `&'i str`, takes.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not read as {F}",
    label = "this type has no `Read<'_, {F}>`",
    note = "derive it, `#[derive(Read{F})]`, or implement `Read<'_, {F}>` by hand"
)]
pub trait Read<'i, F: Format>: Sized {
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, F::Error>;
}

/// A type written in the format `F`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not written as {F}",
    label = "this type has no `Write<{F}>`",
    note = "derive it, `#[derive(Write{F})]`, or implement `Write<{F}>` by hand"
)]
pub trait Write<F: Format> {
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError>;
}

impl<'i, F: Format, T: Read<'i, F>> Read<'i, F> for Box<T> {
    #[inline]
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, F::Error> {
        T::read(cur).map(Box::new)
    }
}

impl<F: Format, T: Write<F> + ?Sized> Write<F> for &T {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

impl<F: Format, T: Write<F> + ?Sized> Write<F> for Box<T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

impl<F: Format, T: Write<F> + ToOwned + ?Sized> Write<F> for Cow<'_, T> {
    #[inline]
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (**self).write(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A format of decimal numbers, one to a line.
    struct Lines;

    impl Format for Lines {
        type Reader<'i> = std::str::Lines<'i>;
        type Writer = String;
        type Error = &'static str;
        type WriteError = std::convert::Infallible;
    }

    impl<'i> Read<'i, Lines> for u32 {
        fn read(cur: &mut std::str::Lines<'i>) -> Result<u32, &'static str> {
            cur.next().ok_or("no line")?.parse().map_err(|_| "no number")
        }
    }

    impl Write<Lines> for u32 {
        fn write(&self, out: &mut String) -> Result<(), std::convert::Infallible> {
            out.push_str(&self.to_string());
            out.push('\n');
            Ok(())
        }
    }

    #[test]
    fn a_box_reads_and_writes_as_what_it_holds_and_a_reference_and_a_cow_write_so() {
        let mut cur = "7\n9\nx".lines();
        assert_eq!(<Box<u32> as Read<'_, Lines>>::read(&mut cur), Ok(Box::new(7)));
        assert_eq!(<u32 as Read<'_, Lines>>::read(&mut cur), Ok(9));
        assert_eq!(<u32 as Read<'_, Lines>>::read(&mut cur), Err("no number"));
        let mut out = String::new();
        let n = 3u32;
        Write::<Lines>::write(&Box::new(1u32), &mut out).unwrap();
        Write::<Lines>::write(&&n, &mut out).unwrap();
        Write::<Lines>::write(&Cow::<u32>::Owned(5), &mut out).unwrap();
        assert_eq!(out, "1\n3\n5\n");
    }
}
