//! Where a node of a typed tree stood in its input: [`Span`], two byte
//! offsets of 32 bits, what every node a `parser!` makes carries.

use std::fmt;
use std::ops::Range;

/// A range of bytes of the input, `start..end`: from the first byte of a
/// node's first token to the byte after its last one. Comments and
/// layout around a node are not in it; a node of no tokens is empty, at
/// the end of the token before it.
///
/// Eight bytes where a `Range<usize>` is sixteen, as every node of a
/// tree has one; an input past 4 GiB is no source text.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    #[inline]
    pub const fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    /// The span of `part`, a slice of `whole`: where a payload's text, a
    /// `&str` a tree keeps, stood in the input it was read from.
    ///
    /// # Panics
    /// If `part` is not inside `whole`.
    pub fn within<T: ?Sized + AsRef<[u8]>>(whole: &T, part: &T) -> Span {
        let (whole, part) = (whole.as_ref(), part.as_ref());
        let start = (part.as_ptr() as usize).wrapping_sub(whole.as_ptr() as usize);
        assert!(start <= whole.len() && start + part.len() <= whole.len(), "the part is not inside the whole");
        Span { start: start as u32, end: (start + part.len()) as u32 }
    }

    /// The span as a range of `usize`, to index the input with.
    #[inline]
    pub const fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    #[inline]
    pub const fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// The smallest span that holds both.
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start.min(other.start), end: self.end.max(other.end) }
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

impl From<Span> for Range<usize> {
    fn from(span: Span) -> Range<usize> {
        span.range()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_found_in_its_whole() {
        let text = "let a = 1; in a";
        assert_eq!(Span::within(text, &text[4..5]), Span::new(4, 5));
        assert_eq!(Span::within(text, &text[4..5]).range(), 4..5);
        assert_eq!(format!("{:?}", Span::new(4, 9)), "4..9");
        assert_eq!(Span::new(4, 5).to(Span::new(1, 2)), Span::new(1, 5));
    }
}
