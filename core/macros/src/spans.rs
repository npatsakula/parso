//! Where a macro's input was: `proc_macro2`'s spans, given to
//! `parso-dsl` as positions, read back to place what it refuses, and
//! the tokens made trees each at its span.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use syn::Lit;

use parso_dsl::At;
use parso_dsl::text::Tree;

/// The spans of what a macro read, a [`At`] of the description being
/// the place of one: `parso-dsl` knows no span, and says where an error
/// is by the position it was given.
#[derive(Default, Clone)]
pub(crate) struct Spans {
    spans: Vec<Span>,
}

impl Spans {
    fn at(&mut self, span: Span) -> At {
        self.spans.push(span);
        At { at: self.spans.len() as u32 - 1, source: 0 }
    }

    pub(crate) fn span(&self, pos: impl Into<parso_dsl::Pos>) -> Span {
        self.spans[pos.into().at as usize]
    }

    /// A refusal as plain lines, `note: …` and `help: …` after its
    /// message, at its place; each other place it is about an error of
    /// its own there, a macro's error having one span.
    pub(crate) fn error(&self, e: &parso_dsl::Error) -> syn::Error {
        let mut error = syn::Error::new(self.span(e.at), e.to_string());
        for (at, said) in &e.labels {
            error.combine(syn::Error::new(self.span(*at), said));
        }
        error
    }

    /// The identifier a description kept as its text.
    pub(crate) fn ident(&self, name: &str, pos: At) -> Ident {
        match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, self.span(pos)),
            None => Ident::new(name, self.span(pos)),
        }
    }

    /// `input` read by `read`, one of `parso_dsl::text`'s readers of
    /// trees: the tokens made trees, each at its span, a group's close
    /// at the span of its closing bracket, as `syn` says the end of a
    /// group, and the end of the input at the call.
    pub(crate) fn read<T>(&mut self, input: TokenStream2, read: fn(&[Tree], At) -> Result<T, parso_dsl::Error>) -> syn::Result<T> {
        let trees = self.trees(input);
        let end = self.at(Span::call_site());
        read(&trees, end).map_err(|e| self.error(&e))
    }

    fn trees(&mut self, input: TokenStream2) -> Vec<Tree> {
        let mut out = Vec::new();
        for token in input {
            self.tree(token, &mut out);
        }
        out
    }

    fn tree(&mut self, token: proc_macro2::TokenTree, out: &mut Vec<Tree>) {
        use parso_dsl::tree::{Delim, Kind, Lit as L};
        use proc_macro2::{Delimiter, Spacing, TokenTree};
        let kind = match token {
            TokenTree::Group(group) => {
                let delim = match group.delimiter() {
                    Delimiter::Parenthesis => Delim::Paren,
                    Delimiter::Bracket => Delim::Bracket,
                    Delimiter::Brace => Delim::Brace,
                    // What a `macro_rules!` passed in, as if written here.
                    Delimiter::None => {
                        group.stream().into_iter().for_each(|token| self.tree(token, out));
                        return;
                    }
                };
                let at = self.at(group.span());
                let inner = self.trees(group.stream());
                let close = self.at(group.span_close());
                out.push(Tree { at, kind: Kind::Group(delim, inner, close) });
                return;
            }
            TokenTree::Ident(ref ident) => Kind::Ident(ident.to_string()),
            TokenTree::Punct(ref punct) => Kind::Punct(punct.as_char(), punct.spacing() == Spacing::Joint),
            TokenTree::Literal(ref literal) => Kind::Lit(match Lit::new(literal.clone()) {
                Lit::Str(s) if s.suffix() == "i" => L::Folded(s.value()),
                Lit::Str(s) => L::Str(s.value()),
                Lit::Char(c) if c.suffix() == "i" => L::Folded(c.value().to_string()),
                Lit::Char(c) => L::Char(c.value()),
                Lit::Byte(b) => L::Byte(b.value()),
                Lit::ByteStr(b) => L::ByteStr(b.value()),
                Lit::Int(n) if !matches!(n.suffix(), "f32" | "f64") => L::Int(n.base10_digits().to_string()),
                // A float, or a literal no description has.
                _ => L::Float,
            }),
        };
        let at = self.at(token.span());
        out.push(Tree { at, kind });
    }
}
