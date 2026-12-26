//! The include half of the include lane: a `use path as d;` in a
//! `parser!`, resolved at expansion time through the parser it names.
//!
//! The parser it names exports its description — `description!`, the
//! export half: a fetch round invokes it with a callback, and the
//! callback is `parser!` itself, the path of it what `paths` resolves
//! for the crate being compiled. The export feeds the callback the
//! crate the description is of, the description's tokens, and what the
//! fetch was given: `@included "<crate>" { <tokens> } <given>`. Read
//! back here, the description is what the `use`'s resolver gives, and
//! the parser expands as one whole — the included rules and tokens
//! under their prefix, the union checked here, each includer paying
//! for proving it, a refusal of the union drawn at the `use`, the
//! places of the parser included collapsed there with a note of their
//! line in it.
//!
//! One round fetches one description: what a `use` names that no round
//! fetched yet is the next round, given the parser's own description
//! and what the rounds fetched so far, until no `use` is left — or the
//! parser is refused, a cycle of `use`s naming one another or a
//! fetched description that is not one.

use proc_macro2::{Delimiter, Group, Ident, Literal, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote_spanned;
use std::cell::RefCell;

use parso_dsl::parser::Parser;
use parso_dsl::Error;

use crate::Refused;
use crate::parser::expand_parser;

/// One fetched description: the crate it is of, and its tokens — what
/// an export fed back for a `use`.
#[derive(Clone)]
pub(crate) struct Fetched {
    /// The crate the description is of, as the export said it: how an
    /// includer in another crate names the source of it.
    pub(crate) of: String,
    /// The description's tokens, as the export fed them back.
    pub(crate) tokens: Group,
}

/// What the fetch rounds have: each path a `use` names and what was
/// fetched of it. The first round has none — every `use` names a
/// parser to fetch — and each round adds the one it fetched, until
/// none is left.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) fetched: Vec<(String, Fetched)>,
}

/// What the fetches want, as a description is read: the paths no round
/// fetched yet, the first of them the next round; the paths being read,
/// one within another, a `use` naming one a cycle; and a description
/// that reads as no parser.
#[derive(Default)]
pub(crate) struct Wants {
    missing: Vec<String>,
    reading: Vec<String>,
    /// How many `use`s hit a cycle, a path being read naming itself
    /// below: counted, so a read that failed at one is known for the
    /// `use`'s and not the description's own.
    cycles: usize,
    broken: Option<(String, Error)>,
}

impl Wants {
    /// The paths said to be missing or hit a cycle so far: whether a
    /// read failed at a `use` or for what the description itself is.
    fn told(&self) -> usize {
        self.missing.len() + self.cycles
    }

    /// The first path no round fetched yet, the next round's — a path
    /// only a `use` names, never one fetched, for a fetch that failed
    /// said so by `broken` and no path is missing beside it.
    pub(crate) fn missing(&self) -> Option<String> {
        self.missing.first().cloned()
    }

    /// A fetched description that reads as no parser, if one is: what
    /// the parser is refused for, not fetched again.
    pub(crate) fn broken(&mut self) -> Option<(String, Error)> {
        self.broken.take()
    }
}

impl State {
    /// The parser a `use`'s path names, read of what was fetched of
    /// it — its own `use`s resolved the same way, the fetched of them
    /// too — or `None`: the path not fetched (recorded, the next
    /// round's), a cycle of `use`s, or the description not one
    /// (recorded).
    pub(crate) fn resolve(&self, path: &str, wants: &RefCell<Wants>) -> Option<Parser> {
        if wants.borrow().reading.iter().any(|reading| reading == path) {
            // A cycle: the parser is being read for a `use` of its own.
            // Said nowhere — what the round is left with is a refusal.
            wants.borrow_mut().cycles += 1;
            return None;
        }
        let Some(fetched) = self.fetched.iter().find(|(have, _)| have == path).map(|(_, fetched)| fetched.clone()) else {
            wants.borrow_mut().missing.push(path.to_string());
            return None;
        };
        let told = wants.borrow().told();
        wants.borrow_mut().reading.push(path.to_string());
        let read = fetched.parser(&|path| self.resolve(path, wants));
        wants.borrow_mut().reading.pop();
        match read {
            Ok(parser) => Some(parser),
            Err(error) => {
                // A `use` of it was not given — the read failed at the
                // `use`, the path it wanted recorded — or the
                // description is not one at all.
                if wants.borrow().told() == told {
                    wants.borrow_mut().broken = Some((path.to_string(), error));
                }
                None
            }
        }
    }
}

impl Fetched {
    /// The parser the description stands for, its own `use`s resolved
    /// by `resolve`: the tokens as text, the parser the text reads as,
    /// that parser printed, and the print read back — a description
    /// being what its parser was given, and what is printed reading
    /// back the same — so the parser's places are bytes of a text of
    /// more than one line, and a note of one quotes its line.
    fn parser(&self, resolve: &dyn Fn(&str) -> Option<Parser>) -> Result<Parser, Error> {
        let flat = self.tokens.stream().to_string();
        let once = parso_dsl::text::parser_with(&flat, resolve)?;
        let printed = parso_dsl::print::parser(&once);
        parso_dsl::text::parser_with(&printed, resolve)
    }
}

/// A fetch round as the callback is invoked: the crate the description
/// is of, its tokens, and what the fetch was given —
/// `@included "<crate>" { <tokens> } { … }`, the marker no description
/// says.
pub(crate) struct Round {
    of: String,
    tokens: Group,
    given: Group,
}

/// Whether `input` is a fetch round: `@included` and what follows it.
/// Only an export's callback invokes `parser!` so — a description that
/// says `@included` itself is read as any other and refused for it.
pub(crate) fn round(input: &TokenStream2) -> Option<Round> {
    let trees: Vec<TokenTree> = input.clone().into_iter().collect();
    let string = |tree: Option<&TokenTree>| match tree {
        Some(TokenTree::Literal(literal)) => syn::parse2::<syn::LitStr>(TokenTree::Literal(literal.clone()).into()).ok().map(|lit| lit.value()),
        _ => None,
    };
    let braces = |tree: Option<&TokenTree>| match tree {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => Some(group.clone()),
        _ => None,
    };
    let is = |word: &str, tree: Option<&TokenTree>| matches!(tree, Some(TokenTree::Ident(found)) if found == word);
    if !is("included", trees.get(1)) || !matches!(trees.first(), Some(TokenTree::Punct(at)) if at.as_char() == '@') {
        return None;
    }
    match (string(trees.get(2)), braces(trees.get(3)), braces(trees.get(4))) {
        (Some(of), Some(tokens), Some(given)) if trees.len() == 5 => Some(Round { of, tokens, given }),
        _ => None,
    }
}

/// The fetch round: what the callback was fed — the description a
/// `use` fetched, read with what the rounds before it fetched and the
/// parser the `use` is in, which the fetch was given.
pub(crate) fn run(round: Round) -> Result<TokenStream2, Refused> {
    let Given { path, original, mut fetched } = given(&round.given)?;
    fetched.push((path, Fetched { of: round.of, tokens: round.tokens }));
    expand_parser(original.stream(), &State { fetched })
}

/// What a fetch was given: the path it fetched, the description the
/// parser it is for was given, and what the rounds before it fetched —
/// `"<path>" { <the parser!> } "<path>" { "<crate>" { <tokens> } } …`.
struct Given {
    path: String,
    original: Group,
    fetched: Vec<(String, Fetched)>,
}

/// The given of a fetch round, one group as above.
fn given(group: &Group) -> Result<Given, Refused> {
    let malformed = || {
        Refused::from(syn::Error::new(
            group.span(),
            "the include lane gave a round no path, description and fetched descriptions",
        ))
    };
    let string = |tree: Option<&TokenTree>| match tree {
        Some(TokenTree::Literal(literal)) => syn::parse2::<syn::LitStr>(TokenTree::Literal(literal.clone()).into()).ok().map(|lit| lit.value()),
        _ => None,
    };
    let braces = |tree: Option<&TokenTree>| match tree {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => Some(group.clone()),
        _ => None,
    };
    let trees: Vec<TokenTree> = group.stream().into_iter().collect();
    let Some(path) = string(trees.first()) else { return Err(malformed()) };
    let Some(original) = braces(trees.get(1)) else { return Err(malformed()) };
    let mut fetched = Vec::new();
    let mut at = 2;
    while at < trees.len() {
        let Some(path) = string(trees.get(at)) else { return Err(malformed()) };
        let Some(payload) = braces(trees.get(at + 1)) else { return Err(malformed()) };
        let inner: Vec<TokenTree> = payload.stream().into_iter().collect();
        let (of, tokens) = match (string(inner.first()), braces(inner.get(1))) {
            (Some(of), Some(tokens)) if inner.len() == 2 => (of, tokens),
            _ => return Err(malformed()),
        };
        fetched.push((path, Fetched { of, tokens }));
        at += 2;
    }
    Ok(Given { path, original, fetched })
}

/// The fetch round for `path`: the `description!` of the parser it
/// names, invoked with the callback that re-enters `parser!` here with
/// what it is fed back, and given the path, the description the parser
/// here was given, and what the rounds fetched so far. `at` is where
/// the `use` naming it is, so a path that is no parser's is said there.
pub(crate) fn fetch(path: &str, at: Span, original: &TokenStream2, fetched: &[(String, Fetched)]) -> TokenStream2 {
    // The path as it is written, each segment at the `use`.
    let segments: Vec<Ident> = path
        .split("::")
        .filter(|segment| !segment.is_empty())
        .map(|segment| match segment.strip_prefix("r#") {
            Some(raw) if syn::parse_str::<Ident>(&format!("r#{raw}")).is_ok() => Ident::new_raw(raw, at),
            Some(raw) => Ident::new(raw, at),
            None => Ident::new(segment, at),
        })
        .collect();
    let mut name = TokenStream2::new();
    for (nth, segment) in segments.iter().enumerate() {
        if nth > 0 || path.starts_with("::") {
            name.extend(quote_spanned! { at => :: });
        }
        name.extend(quote_spanned! { at => #segment });
    }
    // The given: the path, the parser's own description, and what the
    // rounds fetched, each the path it was fetched of, the crate the
    // description is of, and its tokens.
    let pending = Literal::string(path);
    let whole = Group::new(Delimiter::Brace, original.clone());
    let had = fetched.iter().map(|(path, Fetched { of, tokens })| {
        let (path, of) = (Literal::string(path), Literal::string(of));
        quote_spanned! { at => #path { #of #tokens } }
    });
    let given = quote_spanned! { at => { #pending #whole #(#had)* } };
    // The callback: `parser!` where the crate being compiled has it,
    // which the export feeds what it fetched.
    let callback = crate::paths::resolve_parser();
    quote_spanned! { at => #name :: description ! { ( #callback :: parser ! ) #given } }
}

/// Where the `use` naming `path` is in `input`: the `use` itself, a
/// statement of the description's body, so the fetch round's tokens
/// are placed there — or the macro's call, where no `use` is (a path
/// no `use` names, the description not saying it).
pub(crate) fn use_at(input: &TokenStream2, path: &str) -> Span {
    // The description's body is the input's last group, its statements
    // flat: a `use` stands among them, not within another's braces.
    let body: Vec<TokenTree> = match input.clone().into_iter().last() {
        Some(TokenTree::Group(body)) => body.stream().into_iter().collect(),
        _ => Vec::new(),
    };
    let segments: Vec<&str> = path.split("::").filter(|segment| !segment.is_empty()).collect();
    let lead = usize::from(path.starts_with("::"));
    let colon = |tree: Option<&TokenTree>, joint: bool| {
        matches!(tree, Some(TokenTree::Punct(punct)) if punct.as_char() == ':' && matches!(punct.spacing(), proc_macro2::Spacing::Joint) == joint)
    };
    let said = |trees: &[TokenTree], at: usize| {
        // The path as the trees say it, and then `as`.
        let mut i = at + 1;
        let mut all = true;
        for (nth, segment) in segments.iter().enumerate() {
            if nth > 0 || lead == 1 {
                if !(colon(trees.get(i), true) && colon(trees.get(i + 1), false)) {
                    all = false;
                    break;
                }
                i += 2;
            }
            if !matches!(trees.get(i), Some(TokenTree::Ident(word)) if word == segment) {
                all = false;
                break;
            }
            i += 1;
        }
        all && matches!(trees.get(i), Some(TokenTree::Ident(word)) if word == "as")
    };
    match body.iter().enumerate().find(|(at, tree)| matches!(tree, TokenTree::Ident(word) if word == "use") && said(&body, *at)) {
        Some((at, _)) => body[at].span(),
        None => Span::call_site(),
    }
}
