//! Where a macro's input was: `proc_macro2`'s spans, given to
//! `parso-dsl` as positions, read back to place what it refuses, and
//! the tokens made trees each at its span.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use syn::Lit;

use parso_dsl::At;
use parso_dsl::parser::Use;
use parso_dsl::text::Tree;
use std::sync::Arc;

/// The spans of what a macro read, a [`At`] of the description being
/// the place of one: `parso-dsl` knows no span, and says where an error
/// is by the position it was given.
#[derive(Default, Clone)]
pub(crate) struct Spans {
    spans: Vec<Span>,
    /// Each `use` of the description read, in the order the whole's
    /// sources are numbered: where the alias is, the parser it
    /// included, and the text of it — for a place of an included
    /// parser to be drawn at the `use` with a note of its line there
    /// (a [`Use`], as the dsl holds it).
    uses: Vec<(String, At, Option<Arc<str>>)>,
}

impl Spans {
    fn at(&mut self, span: Span) -> At {
        self.spans.push(span);
        At { at: self.spans.len() as u32 - 1, source: 0 }
    }

    pub(crate) fn span(&self, pos: impl Into<parso_dsl::Pos>) -> Span {
        // A place of a parser a `use` included is the `use`: what the
        // emission names it by, as a refusal says it.
        let at = self.place(pos.into()).0;
        self.spans[at.at as usize]
    }

    /// The `use`s of the description read, kept for the places of what
    /// they included: each source id of a position in what follows is
    /// an index here plus one.
    pub(crate) fn set_uses(&mut self, uses: &[Use]) {
        self.uses = uses.iter().map(|use_| (use_.alias.clone(), use_.at, use_.text.clone())).collect();
    }

    /// A place as the dsl would move it: to the `use` that included
    /// the parser it is of, each with a note of its line there — the
    /// walk of `parso-dsl`'s `placed`, over spans. Returns where it
    /// lands, a place of this description, and the notes.
    fn place(&self, mut at: parso_dsl::Pos) -> (parso_dsl::Pos, Vec<String>) {
        let mut notes = Vec::new();
        while at.source != 0 {
            let Some((alias, use_at, text)) = self.uses.get(at.source as usize - 1) else { break };
            if let Some(text) = text {
                notes.push(format!("in `{alias}`: `{}`", line(text, at.at)));
            }
            at = parso_dsl::Pos { at: use_at.at, source: use_at.source };
        }
        (at, notes)
    }

    /// A refusal as plain lines, `note: …` and `help: …` after its
    /// message, at its place; what the refusal says at its place is an
    /// error of its own there, as each other place it is about is, a
    /// macro's error having one span. A place of a parser a `use`
    /// included is at the `use`, with a note of its line in the parser.
    pub(crate) fn error(&self, e: &parso_dsl::Error) -> syn::Error {
        let (at, notes) = self.place(e.at);
        let mut message = e.message.clone();
        // The dsl's own notes first, then the walk's, as `placed` keeps
        // them.
        for note in e.notes.iter().chain(notes.iter()) {
            message.push_str("\nnote: ");
            message.push_str(note);
        }
        if let Some(help) = &e.help {
            message.push_str("\nhelp: ");
            message.push_str(help);
        }
        let mut error = syn::Error::new(self.span(at), message);
        if !e.label.is_empty() {
            error.combine(syn::Error::new(self.span(at), e.label.clone()));
        }
        for (pos, said) in &e.labels {
            let (pos, _) = self.place(*pos);
            error.combine(syn::Error::new(self.span(pos), said));
        }
        error
    }

    /// The identifier a description kept as its text.
    pub(crate) fn ident(&self, name: &str, pos: At) -> Ident {
        match name.strip_prefix("r#") {
            Some(raw) if syn::parse_str::<Ident>(&format!("r#{raw}")).is_ok() => Ident::new_raw(raw, self.span(pos)),
            Some(raw) => Ident::new(raw, self.span(pos)),
            None => Ident::new(name, self.span(pos)),
        }
    }

    /// `input` read by `read`, one of `parso_dsl::text`'s readers of
    /// trees: the tokens made trees, each at its span, a group's close
    /// at the span of its closing bracket, as `syn` says the end of a
    /// group, and the end of the input at the call.
    pub(crate) fn read<T>(&mut self, input: TokenStream2, read: impl FnOnce(&[Tree], At) -> Result<T, parso_dsl::Error>) -> syn::Result<T> {
        let trees = self.trees(input);
        let end = self.at(Span::call_site());
        read(&trees, end).map_err(|e| self.error(&e))
    }

    /// Reads `input` with a recovering reader, combining all collected
    /// diagnostics into one `syn::Error` (if any) while returning the partial
    /// model for stubs.
    pub(crate) fn read_recover<T>(
        &mut self,
        input: TokenStream2,
        read: impl FnOnce(&[Tree], At) -> (Option<T>, Vec<parso_dsl::Error>),
    ) -> (Option<T>, Option<syn::Error>) {
        let trees = self.trees(input);
        let end = self.at(Span::call_site());
        let (model, errs) = read(&trees, end);
        let mut combined: Option<syn::Error> = None;
        for e in &errs {
            let err = self.error(e);
            match &mut combined {
                Some(prev) => prev.combine(err),
                None => combined = Some(err),
            }
        }
        (model, combined)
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

/// The line `at` is of `text`, trimmed: what a note of a place inside a
/// parser a `use` included quotes — `parso-dsl`'s, over the text the
/// fetched description was printed to.
fn line(text: &str, at: u32) -> &str {
    let mut end = (at as usize).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let start = text[..end].rfind('\n').map_or(0, |at| at + 1);
    let end = text[start..].find('\n').map_or(text.len(), |at| start + at);
    text[start..end].trim()
}
