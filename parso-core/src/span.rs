//! Where a node of a typed tree stood in its input: [`Span`], two byte
//! offsets of 32 bits, what every node a `parser!` makes carries unless
//! it is asked for `()` in its place, by [`SpanRepr`].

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

/// What a node of a typed tree keeps of where it stood: [`Span`], or
/// `()`, nothing. Every type a `parser!` makes is generic over it, with
/// `Span` its default, `Expr<'i>` being `Expr<'i, Span>`; `Expr<'i, ()>`
/// is the same tree with no place in it, which costs nothing to make,
/// the fold asking where a node stood only where [`SpanRepr::NEEDED`].
pub trait SpanRepr: Copy + Default + fmt::Debug + PartialEq + Eq + std::hash::Hash + 'static {
    /// Whether it says anything: what the fold asks before it looks a
    /// node's tokens up.
    const NEEDED: bool;

    /// The bytes `start..end`.
    fn from_range(start: usize, end: usize) -> Self;

    /// A node of the tokens `pos..end` of `spans`, each a token's bytes:
    /// from the first's start to the last's end, and a node of no tokens
    /// empty where the token before it ends. Nothing is looked up where
    /// nothing is kept.
    #[inline(always)]
    fn of_tokens(spans: &[(u32, u32)], pos: u32, end: u32) -> Self {
        if !Self::NEEDED {
            return Self::default();
        }
        if pos < end {
            Self::from_range(spans[pos as usize].0 as usize, spans[end as usize - 1].1 as usize)
        } else {
            let at = if end == 0 { 0 } else { spans[end as usize - 1].1 as usize };
            Self::from_range(at, at)
        }
    }
}

impl SpanRepr for Span {
    const NEEDED: bool = true;

    #[inline(always)]
    fn from_range(start: usize, end: usize) -> Span {
        Span { start: start as u32, end: end as u32 }
    }
}

/// No place: a tree for its shape alone.
impl SpanRepr for () {
    const NEEDED: bool = false;

    #[inline(always)]
    fn from_range(_: usize, _: usize) {}

    #[inline(always)]
    fn of_tokens(_: &[(u32, u32)], _: u32, _: u32) {}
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

    #[test]
    fn a_node_is_its_tokens_or_nothing() {
        let spans = [(1, 2), (3, 5), (7, 9)];
        assert_eq!(Span::of_tokens(&spans, 1, 3), Span::new(3, 9));
        assert_eq!(Span::of_tokens(&spans, 2, 2), Span::new(5, 5));
        assert_eq!(Span::of_tokens(&spans, 0, 0), Span::new(0, 0));
        assert_eq!(<() as SpanRepr>::of_tokens(&spans, 1, 3), ());
        assert!(Span::NEEDED && !<() as SpanRepr>::NEEDED);
    }
}
