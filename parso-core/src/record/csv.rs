//! CSV: a record whose fields are cells, each ended by the delimiter or
//! the end of the row, and any of them in quotes.
//!
//! A row is a struct under `#[derive(Scan)]` with `#[scan(csv)]` in
//! place of a pattern, its fields the columns in order. A cell in quotes
//! may hold the delimiter, a newline, and a quote written twice; what a
//! cell holds becomes its field by [`FromCell`]: text as it stands, any
//! [`Scan`] read from all of it.
//!
//! A row is a `Scan` like any record, so [`scan`](super::scan),
//! [`records`](super::records) and [`lines`](super::lines) read it;
//! [`rows`] is `records` after a header that names the columns.
//! `records` reads a row that goes over lines, a newline in quotes; its
//! `split` and `lines` take a row to be a line.

use super::{end, named, refused, Records, Scan};
use crate::syntax::SyntaxError;
use std::borrow::Cow;
use std::marker::PhantomData;

/// What stands in one cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell<'i> {
    /// The cell's bytes, without the quotes around them if it had any.
    pub bytes: &'i [u8],
    /// Where they stand in the input.
    pub offset: usize,
    /// Whether the cell was in quotes.
    pub quoted: bool,
    /// Whether it holds a quote written twice, which `bytes` still has
    /// as two.
    pub doubled: bool,
}

impl Cell<'_> {
    /// Whether the cell stands for no value: `none` and not in quotes.
    #[inline(always)]
    pub fn is(&self, none: &[u8]) -> bool {
        !self.quoted && self.bytes == none
    }
}

/// Reads the cell at `at`, up to the delimiter or the end of the row,
/// neither of which is taken.
#[inline(always)]
pub fn cell<'i>(input: &'i [u8], at: &mut usize, delimiter: u8) -> Result<Cell<'i>, SyntaxError> {
    let from = *at;
    if input.get(from) == Some(&b'"') {
        return quoted(input, at, delimiter);
    }
    let len = input[from..].iter().position(|&b| b == delimiter || b == b'\n').unwrap_or(input.len() - from);
    *at = from + len;
    // A `\r` before the newline or the end is the row's and not the cell's.
    let bytes = match &input[from..from + len] {
        [cell @ .., b'\r'] if input.get(*at) != Some(&delimiter) => cell,
        cell => cell,
    };
    Ok(Cell { bytes, offset: from, quoted: false, doubled: false })
}

fn quoted<'i>(input: &'i [u8], at: &mut usize, delimiter: u8) -> Result<Cell<'i>, SyntaxError> {
    let from = *at + 1;
    let (mut i, mut doubled) = (from, false);
    loop {
        let Some(found) = input[i..].iter().position(|&b| b == b'"') else {
            return Err(SyntaxError { offset: *at, message: "a cell's quote is not closed".to_string() });
        };
        i += found + 1;
        if input.get(i) != Some(&b'"') {
            break;
        }
        doubled = true;
        i += 1;
    }
    *at = match &input[i..] {
        [] | [b'\n', ..] | [b'\r', b'\n', ..] => i,
        [b'\r'] => i + 1,
        [b, ..] if *b == delimiter => i,
        _ => return Err(refused(input, i, "the end of the cell after its closing quote")),
    };
    Ok(Cell { bytes: &input[from..i - 1], offset: from, quoted: true, doubled })
}

/// Takes the delimiter between two cells; `next` is the column a row
/// that ends here is short of.
#[inline(always)]
pub fn delimiter(input: &[u8], at: &mut usize, delimiter: u8, next: &str) -> Result<(), SyntaxError> {
    if input.get(*at) == Some(&delimiter) {
        *at += 1;
        return Ok(());
    }
    Err(short(*at, next))
}

#[cold]
fn short(offset: usize, next: &str) -> SyntaxError {
    SyntaxError { offset, message: format!("the row ends before its column `{next}`") }
}

/// A field made of one cell.
///
/// Text takes the cell as it stands: `&str` and `&[u8]` borrow it, and
/// so can't be a cell with a quote written twice, which `String` and
/// `Cow<str>` take, the `Cow` borrowing where it can. Every [`Scan`] is
/// one read from the whole cell, in quotes or not.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be made of a CSV cell",
    note = "a cell is text, `&str`, `String` or `Cow<str>`, or any `Scan`; for another type say `#[scan(with = path)]`, a function of the cell's text"
)]
pub trait FromCell<'i>: Sized {
    /// The field `name` of what `cell` holds.
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError>;
}

impl<'i, T: Scan<'i>> FromCell<'i> for T {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError> {
        let mut at = 0;
        match T::scan(cell.bytes, &mut at) {
            Ok(value) if at == cell.bytes.len() => Ok(value),
            Ok(_) => Err(named(refused(cell.bytes, at, "the end of the cell"), name).moved(cell.offset)),
            Err(e) => Err(named(e, name).moved(cell.offset)),
        }
    }
}

impl SyntaxError {
    /// The error of a part of the input, placed in the whole.
    #[cold]
    fn moved(mut self, by: usize) -> Self {
        self.offset += by;
        self
    }
}

#[cold]
fn borrowed_doubled(cell: Cell<'_>, name: &str) -> SyntaxError {
    SyntaxError {
        offset: cell.offset,
        message: format!("a quote written twice in `{name}`, which is borrowed: make the field a `Cow<str>` or a `String`"),
    }
}

impl<'i> FromCell<'i> for &'i [u8] {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError> {
        match cell.doubled {
            false => Ok(cell.bytes),
            true => Err(borrowed_doubled(cell, name)),
        }
    }
}

impl<'i> FromCell<'i> for &'i str {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError> {
        match cell.doubled {
            false => super::text(cell.bytes, cell.offset, name),
            true => Err(borrowed_doubled(cell, name)),
        }
    }
}

impl<'i> FromCell<'i> for Cow<'i, str> {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError> {
        let text = super::text(cell.bytes, cell.offset, name)?;
        Ok(match cell.doubled {
            false => Cow::Borrowed(text),
            true => Cow::Owned(text.replace("\"\"", "\"")),
        })
    }
}

impl<'i> FromCell<'i> for String {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, SyntaxError> {
        Cow::from_cell(cell, name).map(Cow::into_owned)
    }
}

/// Ends a cell written into `out` from `from`: put in quotes, its
/// quotes written twice, if what was written would not read back as it
/// is, holding the delimiter, a quote or a line's end, or being what
/// stands for `None` in a field that is `Some`.
#[inline]
pub fn close(out: &mut Vec<u8>, from: usize, delimiter: u8, none: Option<&[u8]>) {
    let written = &out[from..];
    if written.iter().any(|&b| b == delimiter || matches!(b, b'"' | b'\n' | b'\r')) || none == Some(written) {
        quote(out, from);
    }
}

#[cold]
fn quote(out: &mut Vec<u8>, from: usize) {
    let cell = out.split_off(from);
    out.push(b'"');
    for b in cell {
        if b == b'"' {
            out.push(b'"');
        }
        out.push(b);
    }
    out.push(b'"');
}

/// A CSV row's columns, which `#[derive(Scan)]` under `#[scan(csv)]`
/// says of the type: a field's name, or its `#[scan(column = "…")]`.
pub trait Row {
    /// The columns' names, in order.
    const COLUMNS: &'static [&'static str];
    /// What stands between two cells.
    const DELIMITER: u8;
}

/// The rows of `input` after its header, which must name `T`'s columns
/// in their order; a byte-order mark before it is passed over. For a
/// file with no header, [`records`](super::records).
pub fn rows<'i, T: Scan<'i> + Row>(input: &'i [u8]) -> Result<Records<'i, T>, SyntaxError> {
    let mut at = if input.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    for (place, column) in T::COLUMNS.iter().enumerate() {
        if place > 0 {
            delimiter(input, &mut at, T::DELIMITER, column)?;
        }
        let cell = cell(input, &mut at, T::DELIMITER)?;
        let named: Cow<'_, str> = FromCell::from_cell(cell, column)?;
        if named != *column {
            return Err(SyntaxError {
                offset: cell.offset,
                message: format!("expected the column `{column}`, found `{}`", named.escape_debug()),
            });
        }
    }
    if input.get(at) == Some(&T::DELIMITER) {
        return Err(refused(input, at + 1, "no more columns"));
    }
    end(input, &mut at)?;
    Ok(Records { input, at, marker: PhantomData })
}

/// Writes `T`'s header, its columns' names and a newline.
pub fn header<T: Row>(out: &mut Vec<u8>) {
    for (place, column) in T::COLUMNS.iter().enumerate() {
        if place > 0 {
            out.push(T::DELIMITER);
        }
        let from = out.len();
        out.extend_from_slice(column.as_bytes());
        close(out, from, T::DELIMITER, None);
    }
    out.push(b'\n');
}
