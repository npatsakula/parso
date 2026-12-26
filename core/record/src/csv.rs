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
//! [`records`](super::records) and [`lines`](super::lines) read it, the
//! cells by place; [`rows`] reads a file under a header, the cells by
//! the header's names.
//! `records` reads a row that goes over lines, a newline in quotes; its
//! `split` and `lines` take a row to be a line.

use super::{end, named, refused, Records, Scan};
use parso_core::error::Error;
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
pub fn cell<'i>(input: &'i [u8], at: &mut usize, delimiter: u8) -> Result<Cell<'i>, Error> {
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

fn quoted<'i>(input: &'i [u8], at: &mut usize, delimiter: u8) -> Result<Cell<'i>, Error> {
    let from = *at + 1;
    let (mut i, mut doubled) = (from, false);
    loop {
        let Some(found) = input[i..].iter().position(|&b| b == b'"') else {
            return Err(Error::unclosed(input.len(), "a quoted cell", Some(*at..*at + 1)));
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
pub fn delimiter(input: &[u8], at: &mut usize, delimiter: u8, next: &str) -> Result<(), Error> {
    if input.get(*at) == Some(&delimiter) {
        *at += 1;
        return Ok(());
    }
    Err(short(*at, next))
}

#[cold]
fn short(offset: usize, next: &str) -> Error {
    Error::syntax(offset, format!("its column `{next}`"), "the end of the row")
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
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error>;
}

impl<'i, T: Scan<'i>> FromCell<'i> for T {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error> {
        if cell.doubled {
            return Err(borrowed_doubled(cell, name));
        }
        let mut at = 0;
        match T::scan(cell.bytes, &mut at) {
            Ok(value) if at == cell.bytes.len() => Ok(value),
            Ok(_) => Err(moved(named(refused(cell.bytes, at, "the end of the cell"), name), cell.offset)),
            Err(e) => Err(moved(named(e, name), cell.offset)),
        }
    }
}

/// The error of a part of the input, placed in the whole.
#[cold]
fn moved(error: Error, by: usize) -> Error {
    error.shifted(by)
}

#[cold]
fn borrowed_doubled(cell: Cell<'_>, name: &str) -> Error {
    Error::custom(format!("a quote written twice in `{name}`, which is borrowed: make the field a `Cow<str>` or a `String`"))
        .with_span(cell.offset..cell.offset)
}

impl<'i> FromCell<'i> for &'i [u8] {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error> {
        match cell.doubled {
            false => Ok(cell.bytes),
            true => Err(borrowed_doubled(cell, name)),
        }
    }
}

impl<'i> FromCell<'i> for &'i str {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error> {
        match cell.doubled {
            false => super::text(cell.bytes, cell.offset, name),
            true => Err(borrowed_doubled(cell, name)),
        }
    }
}

impl<'i> FromCell<'i> for Cow<'i, str> {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error> {
        let text = super::text(cell.bytes, cell.offset, name)?;
        Ok(match cell.doubled {
            false => Cow::Borrowed(text),
            true => Cow::Owned(text.replace("\"\"", "\"")),
        })
    }
}

impl<'i> FromCell<'i> for String {
    #[inline(always)]
    fn from_cell(cell: Cell<'i>, name: &str) -> Result<Self, Error> {
        Cow::from_cell(cell, name).map(Cow::into_owned)
    }
}

/// Applies `f` to a CSV cell as text, unescaping RFC 4180 doubled
/// quotes (`""` → `"`) when present.
#[doc(hidden)]
#[inline(always)]
pub fn with<T, E: std::fmt::Display>(
    cell: Cell<'_>,
    name: &str,
    f: impl FnOnce(&str) -> Result<T, E>,
) -> Result<T, Error> {
    if !cell.doubled {
        return super::with(cell.bytes, cell.offset, name, f);
    }
    let text = super::text(cell.bytes, cell.offset, name)?;
    let unescaped = text.replace("\"\"", "\"");
    f(&unescaped).map_err(|e| Error::custom(e).with_span(cell.offset..cell.offset).in_field(name.to_owned()))
}

/// Applies `f` to a CSV cell as raw bytes, unescaping RFC 4180 doubled
/// quotes (`""` → `"`) when present.
#[doc(hidden)]
#[inline(always)]
pub fn with_bytes<T, E: std::fmt::Display>(
    cell: Cell<'_>,
    name: &str,
    f: impl FnOnce(&[u8]) -> Result<T, E>,
) -> Result<T, Error> {
    if !cell.doubled {
        return super::with_bytes(cell.bytes, cell.offset, name, f);
    }
    let mut unescaped = Vec::with_capacity(cell.bytes.len());
    let mut i = 0;
    while i < cell.bytes.len() {
        if cell.bytes[i] == b'"' && cell.bytes.get(i + 1) == Some(&b'"') {
            unescaped.push(b'"');
            i += 2;
        } else {
            unescaped.push(cell.bytes[i]);
            i += 1;
        }
    }
    f(&unescaped).map_err(|e| Error::custom(e).with_span(cell.offset..cell.offset).in_field(name.to_owned()))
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

/// A CSV row, which `#[derive(Scan)]` under `#[scan(csv)]` says of the
/// type: its columns, and how it is read where a file has them in
/// another order.
pub trait Row<'i>: Scan<'i> {
    /// The columns' names, in the fields' order: a field's name, or its
    /// `#[scan(column = "…")]`.
    const COLUMNS: &'static [&'static str];
    /// Which of them a file may be without, the field an `Option`.
    const OPTIONAL: &'static [bool];
    /// What stands between two cells.
    const DELIMITER: u8;

    /// Reads a row of a file whose columns are `columns`: for each cell
    /// in turn which of [`Row::COLUMNS`] it is, or a number past them
    /// all for a cell that is none.
    fn mapped(input: &'i [u8], at: &mut usize, columns: &[usize]) -> Result<Self, Error>;
}

/// [`delimiter`] in a row read by its header: `column` is which of
/// `names` the next cell is, or past them for one that is no field.
#[doc(hidden)]
#[inline(always)]
pub fn between(input: &[u8], at: &mut usize, delimiter: u8, names: &[&str], column: usize) -> Result<(), Error> {
    if input.get(*at) == Some(&delimiter) {
        *at += 1;
        return Ok(());
    }
    Err(match names.get(column) {
        Some(next) => short(*at, next),
        None => Error::syntax(*at, "as many cells as the header has columns", "the end of the row"),
    })
}

/// The error for a field no cell of a mapped row was.
#[doc(hidden)]
#[cold]
pub fn absent(offset: usize, name: &str) -> Error {
    Error::missing(offset, name.to_owned())
}

/// The rows of a file with a header, by [`rows`].
pub struct Rows<'i, T> {
    records: Records<'i, T>,
    /// For a header that is not the type's columns in their order,
    /// which column each of the file's is.
    columns: Option<Vec<usize>>,
}

impl<T> Rows<'_, T> {
    /// Where the next row starts.
    pub fn offset(&self) -> usize {
        self.records.offset()
    }
}

impl<'i, T: Row<'i>> Iterator for Rows<'i, T> {
    type Item = Result<T, Error>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match &self.columns {
            None => self.records.step(T::scan),
            Some(columns) => self.records.step(|input, at| T::mapped(input, at, columns)),
        }
    }
}

/// The rows of `input` after its header, a byte-order mark before it
/// passed over. The header's names say which column is which field: a
/// file may have its columns in another order and more of them than the
/// type has fields, and may be without one whose field is an `Option`.
/// A column named twice, or a field with no column, is refused here.
/// For a file with no header, [`records`](super::records).
pub fn rows<'i, T: Row<'i>>(input: &'i [u8]) -> Result<Rows<'i, T>, Error> {
    let mut at = if input.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let (mut columns, mut seen) = (Vec::with_capacity(T::COLUMNS.len()), vec![false; T::COLUMNS.len()]);
    loop {
        let cell = cell(input, &mut at, T::DELIMITER)?;
        let named: Cow<'_, str> = FromCell::from_cell(cell, "the header")?;
        let column = T::COLUMNS.iter().position(|column| *column == named).unwrap_or(usize::MAX);
        if let Some(seen) = seen.get_mut(column) && std::mem::replace(seen, true) {
            return Err(Error::duplicate(cell.offset, "column", named));
        }
        columns.push(column);
        if input.get(at) != Some(&T::DELIMITER) {
            break;
        }
        at += 1;
    }
    if let Some(field) = (0..seen.len()).find(|&field| !seen[field] && !T::OPTIONAL[field]) {
        return Err(absent(at, T::COLUMNS[field]));
    }
    end(input, &mut at)?;
    // In the type's own order a row is read with no map.
    let columns = (!columns.iter().copied().eq(0..T::COLUMNS.len())).then_some(columns);
    Ok(Rows { records: Records { input, at, marker: PhantomData }, columns })
}

/// Writes `T`'s header, its columns' names and a newline.
pub fn header<'i, T: Row<'i>>(out: &mut Vec<u8>) {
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
